import { commands } from "./tools.mjs"
import { Session } from "./session.mjs"
import { emitKeypressEvents } from "node:readline"
import { stripVTControlCharacters } from "node:util"
import path from "node:path"


const limit = 48_000
const promptLimit = 8_000
const historyLimit = 64

const esc = "\u001b["
const enterScreen = esc + "?1049h" + esc + "?25l" + esc + "?2004h"
const leaveScreen = esc + "?2004l" + esc + "?25h" + esc + "?1049l"

export function clean(text) {
  const withoutCsi = text.replace(/(?:\u001b\[|\u009b)[0-?]*[ -/]*[@-~]/g, "")
  return stripVTControlCharacters(withoutCsi).replace(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/g, "")
}

export function appendOutput(previous, chunk) {
  return (previous + clean(chunk.replace(/\r\n/g, "\n").replace(/\r/g, "\n").replace(/\t/g, "    "))).slice(-limit)
}

// Conservative width: common full-width characters and pictographs take two cells.
function width(c) {
  if (/\p{Mark}/u.test(c)) return 0
  return /[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe10-\ufe6f\uff01-\uff60\uffe0-\uffe6]|\p{Extended_Pictographic}/u.test(c) ? 2 : 1
}
function clip(text, count) {
  let result = ""
  for (const c of text) {
    count -= width(c)
    if (count < 0) break
    result += c
  }
  return result
}
function outputRows(value, columns) {
  const rows = []
  let line = "", used = 0
  for (const c of value) {
    const cells = width(c)
    if (c === "\n" || used + cells > columns) {
      rows.push(line)
      line = ""
      used = 0
    }
    if (c !== "\n") {
      line += c
      used += cells
    }
  }
  rows.push(line)
  return rows
}

export async function tui({ version, input = process.stdin, output = process.stdout }) {
  if (!input.isTTY || !output.isTTY || process.env.TERM === "dumb") {
    throw new Error("AgentX TUI needs a terminal. Use 'agentx run' for scripts.")
  }
  let active = null, text = "", scroll = 0, draft = "", cursor = 0
  let historyIndex = 0, resize = true, scheduled, ending = false, blocked = false, pasting = false
  let state = "Ready", exitCode = 0
  const session = new Session()
  let cachedText, cachedCols, cachedRows, previous = [], paste = ""
  const history = []

  const wasRaw = Boolean(input.isRaw)
  const color = !Object.hasOwn(process.env, "NO_COLOR")
  const colors = { reef:[81,117,158], ember:[215,209,222], iris:[183,141,219] }
  const paint = (s,i) => color ? esc + "1;38;5;" + colors[session.theme][i] + "m" + s + esc + "0m" : s
  const accent = s => paint(s,0)
  let tick = 0
  const suggestions = () => /^\/\w*$/.test(draft) ? Object.keys(commands).filter(k=>k.startsWith(draft.slice(1))) : []

  const dim = (s) => color ? esc + "90m" + s + esc + "0m" : s
  function draw() {
    scheduled = undefined
    if (ending || blocked) return
    const cols = Math.max(1, Math.min(240, (output.columns || 80) - 1))
    const height = Math.max(1, Math.min(100, output.rows || 24))
    const area = Math.max(0, height - 7)
    if (cachedText !== text || cachedCols !== cols) {
      cachedText = text; cachedCols = cols; cachedRows = outputRows(text, cols)
    }
    const rows = cachedRows
    scroll = Math.min(scroll, Math.max(0, rows.length - area))
    const end = rows.length - scroll
    const hints = suggestions()
    const visible = hints.length ? hints.slice(0,area).map((k,i) => paint(clip("  /"+k.padEnd(10)+commands[k],cols),i?1:2))
      : text ? rows.slice(Math.max(0, end - area), end).map(line =>
        line.startsWith("› ") ? accent(line) : line.startsWith("+ ") ? paint(line,2) : line.startsWith("- ") ? paint(line,1) : line)
      : [
        "", "   ◢◤  AGENTX     /     WORKSPACE", "",
        "   What are we building?", "",
        "   01   /files          Explore this project locally",
        "   02   /plan           Talk through a change",
        "   03   /edit           Preview a replacement",
        "   04   /diff           Review before applying", "",
        "   Ctrl+P  Commands     Tab  Complete     Esc  Dismiss",
        session.config.local || session.config.key ? "   /ask and /edit send the selected file to the model." : "   Local tools ready · Set AGENTX_API_KEY for chat",
      ].slice(0, area).map((s,i) => paint(clip(s, cols),i%3))
    while (visible.length < area) visible.push("")
    const chars = Array.from(draft)
    let left = cursor, room = Math.max(0, cols - 5)
    while (left > 0 && room >= width(chars[left - 1])) room -= width(chars[--left])
    const before = chars.slice(left, cursor).join("")
    const caret = chars[cursor] || " "
    const used = [...before, caret].reduce((a, c) => a + width(c), 0)
    const after = clip(chars.slice(cursor + 1).join(""), cols - 2 - used)
    const rule = "─".repeat(cols)
    const lines = [
      accent(clip(" AGENTX  /  " + clean(path.basename(process.cwd())) + "   " + version, cols)),
      paint(clip(" " + session.mode.toUpperCase() + "   ·   " + clean(session.config.model) + "   ·   " + new URL(session.config.url).hostname, cols),1),
      dim(rule),
      ...visible,
      dim(rule),
      paint(clip(" " + (active && session.motion ? "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"[tick%10] + " " : "◆ ") + state + "   " + session.history.length/2 + "/8 turns" + (session.pending ? "   Pending: " + clean(session.pending.original.name) : "") + (scroll ? "  •  scrolled" : ""), cols),2),
      height >= 7 ? accent("› ") + before + esc + "7m" + caret + esc + "0m" + after : "",
      dim(clip(" ^P Menu   ↑↓ History   PgUp/PgDn Scroll   Ctrl+L Clear   Ctrl+C Stop   Ctrl+Q Quit", cols)),
    ]
    const next = height < 7 ? [dim("Resize".slice(0,cols))] : lines.slice(0, height)
    let frame = resize ? esc + "2J" : ""
    for (const [index, line] of next.entries()) {
      if (resize || previous[index] !== line) frame += esc + (index + 1) + ";1H" + line + esc + "K"
    }
    previous = next
    resize = false
    if (frame) blocked = !output.write(frame)
  }
  function queue() {
    if (!ending && !blocked && !scheduled) scheduled = setTimeout(draw, 32)
  }
  const drain = () => { blocked = false; queue() }
  const onResize = () => { resize = true; queue() }

  function stop() {
    active?.abort()
    state = "Stopping"
    queue()
  }
  async function submit() {
    const prompt = draft.trim()
    if (!prompt || active) return
    draft = ""; cursor = 0; scroll = 0
    if (prompt === "/clear") { text = ""; queue(); return }
    if (prompt === "/new") { history.length = 0; text = "" }
    const privateCommand = prompt.startsWith("/memory")
    if (!privateCommand && history.at(-1) !== prompt) history.push(prompt)
    if (history.length > historyLimit) history.shift()
    historyIndex = history.length
    const job = active = new AbortController()
    const write = chunk => { text = appendOutput(text, String(chunk)); queue() }
    const animation = session.motion && setInterval(() => { tick++; queue() }, 100)
    state = "Working…"
    write("\n› " + (privateCommand ? "/memory" : prompt) + "\n")
    try {
      await session.run(prompt, write, job.signal)
      state = "Done"
    } catch (error) {
      state = job.signal.aborted ? "Stopped" : "Failed"
      if (!job.signal.aborted) write(error.message)
    } finally {
      clearInterval(animation)
      active = null
      if (ending) finish(exitCode)
      else queue()
    }
  }

  let finish
  const completion = new Promise((resolve) => { finish = resolve })
  function quit(code = 0) {
    if (ending) return
    ending = true
    exitCode = code
    if (active) stop()
    else finish(code)
  }
  const terminate = () => quit(143)
  function keypress(value, key = {}) {
    if (pasting && key.name !== "paste-end") {
      if (value && paste.length < promptLimit) paste += value.slice(0, promptLimit - paste.length)
      return
    }
    const chars = [...draft]
    const insert = (value) => {
      const safe = clean(String(value)).replace(/[\n\t]/g, " ").slice(0, Math.max(0, promptLimit - draft.length))
      chars.splice(cursor, 0, ...safe)
      cursor += [...safe].length
      draft = chars.join("")
    }
    if (key.name === "paste-start") { pasting = true; return }
    if (key.name === "paste-end") { pasting = false; insert(paste); paste = ""; queue(); return }
    if (key.ctrl && key.name === "c") { if (active) stop(); else quit(); return }
    if (key.ctrl && key.name === "q") { quit(); return }
    if (key.ctrl && key.name === "p") { draft = "/"; cursor = 1 }
    else if (key.name === "escape") { draft = ""; cursor = 0 }
    else if (key.name === "tab" && suggestions().length) {
      draft = "/" + suggestions()[0] + " "; cursor = draft.length
    }
    else if (key.ctrl && key.name === "l") { text = ""; scroll = 0 }
    else if (key.name === "return" || key.name === "enter") submit()
    else if (key.name === "pageup") scroll += Math.max(1, (output.rows || 24) - 8)
    else if (key.name === "pagedown") scroll = Math.max(0, scroll - Math.max(1, (output.rows || 24) - 8))
    else if (key.name === "left") cursor = Math.max(0, cursor - 1)
    else if (key.name === "right") cursor = Math.min(chars.length, cursor + 1)
    else if (key.name === "home" || (key.ctrl && key.name === "a")) cursor = 0
    else if (key.name === "end" || (key.ctrl && key.name === "e")) cursor = chars.length
    else if (key.name === "up" || key.name === "down") {
      historyIndex = Math.max(0, Math.min(history.length, historyIndex + (key.name === "up" ? -1 : 1)))
      draft = history[historyIndex] ?? ""; cursor = [...draft].length
    } else if (key.name === "backspace" && cursor) { chars.splice(--cursor, 1); draft = chars.join("") }
    else if (key.name === "delete") { chars.splice(cursor, 1); draft = chars.join("") }
    else if (value && !key.ctrl && !key.meta && !value.includes("\u001b")) insert(value)
    queue()
  }
  try {
    emitKeypressEvents(input)
    input.setRawMode(true)
    input.on("keypress", keypress)
    input.once("end", quit)
    output.on("resize", onResize)
    output.on("drain", drain)
    process.once("SIGTERM", terminate)
    input.resume()
    output.write(enterScreen)
    draw()
    return await completion
  } finally {
    clearTimeout(scheduled)
    input.off("keypress", keypress)
    input.off("end", quit)
    output.off("resize", onResize)
    output.off("drain", drain)
    process.off("SIGTERM", terminate)
    input.setRawMode(wasRaw)
    input.pause()
    output.write(leaveScreen)
  }
}
