import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

const entry = fileURLToPath(new URL("../bin/agentxcode.mjs", import.meta.url))
const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"))

function fixture(t) {
  const cwd = mkdtempSync(join(tmpdir(), "agentxcode cli "))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(AGENTXCODE_|AGENTX_|PATH$)/i.test(k)))
  env.PATH = ""
  env.AGENTXCODE_HOME = join(cwd, ".state")
  env.AGENTXCODE_MODEL = "local-smoke"
  const invoke = (args, expected = 0, { launcher = entry, input } = {}) => {
    const result = spawnSync(process.execPath, [launcher, ...args], {
      cwd, env, input, encoding: "utf8", timeout: 15000,
    })
    assert.ifError(result.error)
    assert.equal(result.status, expected, result.stderr || result.stdout)
    return (expected ? result.stderr : result.stdout).trim()
  }
  return { cwd, env, invoke }
}

test("npm launcher resolves the native build outside the package directory", t => {
  const { invoke } = fixture(t)
  assert.equal(pkg.name, "@qofeno-labs/agentxcode")
  assert.equal(invoke(["--version"]), pkg.version)
  const info = JSON.parse(invoke(["doctor", "--json"]))
  assert.equal(info.version, pkg.version)
  assert.equal(info.model, "local-smoke")
  assert.equal(info.local, true)
  assert.match(info.provider, /^http:\/\/127\.0\.0\.1:/)
})

test("doctor refuses a remote provider before making a request", t => {
  const { env, invoke } = fixture(t)
  env.AGENTXCODE_BASE_URL = "https://example.invalid/v1"
  assert.match(invoke(["doctor", "--json"], 1), /loopback/i)
})

test("local file commands use the caller's directory and neutralize control codes", t => {
  const { cwd, invoke } = fixture(t)
  writeFileSync(join(cwd, "demo"), "start\x1b[2J\x07\u202eend")
  assert.match(invoke(["run", "/files"]), /^demo$/m)
  const text = invoke(["run", "/read demo"])
  assert.equal(text, "startend")
  assert.equal(invoke(["run", "-"], 0, { input: "/read demo\n" }), text)
})

test("memory respects home isolation, limits and explicit clearing", t => {
  const { cwd, env, invoke } = fixture(t)
  const home = env.AGENTXCODE_HOME
  const value = "hello & world | echo $(example)"
  invoke(["memory", "set", "key", value])
  assert.equal(invoke(["memory", "get", "key"]), value)
  if (process.platform !== "win32") assert.equal(statSync(join(home, "memory.json")).mode & 0o777, 0o600)
  env.AGENTXCODE_HOME = join(cwd, ".other")
  assert.equal(JSON.parse(invoke(["memory", "stats"])).entries, 0)
  env.AGENTXCODE_HOME = home
  invoke(["memory", "set", "key", "x".repeat(8193)], 1)
  invoke(["memory", "clear"], 1)
  assert.equal(invoke(["memory", "get", "key"]), value)
  invoke(["memory", "clear", "--yes"])
  assert.equal(JSON.parse(invoke(["memory", "stats"])).entries, 0)
  invoke(["memory", "get", "key"], 2)
})

test("missing packaged binary produces a clear failure without a cwd fallback", t => {
  const { cwd, invoke } = fixture(t)
  const isolated = join(cwd, "empty package", "bin")
  mkdirSync(isolated, { recursive: true })
  const launcher = join(isolated, "agentxcode.mjs")
  copyFileSync(entry, launcher)
  const suffix = process.platform === "win32" ? ".exe" : ""
  const name = `agentxcode-${process.platform}-${process.arch}${suffix}`
  mkdirSync(join(cwd, "native"))
  writeFileSync(join(cwd, "native", name), "invalid executable")
  assert.match(invoke(["--version"], 1, { launcher }), /Missing native build/)
})
