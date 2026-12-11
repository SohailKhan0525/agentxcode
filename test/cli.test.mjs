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

test("backend choices persist and reject names inherited from Object.prototype", async (t) => {
  const f = await fixture(t)
  assert.match(f.invoke("backend", "list").stdout, /^\* opencode/m)
  assert.equal(f.invoke("backend", "use", "constructor").status, 1)
  assert.equal(f.invoke("backend", "use", "codex").status, 0)
  assert.match(f.invoke("backend", "list").stdout, /^\* codex/m)
  assert.equal(f.invoke("run", "--backend", "toString").status, 1)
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

test("doctor resolves paths without executing the installed engine", async (t) => {
  const f = await fixture(t, { AGENTX_CODEX_BIN: process.execPath })
  const result = f.invoke("doctor", "--json")
  assert.equal(result.status, 0, result.stderr)
  const doctor = JSON.parse(result.stdout)
  assert.equal(doctor.offline, true)
  assert.equal(doctor.backends.codex.origin, "explicit")
  assert.equal(doctor.backends.codex.path, process.execPath)
  assert.match(doctor.backends.codex.sourceRevision, /^[a-f0-9]{40}$/)
  await assert.rejects(fs.stat(f.home), { code: "ENOENT" })
})

const forward = 'console.log(JSON.stringify({ args: process.argv.slice(2), cwd: process.cwd() })); process.exitCode = 19'
for (const [engine, subcommand] of [["opencode", "run"], ["kilo", "run"], ["codex", "exec"]]) {
  test(`run dispatches to ${engine} ${subcommand}, preserving literal arguments and exit status`, async (t) => {
    const f = await fixture(t, { [`AGENTX_${engine.toUpperCase()}_BIN`]: process.execPath })
    await fs.writeFile(path.join(f.dir, subcommand), forward)
    const prompt = ["a prompt with spaces", "--", "--backend", "not-an-agentx-option"]
    const r = f.invoke("run", "--backend", engine, ...prompt)
    assert.equal(r.status, 19, r.stderr)
    const reported = JSON.parse(r.stdout)
    assert.deepEqual(reported.args, prompt)
    // Windows may print the 8.3 spelling of the same working directory.
    assert.equal(await fs.realpath(reported.cwd), await fs.realpath(f.dir))
  })
}

test("open does not inject a noninteractive command before engine options", async (t) => {
  const f = await fixture(t, { AGENTX_KILO_BIN: process.execPath })
  const script = path.join(f.dir, "interactive.cjs")
  await fs.writeFile(script, forward)
  const r = f.invoke("open", "--backend", "kilo", script, "value")
  assert.equal(r.status, 19, r.stderr)
  assert.deepEqual(JSON.parse(r.stdout).args, ["value"])
})

test("missing backend and invalid executable override fail clearly", async (t) => {
  const f = await fixture(t, { AGENTX_KILO_BIN: "./relative-path" })
  const kilo = f.invoke("open", "--backend", "kilo", "--version")
  assert.equal(kilo.status, 1)
  assert.match(kilo.stderr, /absolute path/)
  const g = await fixture(t)
  // A source build is installed only when its receipt is available.
  if (!JSON.parse(g.invoke("doctor", "--json").stdout).backends.codex.available) {
    const codex = g.invoke("open", "--backend", "codex", "--version")
    assert.equal(codex.status, 1)
    assert.match(codex.stderr, /install @openai\/codex/)
  }
})
