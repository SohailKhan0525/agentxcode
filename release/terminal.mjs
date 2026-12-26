// Standalone native service test for Unix. All I/O stays on loopback.
import assert from "node:assert/strict"
import { randomBytes } from "node:crypto"
import { spawn } from "node:child_process"
import { once } from "node:events"
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { createInterface } from "node:readline"
import { setTimeout as sleep } from "node:timers/promises"

const binary = resolve(process.argv[2])
const home = await mkdtemp(join(tmpdir(), "agentxcode terminal "))
const plugins = join(home, ".config", "agentxcode", "server-plugins")
const password = randomBytes(32).toString("hex")
const auth = "Basic " + Buffer.from("opencode:" + password).toString("base64")
const marker = "dummy-secret-must-stay-in-parent"
const model = createServer(async (request, response) => {
  const chunks = []
  for await (const chunk of request) chunks.push(chunk)
  const prompt = JSON.parse(Buffer.concat(chunks))
  assert.ok(JSON.stringify(prompt).includes("Check source maps"))
  assert.ok(!JSON.stringify(prompt).includes(marker))
  const event = JSON.stringify({ choices: [{ index: 0, delta: { content: "Reviewed" }, finish_reason: "stop" }] })
  response.writeHead(200, { "content-type": "text/event-stream" })
  response.end("data: " + event + "\n\ndata: [DONE]\n\n")
})
let child
let socket
const deadline = setTimeout(() => {
  child?.kill()
  throw new Error("Terminal test timeout")
}, 30000)

try {
  model.listen(0, "127.0.0.1")
  await once(model, "listening")
  const project = join(home, "project")
  await mkdir(join(project, ".agentxcode", "server-plugins"), { recursive: true })
  await mkdir(plugins, { recursive: true })
  const executable = join(plugins, "example.mjs")
  await writeFile(executable, `
    const input = []
    for await (const chunk of process.stdin) input.push(chunk)
    const { command, text } = JSON.parse(Buffer.concat(input))
    if (process.env.TEST_API_KEY || process.env.OPENCODE_PASSWORD || command !== "ext-review") process.exit(1)
    console.log(JSON.stringify({ prompt: "Check " + text }))
  `)
  const config = JSON.stringify({ enabled: true, command: [process.execPath, executable], description: "Review a topic" })
  await writeFile(join(plugins, "review.json"), config)
  await writeFile(join(project, ".agentxcode", "server-plugins", "untrusted.json"), config)
  await writeFile(join(project, "agentxcode.json"), JSON.stringify({ model: "demo/sample", providers: { demo: {
    settings: { baseURL: "http://127.0.0.1:" + model.address().port + "/v1" }, models: { sample: {} },
  } } }))
  child = spawn(binary, ["serve", "--stdio"], {
    cwd: project, stdio: ["pipe","pipe","inherit"],
    env: { HOME: home, PATH: process.env.PATH, OPENCODE_PASSWORD: password, TEST_API_KEY: marker, AGENTXCODE_TERMINAL: "1" },
  })
  const lines = createInterface({ input: child.stdout })
  const base = JSON.parse((await once(lines, "line"))[0]).url
  async function api(path, body, { method = body ? "POST" : "GET", status, headers = {} } = {}) {
    const r = await fetch(base + "/api" + path, {
      method, headers: { Authorization: auth, "Content-Type": "application/json", ...headers },
      body: body && JSON.stringify(body),
    })
    if (status) {
      assert.equal(r.status, status, path)
      return
    }
    assert.ok(r.ok, path + " returned " + r.status)
    if (r.status !== 204) return r.json()
  }
  await api("/info", undefined, { headers: { Authorization: "" }, status: 401 })
  await api("/info", undefined, { headers: { Origin: "https://example.org" }, status: 401 })
  assert.ok((await api("/info")).capabilities.persistentPty)
  const sid = (await api("/session", { title: "Check terminal" })).data.id
  const commands = (await api("/command")).data.map(c => c.name)
  assert.ok(commands.includes("ext-review") && !commands.includes("ext-untrusted"))
  assert.ok((await api("/plugin")).data.some(p => p.id === "ext-review"))
  const call = "/session/" + sid + "/command"
  await api(call, { name: "ext-review", text: "api_key=do-not-forward" }, { status: 400 })
  await api(call, { name: "ext-review", text: "source maps" })
  for (let n = 0; n < 80; n++) {
    if (JSON.stringify(await api("/session/" + sid + "/export")).includes("Reviewed")) break
    await sleep(100)
  }
  assert.match(JSON.stringify(await api("/session/" + sid + "/export")), /Reviewed/)
  console.log("Global command plugin, project isolation and credential guards passed")

  const route = "/experimental/session/" + sid + "/terminal"
  await api(route, { command: "/bin/sh", args: ["-c", "false"] }, { status: 400 })
  const pane = (await api(route, { title: "Terminal", args: [], env: {} })).data
  const terminal = "/experimental/persistent-pty/" + pane.id
  const attach = async () => {
    const issued = (await api(terminal + "/connect-token", {})).data
    const url = base.replace("http:", "ws:") + "/api" + terminal + "/connect?input_protocol=1&ticket=" + issued.ticket
    socket = new WebSocket(url)
    socket.binaryType = "arraybuffer"
    const frames = []
    const control = []
    socket.onmessage = e => {
      if (typeof e.data === "string") control.push(JSON.parse(e.data).type)
      else frames.push(Buffer.from(e.data))
    }
    await once(socket, "open")
    for (let i = 0; i < 40 && !control.includes("replay_complete"); i++) await sleep(25)
    assert.deepEqual(control.slice(0, 2), ["attached", "replay_complete"])
    const replay = new WebSocket(url)
    await once(replay, "error")
    return frames
  }
  const frames = await attach()
  const send = text => socket.send(Buffer.concat([Buffer.from([1, 0, 80, 0, 24]), Buffer.from(text + "\n")]))
  send("export AX_VISIBLE=keep; printf 'MARK%s:%s\\n' ER \"\${TEST_API_KEY:-clean}\"")
  for (let i = 0; i < 80 && !Buffer.concat(frames).includes("MARKER:clean"); i++) await sleep(50)
  assert.ok(Buffer.concat(frames).includes("MARKER:clean"))
  socket.close()
  const snapshot = (await api(terminal + "/snapshot")).data
  assert.match(snapshot.text, /MARKER:clean/)
  assert.ok(!snapshot.text.includes(marker))
  assert.equal((await api(route)).data.length, 1)
  const resumed = await attach()
  send("printf 'RESUMED:%s\\n' \"$AX_VISIBLE\"")
  for (let i = 0; i < 80 && !Buffer.concat(resumed).includes("RESUMED:keep"); i++) await sleep(50)
  assert.ok(Buffer.concat(resumed).includes("RESUMED:keep"))
  await api(terminal, undefined, { method: "DELETE" })
  assert.equal((await api(route)).data.length, 0)
  console.log("Terminal replay, one-use tickets, reconnect, session state, environment isolation and close passed")
} finally {
  clearTimeout(deadline)
  socket?.close()
  if (child?.exitCode === null) {
    child.stdin.end()
    await once(child, "exit")
  }
  model.close()
  model.closeAllConnections()
  await rm(home, { recursive: true, force: true })
}
