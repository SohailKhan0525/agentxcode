import assert from "node:assert/strict"
import { EventEmitter, once } from "node:events"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { PassThrough } from "node:stream"
import test from "node:test"
import { appendOutput, clean, tui } from "../src/tui.mjs"

test("engine output cannot emit terminal instructions and the transcript is bounded", () => {
  assert.equal(clean("a\u001b[2Jb\u0007\u202ec"), "abc")
  assert.doesNotMatch(clean("a\u009b\u202eb"), /[\u001b\u009b\u202e]/)
  const state = appendOutput("x".repeat(100_000), "\r\nlatest")
  assert.equal(state.length, 48_000)
  assert.ok(state.endsWith("\nlatest"))
})

test("TUI rejects piped input", async () => {
  await assert.rejects(tui({ backend: "opencode", version: "test", input: {}, output: {} }), /needs a terminal/)
})

test("TUI switches engines, runs a literal prompt, recalls it, and restores the terminal", { timeout: 8000 }, async (t) => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "agentx-ui-"))
  const before = process.cwd(), prior = process.env.AGENTX_KILO_BIN, term = process.env.TERM
  t.after(async () => {
    process.chdir(before)
    if (term === undefined) delete process.env.TERM
    else process.env.TERM = term
    if (prior === undefined) delete process.env.AGENTX_KILO_BIN
    else process.env.AGENTX_KILO_BIN = prior
    await fs.rm(dir, { recursive: true, force: true })
  })
  await fs.writeFile(path.join(dir, "run"), 'console.log("MATCH: " + JSON.stringify(process.argv.slice(2)))')
  process.env.AGENTX_KILO_BIN = process.execPath
  process.chdir(dir)
  process.env.TERM = "xterm-256color"
  const input = new PassThrough()
  input.isTTY = true
  input.isRaw = false
  input.setRawMode = (mode) => { input.isRaw = mode }
  const output = new EventEmitter()
  Object.assign(output, { isTTY: true, columns: 100, rows: 24, write(frame) { this.emit("frame", frame); return true } })
  const step = (name, value, extra = {}) => input.emit("keypress", value, { name, ...extra })
  let seen = ""
  output.on("frame", (frame) => { seen = frame })
  const finished = tui({ backend: "opencode", version: "test", input, output })
  try {
    assert.equal(input.isRaw, true)
    assert.match(seen, /AGENTX/)
    step("tab")
    step(undefined, "literal prompt")
    step("return")
    while (!seen.includes('MATCH: ["--","literal prompt"]')) {
      await once(output, "frame", { signal: AbortSignal.timeout(5000) })
    }
    assert.match(seen, /\[Kilo Code\]/)
    step("up")
    const [frame] = await once(output, "frame", { signal: AbortSignal.timeout(2000) })
    assert.match(frame, /literal prompt/)
  } finally {
    step("q", undefined, { ctrl: true })
    assert.equal(await finished, 0)
  }
  assert.equal(input.isRaw, false)
  assert.match(seen, /\u001b\[\?1049l/)
})
