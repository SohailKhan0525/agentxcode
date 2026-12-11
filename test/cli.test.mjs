import test from "node:test"
import assert from "node:assert/strict"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { spawnSync } from "node:child_process"

const entry = path.resolve("bin/agentx.mjs")
const root = await fs.mkdtemp(path.join(os.tmpdir(), "agentx-test-"))
const env = { ...process.env, AGENTX_HOME: root }
function invoke(...args) {
  return spawnSync(process.execPath, [entry, ...args], { encoding: "utf8", env, timeout: 5000 })
}
test("version matches npm package", async () => {
  const pkg = JSON.parse(await fs.readFile("package.json", "utf8"))
  assert.equal(invoke("--version").stdout.trim(), pkg.version)
})
test("backends are explicitly enumerated", () => {
  const result = invoke("backend", "list")
  assert.equal(result.status, 0)
  assert.match(result.stdout, /codex/)
})
test("memory is local and can be deleted", () => {
  assert.equal(invoke("memory", "set", "example", "hello", "world").status, 0)
  assert.equal(invoke("memory", "get", "example").stdout.trim(), "hello world")
  assert.match(invoke("memory", "search", "world").stdout, /example/)
  assert.equal(invoke("memory", "forget", "example").status, 0)
  assert.equal(invoke("memory", "get", "example").status, 2)
})
test("memory rejects oversized values", () => {
  const result = invoke("memory", "set", "big", "x".repeat(9000))
  assert.equal(result.status, 1)
})
test("doctor emits machine readable offline diagnostics", () => {
  const result = invoke("doctor", "--json")
  assert.equal(result.status, 0)
  assert.equal(JSON.parse(result.stdout).offline, true)
})
test("an unavailable backend fails closed", () => {
  const result = invoke("backend", "use", "nonexistent")
  assert.equal(result.status, 1)
})
test("memory clear requires explicit confirmation", () => {
  assert.equal(invoke("memory", "set", "confirm", "test").status, 0)
  assert.equal(invoke("memory", "clear").status, 1)
  assert.equal(invoke("memory", "clear", "--yes").status, 0)
  assert.equal(invoke("memory", "get", "confirm").status, 2)
})
test.after(() => fs.rm(root, { recursive: true, force: true }))
