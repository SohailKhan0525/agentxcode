import fs from "node:fs/promises"
import fsSync from "node:fs"
import os from "node:os"
import path from "node:path"
import { spawn, spawnSync } from "node:child_process"
import { randomUUID } from "node:crypto"
import { fileURLToPath } from "node:url"

export const VERSION = "4.0.0-beta.0"
const backends = Object.freeze({ opencode: "opencode", kilo: "kilo", codex: "codex" })
const maxRecords = 500
const maxBytes = 1024 * 1024
const maxValueBytes = 8192
const started = performance.now()
const selfPath = fileURLToPath(import.meta.url)

export function home() {
  const configured = process.env.AGENTX_HOME
  return configured ? path.resolve(configured) : path.join(os.homedir(), ".agentx-code")
}
function file(name) { return path.join(home(), name) }
async function readJSON(name, fallback) {
  let raw
  try { raw = await fs.readFile(file(name), "utf8") }
  catch (error) {
    if (error.code === "ENOENT") return fallback
    throw error
  }
  return JSON.parse(raw)
}
async function writeJSON(name, value) {
  const dir = home()
  await fs.mkdir(dir, { recursive: true, mode: 0o700 })
  const destination = file(name)
  try {
    const stat = await fs.lstat(destination)
    if (stat.isSymbolicLink()) throw new Error("Refusing to overwrite a symlink")
  } catch (error) {
    if (error.code !== "ENOENT") throw error
  }
  const data = JSON.stringify(value, null, 2) + "\n"
  if (Buffer.byteLength(data) > maxBytes) throw new Error("Local data limit (1 MiB) exceeded")
  const tmp = path.join(dir, "." + name + "." + randomUUID())
  try {
    await fs.writeFile(tmp, data, { mode: 0o600, flag: "wx" })
    await fs.rename(tmp, destination)
  } finally { await fs.rm(tmp, { force: true }) }
}
function help() {
  return [
    "AGENTX CODE " + VERSION,
    "Local-first open-source coding CLI. No required account or hosted backend.",
    "",
    "  agentx run [--backend opencode|kilo|codex] [prompt...]",
    "  agentx backend list | use <name>",
    "  agentx memory set <key> <value>",
    "  agentx memory get <key>",
    "  agentx memory list | search <term> | forget <key> | clear | stats | prune",
    "  agentx doctor [--json]",
    "  agentx benchmark",
    "  agentx version",
    "",
    "Other engines are user-installed and opt-in. Memory is explicit, local, and bounded.",
    "Warning: AGENTX does not yet sandbox the third-party engine you launch."
  ].join("\n")
}
async function config() {
  const cfg = await readJSON("config.json", { backend: "opencode" })
  return backends[cfg.backend] ? cfg : { backend: "opencode" }
}
async function backendCommand(args) {
  const [action, value] = args
  if (!action || action === "list") {
    const cfg = await config()
    for (const name of Object.keys(backends)) {
      console.log((name === cfg.backend ? "* " : "  ") + name + " (requires separate installation)")
    }
    return 0
  }
  if (action === "use") {
    if (!backends[value]) throw new Error("Backend must be opencode, kilo or codex")
    await writeJSON("config.json", { backend: value })
    console.log("Default backend: " + value)
    return 0
  }
  throw new Error("Usage: agentx backend list | use <name>")
}
async function memoryCommand(args) {
  const [action, key, ...rest] = args
  const records = await readJSON("memory.json", {})
  if (Array.isArray(records) || !records || typeof records !== "object") throw new Error("Invalid memory database")
  if (action === "set") {
    if (!key || !rest.length) throw new Error("Usage: agentx memory set <key> <value>")
    if (key.length > 128 || !/^[a-zA-Z0-9_.:-]+$/.test(key)) throw new Error("Invalid memory key")
    const value = rest.join(" ")
    if (Buffer.byteLength(value) > maxValueBytes) throw new Error("Memory value exceeds 8 KiB")
    if (!Object.hasOwn(records, key) && Object.keys(records).length >= maxRecords) throw new Error("500-record memory limit reached")
    records[key] = { value, updatedAt: new Date().toISOString() }
    await writeJSON("memory.json", records)
    console.log("Saved locally. Use 'agentx memory forget " + key + "' to erase it.")
    return 0
  }
  if (action === "get") {
    if (!key) throw new Error("Memory key required")
    if (!Object.hasOwn(records, key)) return 2
    console.log(records[key].value)
    return 0
  }
  if (action === "forget") {
    if (!key) throw new Error("Memory key required")
    delete records[key]
    await writeJSON("memory.json", records)
    console.log("Memory entry deleted")
    return 0
  }
  if (action === "clear") {
    if (key !== "--yes") throw new Error("Usage: agentx memory clear --yes (irreversible)")
    await writeJSON("memory.json", {})
    console.log("All AgentX memory entries deleted")
    return 0
  }
  if (action === "list") {
    for (const name of Object.keys(records).sort()) console.log(name)
    return 0
  }
  if (action === "search") {
    if (!key) throw new Error("Search term required")
    const term = key.toLowerCase()
    for (const [name, record] of Object.entries(records)) {
      if (name.toLowerCase().includes(term) || String(record.value).toLowerCase().includes(term)) console.log(name)
    }
    return 0
  }
  if (action === "stats") {
    console.log(JSON.stringify({ entries: Object.keys(records).length, bytes: Buffer.byteLength(JSON.stringify(records)), maxRecords, maxBytes }, null, 2))
    return 0
  }
  if (action === "prune") {
    const days = Number(key || "90")
    if (!Number.isInteger(days) || days < 1 || days > 3650) throw new Error("Prune age must be 1-3650 days")
    const cutoff = Date.now() - days * 86400000
    let count = 0
    for (const [name, record] of Object.entries(records)) {
      if (new Date(record.updatedAt).getTime() < cutoff) { delete records[name]; count++ }
    }
    await writeJSON("memory.json", records)
    console.log("Pruned " + count + " entries")
    return 0
  }
  throw new Error("Usage: agentx memory set|get|list|search|forget|clear|stats|prune")
}
function available(bin) {
  try {
    const output = spawnSync(bin, ["--version"], { encoding: "utf8", timeout: 2000, shell: false, windowsHide: true })
    return output.status === 0
  } catch { return false }
}
async function doctor(args) {
  const dir = home()
  let mode = "not created"
  try { mode = ( (await fs.stat(dir)).mode & 0o777 ).toString(8) }
  catch (error) { if (error.code !== "ENOENT") throw error }
  const engines = Object.fromEntries(Object.entries(backends).map(([name, bin]) => [name, available(bin)]))
  const result = {
    version: VERSION, offline: true, platform: process.platform, arch: process.arch,
    node: process.version, rssMB: Math.round(process.memoryUsage().rss / 1048576),
    home: dir, homeMode: mode, backends: engines,
    warnings: [
      ...(process.platform !== "win32" && mode !== "not created" && (parseInt(mode, 8) & 0o077) ? ["Home directory is accessible by others"] : []),
      "External coding engines are NOT sandboxed by AGENTX."
    ]
  }
  if (args.includes("--json")) console.log(JSON.stringify(result, null, 2))
  else {
    console.log("AGENTX doctor: offline checks")
    console.log("Node " + result.node + " | " + result.platform + "/" + result.arch + " | RSS " + result.rssMB + " MiB")
    console.log("Local data: " + dir + " (mode " + mode + ")")
    for (const [name, installed] of Object.entries(engines)) console.log(name + ": " + (installed ? "installed" : "not installed"))
    for (const warning of result.warnings) console.warn("Warning: " + warning)
  }
  return 0
}
function runBackend(args) {
  let preferred
  const idx = args.indexOf("--backend")
  if (idx >= 0) {
    preferred = args[idx + 1]
    if (!backends[preferred]) throw new Error("Unsupported backend")
    args = [...args.slice(0, idx), ...args.slice(idx + 2)]
  }
  return config().then((cfg) => new Promise((resolve, reject) => {
    const backend = preferred || cfg.backend
    // These engines expose different run/exec commands.
    const command = backend === "codex" ? "exec" : "run"
    const child = spawn(backends[backend], [command, ...args], {
      stdio: "inherit", shell: false, windowsHide: false, env: { ...process.env, AGENTX_BACKEND: backend }
    })
    child.on("error", (error) => reject(new Error("Could not start " + backend + ": " + error.message + ". Install its CLI separately.")))
    child.on("exit", (code, signal) => {
      if (signal) resolve(128 + (os.constants.signals[signal] || 1))
      else resolve(code ?? 1)
    })
  }))
}
export async function main(args = []) {
  const [cmd, ...rest] = args
  if (!cmd || cmd === "help" || cmd === "--help" || cmd === "-h") { console.log(help()); return 0 }
  if (["--version", "-v", "version"].includes(cmd)) { console.log(VERSION); return 0 }
  if (cmd === "backend") return backendCommand(rest)
  if (cmd === "memory") return memoryCommand(rest)
  if (cmd === "run") return runBackend(rest)
  if (cmd === "doctor") return doctor(rest)
  if (cmd === "benchmark") {
    console.log(JSON.stringify({ startupMs: Math.round(performance.now() - started), rssMB: Math.round(process.memoryUsage().rss / 1048576), note: "Single-run diagnostic, not a comparative benchmark." }, null, 2))
    return 0
  }
  throw new Error("Unknown command: " + cmd + "\n" + help())
}
