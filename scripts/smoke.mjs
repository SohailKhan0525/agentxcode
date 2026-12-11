import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import fs from "node:fs"
import os from "node:os"
import path from "node:path"
import { fileURLToPath } from "node:url"
import { engines, hasEngine } from "../src/engines.mjs"

const selected = process.argv.slice(2).filter((arg) => arg !== "--source")
const fromSource = process.argv.includes("--source")
const names = selected.length ? selected : Object.keys(engines)
const bin = fileURLToPath(new URL("../bin/agentx.mjs", import.meta.url))
const working = fs.mkdtempSync(path.join(os.tmpdir(), "agentx-smoke-"))
const env = { ...process.env, AGENTX_HOME: path.join(working, "agentx") }
for (const key of ["XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"]) {
  env[key] = path.join(working, key.toLowerCase())
}
function invoke(args) {
  const result = spawnSync(process.execPath, [bin, ...args], { env, cwd: working, encoding: "utf8", timeout: 30000 })
  if (result.error) throw result.error
  assert.equal(result.status, 0, result.stderr)
  return result
}
try {
  const { backends } = JSON.parse(invoke(["doctor", "--json"]).stdout)
  for (const name of names) {
    assert(hasEngine(name), "Unknown smoke test engine: " + name)
    assert(backends[name].available, `${name} is not installed`)
    if (fromSource) assert.equal(backends[name].origin, "source-build", `${name} was not built from the pinned source`)
    const version = invoke(["open", "--backend", name, "--version"]).stdout.trim()
    assert.match(version, /\d+\.\d+\.\d+/)
    const help = invoke(["run", "--backend", name, "--help"])
    assert.match(help.stdout + help.stderr, /usage|options/i)
    console.log(`${name}: ${version} (${backends[name].origin})`)
  }
} finally {
  fs.rmSync(working, { recursive: true, force: true })
}
