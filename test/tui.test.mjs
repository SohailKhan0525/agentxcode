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

import { createServer } from "node:http"
import { Session } from "../src/session.mjs"
import { settings } from "../src/chat.mjs"

test("custom hosts never inherit OpenAI keys", () => {
  assert.ok(!settings({ AGENTX_BASE_URL:"https://example.org", OPENAI_API_KEY:"secret" }).key)
  assert.throws(() => settings({ AGENTX_BASE_URL:"http://example.org" }))
})

test("one screen, buffered paste, incremental draw and terminal restoration", async t => {
  const term = process.env.TERM
  process.env.TERM = "xterm"
  t.after(() => { if (term === undefined) delete process.env.TERM; else process.env.TERM = term })
  const input = new PassThrough()
  input.isTTY = true
  input.setRawMode = mode => { input.isRaw = mode }
  const output = new EventEmitter()
  let frame
  Object.assign(output, { isTTY:true, columns:100, rows:24, write(s) { frame=s; this.emit("frame",s); return true } })
  const done = tui({ version:"test", input, output })
  const press = (name, v, ctrl) => input.emit("keypress", v, { name, ctrl })
  const next = () => once(output,"frame",{signal:AbortSignal.timeout(2000)})
  try {
    assert.match(frame,/AGENTX/)
    press("paste-start")
    press(undefined,"/plan")
    press("return","\r")
    press("paste-end")
    await next()
    assert.match(frame,/\/plan/)
    assert.doesNotMatch(frame,/AGENTX|PLAN/)
    press("return")
    await next()
    assert.match(frame,/PLAN/)
  } finally { press("q",undefined,true); await done }
  assert.equal(input.isRaw,false)
  assert.match(frame,/\u001b\[\?1049l/)
})

test("direct streaming, bounded context, private reads, review and stale edit protection", async t => {
  const requests = []
  const server = createServer(async (req,res) => {
    let body = ""
    for await (const chunk of req) body += chunk
    const {messages} = JSON.parse(body)
    requests.push(messages)
    const content = messages[0].content.startsWith("Return") ? "```txt\nnew\n```" : "hello"
    res.write("data: ")
    res.end(JSON.stringify({choices:[{delta:{content}}]}) + "\n\ndata: [DONE]\n\n")
  })
  server.listen(0,"127.0.0.1")
  await once(server,"listening")
  const cwd = process.cwd()
  const dir = await fs.mkdtemp(path.join(os.tmpdir(),"agentx-"))
  t.after(async () => { server.close(); process.chdir(cwd); await fs.rm(dir,{recursive:true,force:true}) })
  process.chdir(dir)
  await fs.writeFile("note","old")
  const session = new Session()
  session.config = settings({AGENTX_BASE_URL:"http://127.0.0.1:" + server.address().port})
  let text = ""
  const run = p => session.run(p, s => {text += s}, new AbortController().signal)
  await run("/read note")
  assert.equal(text,"old")
  await assert.rejects(run("/read ../note"))
  await run("/plan")
  await assert.rejects(run("/edit note | replace"))
  assert.equal(requests.length,0)
  await run("/code")
  for (let n=0;n<10;n++) await run("hi")
  assert.equal(session.history.length,16)
  assert.equal(requests[1][2].content,"hello")
  assert.doesNotMatch(JSON.stringify(requests),/old/)
  await run("/edit note | replace")
  assert.equal(await fs.readFile("note","utf8"),"old")
  await fs.writeFile("note","manual")
  await assert.rejects(run("/apply"),/changed/)
  await run("/edit note | replace")
  await run("/diff")
  assert.match(text,/\+ new/)
  await run("/apply")
  assert.equal(await fs.readFile("note","utf8"),"new")
  await run("/revert")
  assert.equal(await fs.readFile("note","utf8"),"manual")
  await run("/new")
  assert.deepEqual(session.history,[])
})

test("local workflows run without credentials or an external engine", async t => {
  const cwd = process.cwd(), home = process.env.AGENTX_HOME
  const dir = await fs.mkdtemp(path.join(os.tmpdir(),"agentx-local-"))
  process.env.AGENTX_HOME = path.join(dir,".state")
  process.chdir(dir)
  t.after(async () => {
    process.chdir(cwd)
    if (home === undefined) delete process.env.AGENTX_HOME
    else process.env.AGENTX_HOME = home
    await fs.rm(dir,{recursive:true,force:true})
  })
  await fs.writeFile("hello.js","const greeting = 42\nsecond")
  const s = new Session()
  s.history = ["first","answer","another","reply"].map((content,i)=>({role:i%2?"assistant":"user",content}))
  for (const [cmd, expected] of [
    ["/files hello",/hello.js/], ["/grep greeting",/hello.js:1/], ["/lines 2-2 hello.js",/^second$/],
    ["/outline hello.js",/const greeting/], ["/hash hello.js",/^[a-f0-9]{64}$/], ["/stats hello.js",/2 rows/],
    ["/save demo",/Saved/], ["/sessions",/demo/], ["/fork 1",/1 turns/], ["/last",/answer/],
    ["/back",/restored/], ["/last",/reply/], ["/undo",/Removed/], ["/redo",/Restored/],
    ["/timeline",/2  another/], ["/find ans",/answer/], ["/context",/assistant/],
    ["/trim 1",/1 turns/], ["/resume demo",/2 turns/], ["/delete demo",/Deleted/],
    ["/todo check tests",/Added/], ["/done 1",/Completed/], ["/tasks",/✓ check tests/],
    ["/theme iris",/iris/], ["/motion off",/off/], ["/status",/RSS/],
    ["/memory set sample abc",/Saved/], ["/memory get sample",/abc/], ["/help",/\/diff/],
  ]) {
    let out = ""
    await s.run(cmd, v => { out += v },new AbortController().signal)
    assert.match(out,expected,cmd)
  }
})
