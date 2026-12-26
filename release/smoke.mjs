// Exercise the installed npm entry point and its sibling service in an empty
// project. The loopback fixture requires no external provider or credentials.
import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import { tmpdir } from "node:os"
import path from "node:path"
import { promisify } from "node:util"

const exec = promisify(execFile)
const root = path.resolve(process.argv[2])
const entry = path.join(root, "bin/agentxcode.js")
const project = await mkdtemp(path.join(tmpdir(), "agentxcode test "))
const env = { HOME: project, USERPROFILE: project, PATH: process.env.PATH, TERM: "dumb" }
for (const key of ["SystemRoot", "TEMP", "TMP", "ComSpec", "PATHEXT", "WINDIR", "SYSTEMDRIVE", "LANG"]) {
  if (process.env[key]) env[key] = process.env[key]
}
if (process.platform === "win32") {
  env.APPDATA = path.join(project, "Roaming")
  env.LOCALAPPDATA = path.join(project, "Local")
}
const run = async (...args) => {
  console.log("Checking", args.slice(0, 2).join(" "))
  const command = exec(process.execPath, [entry, ...args], {
    env, cwd: project, timeout: 120_000, maxBuffer: 4 * 1024 * 1024,
  })
  // There is no piped context in this fixture. Windows reads until EOF.
  command.child.stdin.end()
  const { stdout } = await command
  return stdout.trim()
}

let calls = 0
const server = createServer(async (request, response) => {
  if (request.method !== "POST" || request.url !== "/v1/chat/completions") return response.writeHead(404).end()
  const chunks = []
  for await (const chunk of request) chunks.push(chunk)
  const body = JSON.parse(Buffer.concat(chunks).toString())
  if (!body.stream || body.model !== "sample") return response.writeHead(400).end()
  calls++
  response.writeHead(200, { "Content-Type": "text/event-stream" })
  for (const [delta, finish_reason] of [[{ role: "assistant", content: "AgentXCode loopback OK" }, null], [{}, "stop"]]) {
    const event = { id: "chatcmpl-local", object: "chat.completion.chunk", created: 1, model: body.model, choices: [{ index: 0, delta, finish_reason }] }
    response.write("data: " + JSON.stringify(event) + "\n\n")
  }
  response.end("data: [DONE]\n\n")
})
try {
  await new Promise((resolve, reject) => server.on("error", reject).listen(0, "127.0.0.1", resolve))
  await writeFile(path.join(project, "opencode.json"), JSON.stringify({
    providers: { loopback: {
      name: "Local test", package: "aisdk:@ai-sdk/openai-compatible",
      settings: { baseURL: "http://127.0.0.1:" + server.address().port + "/v1" },
      models: { sample: {} },
    } },
  }))
  assert.equal(await run("--version"), "agentxcode v5.0.0")
  assert.match(await run("upgrade", "--check"), /npm install -g @agent-qofeno\/agentx-cli@latest/)
  const listing = await run("--standalone", "models")
  assert.match(listing, /^loopback\/sample\r?$/m)
  assert.doesNotMatch(listing, /^opencode(-zen|-go)?\//im)
  assert.equal(await run("--standalone", "run", "-m", "loopback/sample", "Hello"), "AgentXCode loopback OK")
  assert.ok(calls > 0)
  console.log("The installed AgentXCode client and companion passed discovery and streaming on", process.platform, process.arch)
} finally {
  server.close()
  server.closeAllConnections()
  await rm(project, { recursive: true, force: true, maxRetries: 5 })
}
