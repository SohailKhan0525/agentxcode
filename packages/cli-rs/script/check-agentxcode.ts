// Exercise the native binary, its own companion and a local streaming provider.
// Run from packages/cli-rs after building, with AGENTXCODE_SERVER_BIN set.
import assert from "node:assert/strict"
import { mkdtemp, rm } from "node:fs/promises"
import os from "node:os"
import path from "node:path"

const companion = process.env.AGENTXCODE_SERVER_BIN
assert(companion && path.isAbsolute(companion))
const binary = path.resolve(process.argv[2] || "target/debug/agentxcode")
const home = await mkdtemp(path.join(os.tmpdir(), "agentxcode-check-"))
const calls: string[] = []
const server = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  async fetch(request) {
    const url = new URL(request.url)
    if (request.method !== "POST" || url.pathname !== "/v1/chat/completions") return new Response(null, { status: 404 })
    const body = (await request.json()) as { model: string; stream: boolean }
    if (!body.stream || body.model !== "sample") return new Response(null, { status: 400 })
    calls.push(body.model)
    const chunk = (delta: object, finish_reason: string | null) => {
      const payload = {
        id: "chatcmpl-agentxcode",
        object: "chat.completion.chunk",
        created: 1,
        model: body.model,
        choices: [{ index: 0, delta, finish_reason }],
      }
      return `data: ${JSON.stringify(payload)}\n\n`
    }
    const message = chunk({ role: "assistant", content: "AgentXCode loopback OK" }, null)
    return new Response(message + chunk({}, "stop") + "data: [DONE]\n\n", {
      headers: { "Content-Type": "text/event-stream" },
    })
  },
})

async function run(...args: string[]) {
  const child = Bun.spawn([binary, "--standalone", ...args], {
    cwd: home,
    env: {
      HOME: home,
      PATH: process.env.PATH,
      AGENTXCODE_SERVER_BIN: companion,
      OPENCODE_CHANNEL: "local",
      OPENCODE_DISABLE_AUTOUPDATE: "1",
      OPENCODE_DISABLE_MODELS_FETCH: "1",
      TERM: "dumb",
    },
    stdout: "pipe",
    stderr: "pipe",
    stdin: "ignore",
  })
  const [status, output, errors] = await Promise.all([child.exited, child.stdout.text(), child.stderr.text()])
  assert.equal(status, 0, errors)
  return output.trim()
}

try {
  const config = {
    providers: {
      loopback: {
        name: "Local test",
        package: "aisdk:@ai-sdk/openai-compatible",
        settings: { baseURL: `http://127.0.0.1:${server.port}/v1` },
        models: { sample: {} },
      },
    },
  }
  await Bun.write(path.join(home, "agentxcode.json"), JSON.stringify(config))
  assert.match(await run("models"), /^loopback\/sample$/m)
  assert.equal(await run("run", "-m", "loopback/sample", "Return a short greeting"), "AgentXCode loopback OK")
  assert(calls.length > 0)
  console.log("AgentXCode discovered and streamed from a local provider without an API key.")
} finally {
  server.stop(true)
  await rm(home, { force: true, recursive: true })
}
