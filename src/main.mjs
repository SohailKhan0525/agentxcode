import fs from "node:fs/promises"
import { createRequire } from "node:module"
import { engines, hasEngine, resolveEngine, runEngine } from "./engines.mjs"
import { home, memoryCommand, readState, writeState } from "./state.mjs"

const { version } = createRequire(import.meta.url)("../package.json")
const defaultBackend = "opencode"

function help() {
  return [
    "AGENTX CODE " + version,
    "",
    "  agentx tui [--backend opencode|kilo|codex]",
    "  agentx open [--backend opencode|kilo|codex] [engine options]",
    "  agentx run [--backend opencode|kilo|codex] [engine options] <prompt>",
    "  agentx backend list | use <name>",
    "  agentx memory set|get|list|search|forget|clear|stats|prune",
    "  agentx doctor [--json]",
    "  agentx version",
    "",
    "AgentX runs one engine at a time. Local memory is never sent to engines automatically.",
    "Use 'agentx doctor' to find installed engines.",
  ].join("\n")
}

function checkedBackend(name) {
  if (!hasEngine(name)) throw new Error("Choose one of: " + Object.keys(engines).join(", "))
  return name
}

async function selectedBackend() {
  const saved = await readState("config.json", { backend: defaultBackend })
  return checkedBackend(saved?.backend)
}

async function doctor(json) {
  const dir = home()
  const stateMode = await fs.stat(dir)
    .then((stat) => (stat.mode & 0o777).toString(8))
    .catch((error) => { if (error.code !== "ENOENT") throw error; return null })
  const backends = {}
  for (const name of Object.keys(engines)) {
    try {
      const found = resolveEngine(name)
      backends[name] = {
        available: Boolean(found), origin: found?.origin ?? null, path: found?.command ?? null,
        sourceRevision: engines[name].revision,
      }
    } catch (error) {
      backends[name] = { available: false, error: error.message, sourceRevision: engines[name].revision }
    }
  }
  const result = { version, offline: true, node: process.version, platform: process.platform, arch: process.arch, home: dir, homeMode: stateMode, backends }
  if (json) console.log(JSON.stringify(result, null, 2))
  else {
    console.log(`AgentX ${version} | Node ${process.version} | ${process.platform}/${process.arch}`)
    console.log(`Local data: ${dir} (${stateMode === null ? "not created" : "mode " + stateMode})`)
    for (const [name, backend] of Object.entries(backends)) {
      console.log(`${name}: ${backend.error ?? (backend.available ? `${backend.origin} (${backend.path})` : "not installed")}`)
    }
  }
  return 0
}

export async function main([command, ...args] = []) {
  if (command === "tui" || (!command && process.stdin.isTTY && process.stdout.isTTY && process.env.TERM !== "dumb")) {
    if (args.length && !(args.length === 2 && args[0] === "--backend")) {
      throw new Error("Usage: agentx tui [--backend <name>]")
    }
    const backend = args.length ? checkedBackend(args[1]) : await selectedBackend()
    const { tui } = await import("./tui.mjs")
    return tui({ backend, version })
  }
  if (!command || ["help", "-h", "--help"].includes(command)) {
    console.log(help())
    return 0
  }
  if (["version", "--version", "-v"].includes(command)) {
    console.log(version)
    return 0
  }
  if (command === "doctor") {
    if (args.length && !(args.length === 1 && args[0] === "--json")) throw new Error("Usage: agentx doctor [--json]")
    return doctor(args[0] === "--json")
  }
  if (command === "backend") {
    if (!args.length || (args.length === 1 && args[0] === "list")) {
      const selected = await selectedBackend()
      for (const [name, engine] of Object.entries(engines)) {
        console.log(`${name === selected ? "*" : " "} ${name} — ${engine.label} (${engine.package})`)
      }
      return 0
    }
    if (args.length === 2 && args[0] === "use") {
      const chosen = checkedBackend(args[1])
      await writeState("config.json", { backend: chosen })
      console.log("Default backend: " + chosen)
      return 0
    }
    throw new Error("Usage: agentx backend list | use <name>")
  }
  if (command === "memory") return memoryCommand(args)
  if (command === "benchmark") {
    console.log(JSON.stringify({ uptimeMs: Math.round(process.uptime() * 1000), rssMiB: Math.round(process.memoryUsage().rss / 1048576) }, null, 2))
    return 0
  }
  if (command === "open" || command === "run") {
    const explicit = args[0] === "--backend" ? checkedBackend(args[1]) : undefined
    if (explicit) args = args.slice(2)
    return runEngine(explicit ?? await selectedBackend(), args, { interactive: command === "open" })
  }
  throw new Error("Unknown command: " + command + "\n" + help())
}
