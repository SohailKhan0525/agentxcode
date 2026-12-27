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
  const windows = process.platform === "win32"
  const command = exec(windows ? process.execPath : entry, windows ? [entry, ...args] : args, {
    env, cwd: project, timeout: 120_000, maxBuffer: 4 * 1024 * 1024,
  })
  // There is no piped context in this fixture. Windows reads until EOF.
  command.child.stdin.end()
  const { stdout } = await command
  return stdout.trim()
}

let calls = 0
let probes = 0
let denied = 0
let continuation = false
const server = createServer(async (request, response) => {
  if (request.method === "GET" && request.url === "/private/models") {
    probes++
    const auth = request.headers.authorization
    if (auth === "Bearer revoked-fixture") return response.writeHead(403).end("Fixture refusal")
    const id = auth === "Bearer first-fixture" ? "basic" : auth === "Bearer second-fixture" ? "plus" : undefined
    if (!id) return response.writeHead(401).end()
    return response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({
      data: [{ id, supported_reasoning_levels: [{ effort: "low" }, { effort: "high", disabled: true }] }, { id: "unknown-to-client" }, { id: "disabled", enabled: false }],
    }))
  }
  if (request.url.startsWith("/private/")) {
    denied++
    return response.writeHead(403).end()
  }
  assert.equal(request.headers.authorization, undefined, "local fixture must not receive account credentials")
  if (request.method !== "POST" || request.url !== "/v1/chat/completions") return response.writeHead(404).end()
  const chunks = []
  for await (const chunk of request) chunks.push(chunk)
  const body = JSON.parse(Buffer.concat(chunks).toString())
  if (!body.stream || body.model !== "sample") return response.writeHead(400).end()
  const effort = body.reasoning_effort ?? "provider default"
  assert.ok(body.messages[0].content.includes("model ID = sample, variant = " + effort + "."))
  if (body.messages.at(-1).content === "Variant check") assert.equal(effort, "high")
  calls++
  if (body.messages.some(item => item.role === "assistant" && item.content === "AgentXCode loopback OK")) continuation = true
  response.writeHead(200, { "Content-Type": "text/event-stream" })
  for (const [delta, finish_reason] of [[{ role: "assistant", content: "AgentXCode loopback OK" }, null], [{}, "stop"]]) {
    const event = { id: "chatcmpl-local", object: "chat.completion.chunk", created: 1, model: body.model, choices: [{ index: 0, delta, finish_reason }] }
    response.write("data: " + JSON.stringify(event) + "\n\n")
  }
  response.end("data: [DONE]\n\n")
})
try {
  await new Promise((resolve, reject) => server.on("error", reject).listen(0, "127.0.0.1", resolve))
  await writeFile(path.join(project, "agentxcode.json"), JSON.stringify({
    providers: { loopback: {
      name: "Local test", package: "aisdk:@ai-sdk/openai-compatible",
      settings: { baseURL: "http://127.0.0.1:" + server.address().port + "/v1" },
      models: { sample: { variants: ["low", "high"] } },
    } },
  }))
  assert.equal(await run("--version"), "agentxcode v5.4.0")
  const report = JSON.parse(await run("doctor", "--json"))
  assert.ok(["ok", "warning"].includes(report.status))
  assert.ok(report.checks.length > 0)
  assert.equal(report.warnings, report.checks.filter(check => check.status === "warning").length)
  assert.match(await run("upgrade", "--check"), /npm install -g @agent-qofeno\/agentx-cli@latest/)
  const listing = await run("--standalone", "models")
  assert.match(listing, /^loopback\/sample\r?$/m)
  assert.doesNotMatch(listing, /^opencode(-zen|-go)?\//im)
  assert.equal(await run("--standalone", "run", "-m", "loopback/sample", "Hello"), "AgentXCode loopback OK")
  assert.equal(calls, 1)
  const sessions = async () => JSON.parse(await run("--standalone", "session", "list", "--format", "json"))
  // On Windows the runner can use an 8.3 alias when entering this directory.
  // A new process must find the saved session by the original spelling too.
  const list = await sessions()
  assert.equal(list.length, 1, "session list must find the saved project after restarting")
  const [first] = list
  assert.match(first.id, /^ses_/)
  assert.equal(await run("--standalone", "run", "--session", first.id, "Continue"), "AgentXCode loopback OK")
  assert.ok(continuation, "the project should retain its history across service restarts")
  assert.equal(calls, 2)
  const saved = await run("--standalone", "session", "export", first.id)
  assert.equal(JSON.parse(saved).messages.filter(m => m.type === "assistant").length, 2)
  const markdown = await run("--standalone", "session", "export", first.id, "--markdown")
  assert.match(markdown, /## User\s+Hello/)
  assert.match(markdown, /## Assistant\s+AgentXCode loopback OK/)
  const safeText = await run("--standalone", "session", "export", first.id, "--markdown", "--sanitize")
  assert.doesNotMatch(safeText, /AgentXCode loopback OK|Hello|Continue/)
  const redacted = await run("--standalone", "session", "export", first.id, "--sanitize")
  assert.doesNotMatch(redacted, /AgentXCode loopback OK|Hello|Continue/)
  await writeFile(path.join(project,"conversation.json"), saved, {mode:0o600})
  await run("--standalone", "session", "delete", first.id)
  assert.equal((await sessions()).length, 0)
  await run("--standalone", "session", "import", "conversation.json")
  assert.equal((await sessions())[0].id, first.id)
  assert.equal(calls, 2)
  const choices = (await run("--standalone", "models", "--variants")).split(/\r?\n/)
  assert.ok(choices.includes("loopback/sample#high") && choices.includes("loopback/sample#low"))
  await assert.rejects(run("--standalone", "run", "-m", "loopback/sample#unknown", "Invalid choice"))
  assert.equal(calls, 2, "invalid variant must never reach inference")
  assert.equal(await run("--standalone", "run", "-m", "loopback/sample#high", "Variant check"), "AgentXCode loopback OK")
  assert.equal(calls, 3)
  // Credentials live only in the trusted profile. The project also contains
  // a standalone, keyless loopback provider, which must remain independent.
  const restricted = async key => {
    env.AGENTXCODE_CONFIG_CONTENT = JSON.stringify({ providers: { restricted: {
      name: "Limited account", package: "aisdk:@ai-sdk/openai-compatible",
      settings: { apiKey: key, baseURL: "http://127.0.0.1:" + server.address().port + "/private" },
      models: { basic: {}, plus: {}, disabled: {} },
    } } })
    const models = await run("--standalone", "models")
    assert.ok(!models.includes(key))
    assert.match(models, /^loopback\/sample\r?$/m)
    return models.split(/\r?\n/).filter(s => s.startsWith("restricted/"))
  }
  assert.deepEqual(await restricted("first-fixture"), ["restricted/basic"])
  const verified = await run("--standalone", "models", "--variants")
  assert.match(verified, /^restricted\/basic#low\r?$/m)
  assert.doesNotMatch(verified, /restricted\/basic#high/)
  assert.deepEqual(await restricted("second-fixture"), ["restricted/plus"])
  await assert.rejects(run("--standalone", "run", "-m", "restricted/basic", "Never send this"), error => {
    assert.doesNotMatch(error.stderr, /second-fixture/)
    return true
  })
  // An unrelated account's credential in the body must not reach a keyless
  // provider or get appended to the existing conversation.
  const beforeReport = probes
  const reportWithKey = await run("doctor", "--json")
  assert.doesNotMatch(reportWithKey, /second-fixture/)
  assert.equal(probes, beforeReport, "the local report must not contact providers")
  await assert.rejects(run("--standalone", "run", "--session", first.id, "Private second-fixture"), error => {
    assert.doesNotMatch(error.stdout + error.stderr, /second-fixture/)
    return true
  })
  assert.equal(calls, 3, "credential-bearing prompt reached inference")
  assert.doesNotMatch(await run("--standalone", "session", "export", first.id), /second-fixture/)
  console.log("Local report and cross-provider credential protection passed")
  assert.deepEqual(await restricted("revoked-fixture"), [])
  assert.equal(denied, 0, "a model outside account access must be rejected before inference")
  assert.ok(probes >= 3)
  console.log("Scoped model discovery, key rotation, direct-model refusal and revocation passed")
  console.log("The installed AgentXCode client and companion passed discovery and streaming on", process.platform, process.arch)
} finally {
  server.close()
  server.closeAllConnections()
  await rm(project, { recursive: true, force: true, maxRetries: 5 })
}
