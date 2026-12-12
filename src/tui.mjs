import { spawn } from "node:child_process"
import { emitKeypressEvents } from "node:readline"
import { stripVTControlCharacters } from "node:util"
import path from "node:path"
import { engines, resolveEngine } from "./engines.mjs"

const limit = 48_000
const promptLimit = 8_000
const historyLimit = 64
const names = Object.keys(engines)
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

export async function tui({ backend, version, input = process.stdin, output = process.stdout }) {
  if (!input.isTTY || !output.isTTY || process.env.TERM === "dumb") {
    throw new Error("AgentX TUI needs a terminal. Use 'agentx run' for scripts.")
  }
  let active = null, text = "", scroll = 0, draft = "", cursor = 0
  let historyIndex = 0, resize = true, scheduled, ending = false, blocked = false, pasting = false
  let state = "Ready", exitCode = 0
  const models = new Map()
  let cachedText, cachedCols, cachedRows
  const history = []
  const availability = new Map()
  const wasRaw = Boolean(input.isRaw)
  const color = !Object.hasOwn(process.env, "NO_COLOR")
  const accent = (s) => color ? esc + "1;36m" + s + esc + "0m" : s
  const dim = (s) => color ? esc + "90m" + s + esc + "0m" : s
  const engineBadge = () => names.map((id) => {
    const label = engines[id].label
    return id === backend ? "[" + label + "]" : label
  }).join("  ")

  function inspect(id) {
    try { availability.set(id, resolveEngine(id) ? "available" : "not installed") }
    catch { availability.set(id, "invalid executable override") }
  }
  function status() {
    return engines[backend].label + " · " + (availability.get(backend) ?? "not checked") + "   " + state + (models.has(backend) ? "   model: " + models.get(backend) : "")
  }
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
    const visible = text ? rows.slice(Math.max(0, end - area), end) : [
      "One workspace. Three coding engines.",
      "Choose an engine with Tab, then type a task.",
      "Prompts stay in this session’s history until you exit.",
      "Use /model <id> to override the model for this engine.",
    ].slice(0, area).map((s) => dim(clip(s, cols)))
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
      clip(" " + engineBadge(), cols),
      dim(rule),
      ...visible,
      dim(rule),
      clip(" " + status() + (scroll ? "  •  scrolled" : ""), cols),
      height >= 7 ? accent("› ") + before + esc + "7m" + caret + esc + "0m" + after : "",
      dim(clip(" Tab Engine   ↑↓ History   PgUp/PgDn Scroll   Ctrl+L Clear   Ctrl+C Stop   Ctrl+Q Quit", cols)),
    ]
    const frame = (resize ? esc + "2J" : "") + esc + "H" + lines.slice(0, height).join(esc + "K\r\n") + esc + "K"
    resize = false
    blocked = !output.write(frame)
  }
  function queue() {
    if (!ending && !blocked && !scheduled) scheduled = setTimeout(draw, 32)
  }
  const drain = () => { blocked = false; queue() }
  const onResize = () => { resize = true; queue() }

  function stop() {
    if (!active || active.stopping) return
    const job = active
    job.stopping = true
    state = "Stopping"
    const signal = (name) => {
      try {
        if (process.platform === "win32") job.child.kill(name)
        else if (job.child.pid) process.kill(-job.child.pid, name)
      } catch {}
    }
    signal("SIGTERM")
    job.timer = setTimeout(() => signal("SIGKILL"), 2000)
    job.timer.unref()
    queue()
  }
  function submit() {
    const prompt = draft.trim()
    if (!prompt || active) return
    draft = ""; cursor = 0; scroll = 0
    if (prompt === "/model" || prompt.startsWith("/model ")) {
      const model = prompt.slice(6).trim()
      if (!model) { models.delete(backend); state = "Default model restored" }
      else if (/^[\w./:@+-]{1,160}$/.test(model) && !model.startsWith("-")) {
        models.set(backend, model); state = "Model override set"
      } else state = "Invalid model ID"
      queue()
      return
    }
    if (history.at(-1) !== prompt) history.push(prompt)
    if (history.length > historyLimit) history.shift()
    historyIndex = history.length
    const selected = backend
    text = appendOutput(text, "\n› " + engines[selected].label + "  " + prompt + "\n")
    try {
      const binary = resolveEngine(selected)
      if (!binary) throw new Error("Install " + engines[selected].package + " or run 'agentx doctor'.")
      const model = models.get(selected)
      const child = spawn(binary.command, [...binary.args, engines[selected].run, ...(model ? ["--model", model] : []), "--", prompt], {
        shell: false,
        detached: process.platform !== "win32",
        stdio: ["ignore", "pipe", "pipe"],
        env: { ...process.env, NO_COLOR: "1" },
      })
      const job = { child, started: performance.now(), stopping: false, timer: undefined }
      active = job
      state = "Running…"
      for (const stream of [child.stdout, child.stderr]) {
        stream.setEncoding("utf8")
        stream.on("data", (chunk) => { text = appendOutput(text, chunk); queue() })
      }
      child.once("error", (error) => { text = appendOutput(text, "\n" + error.message + "\n") })
      child.once("close", (code, signal) => {
        clearTimeout(job.timer)
        active = null
        state = (job.stopping ? "Stopped" : signal || (code === 0 ? "Done" : "Exit " + (code ?? "error")))
          + " · " + ((performance.now() - job.started) / 1000).toFixed(1) + "s"
        if (ending) finish(exitCode)
        else queue()
      })
    } catch (error) {
      text = appendOutput(text, error.message + "\n")
      state = "Could not start engine"
    }
    queue()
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
    const chars = [...draft]
    const insert = (value) => {
      const safe = clean(String(value)).replace(/[\n\t]/g, " ").slice(0, Math.max(0, promptLimit - draft.length))
      chars.splice(cursor, 0, ...safe)
      cursor += [...safe].length
      draft = chars.join("")
    }
    if (key.name === "paste-start") { pasting = true; return }
    if (key.name === "paste-end") { pasting = false; queue(); return }
    if (pasting) { if (value) insert(value); queue(); return }
    if (key.ctrl && key.name === "c") { if (active) stop(); else quit(); return }
    if (key.ctrl && key.name === "q") { quit(); return }
    if (key.ctrl && key.name === "l") { text = ""; scroll = 0 }
    else if (key.name === "tab" && !active) {
      backend = names[(names.indexOf(backend) + (key.shift ? names.length - 1 : 1)) % names.length]
      inspect(backend)
      state = "Ready"
    } else if (key.name === "return" || key.name === "enter") submit()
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
    inspect(backend)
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
