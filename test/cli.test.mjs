import test from "node:test"
import assert from "node:assert/strict"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { fileURLToPath } from "node:url"
import { spawnSync } from "node:child_process"

const entry = fileURLToPath(new URL("../bin/agentx.mjs", import.meta.url))

async function fixture(t, extraEnv = {}) {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "agentx-test-"))
  t.after(() => fs.rm(dir, { recursive: true, force: true }))
  const home = path.join(dir, "state")
  const isolated = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^AGENTX_/i.test(key)))
  const env = { ...isolated, AGENTX_HOME: home, PATH: "", Path: "", ...extraEnv }
  return {
    dir, home,
    invoke: (...args) => spawnSync(process.execPath, [entry, ...args], { cwd: dir, encoding: "utf8", env, timeout: 5000 }),
  }
}

test("version matches npm package", async (t) => {
  const pkg = JSON.parse(await fs.readFile(new URL("../package.json", import.meta.url), "utf8"))
  const f = await fixture(t)
  assert.equal(f.invoke("--version").stdout.trim(), pkg.version)
})

test("memory can be set, found, and erased", async (t) => {
  const f = await fixture(t)
  assert.equal(f.invoke("memory", "set", "example", "hello", "world").status, 0)
  assert.equal(f.invoke("memory", "get", "example").stdout.trim(), "hello world")
  assert.equal(f.invoke("memory", "search", "hello", "world").stdout.trim(), "example")
  assert.equal(f.invoke("memory", "forget", "example").status, 0)
  assert.equal(f.invoke("memory", "get", "example").status, 2)
})

test("memory stores a literal __proto__ key and enforces limits", async (t) => {
  const f = await fixture(t)
  assert.equal(f.invoke("memory", "set", "__proto__", "separate record").status, 0)
  assert.equal(f.invoke("memory", "get", "__proto__").stdout.trim(), "separate record")
  assert.equal(f.invoke("memory", "set", "big", "x".repeat(9000)).status, 1)
  if (process.platform !== "win32") assert.equal((await fs.stat(path.join(f.home, "memory.json"))).mode & 0o777, 0o600)
})

test("memory clear requires explicit confirmation", async (t) => {
  const f = await fixture(t)
  assert.equal(f.invoke("memory", "set", "confirm", "test").status, 0)
  assert.equal(f.invoke("memory", "clear").status, 1)
  assert.equal(f.invoke("memory", "clear", "--yes").status, 0)
  assert.equal(f.invoke("memory", "get", "confirm").status, 2)
})
