import { createRequire } from "node:module"
import { home, memoryCommand } from "./state.mjs"
const { version } = createRequire(import.meta.url)("../package.json")

export async function main([command, ...args] = []) {
  if (["tui","open"].includes(command) || (!command && process.stdin.isTTY && process.stdout.isTTY && process.env.TERM !== "dumb")) {
    if (args.length) throw new Error("Usage: agentx tui")
    const { tui } = await import("./tui.mjs")
    return tui({ version })
  }
  if (!command || ["help","-h","--help"].includes(command)) {
    console.log("AgentX " + version + "\nagentx tui | open | run <prompt> | memory | doctor [--json] | version\nConfigure AGENTX_BASE_URL, AGENTX_API_KEY and AGENTX_MODEL.")
    return 0
  }
  if (["version","--version","-v"].includes(command)) { console.log(version); return 0 }
  if (command === "doctor") {
    const { settings } = await import("./chat.mjs")
    const { url, key, local, model } = settings()
    const info = { version, node: process.version, platform: process.platform, home: home(), provider: new URL(url).origin, model, configured: Boolean(local || key) }
    console.log(args[0] === "--json" ? JSON.stringify(info) : Object.entries(info).map(([k,v]) => k + "  " + v).join("\n"))
    return 0
  }
  if (command === "run") {
    if (!args.length || args[0].startsWith("--")) throw new Error("Usage: agentx run <prompt>")
    const { streamChat } = await import("./chat.mjs")
    const { clean } = await import("./tui.mjs")
    await streamChat([{role:"user",content:args.join(" ")}], part => process.stdout.write(clean(part)), new AbortController().signal)
    console.log()
    return 0
  }
  if (command === "memory") return memoryCommand(args)
  if (command === "benchmark") {
    console.log(JSON.stringify({ uptimeMs: Math.round(process.uptime() * 1000), rssMiB: Math.round(process.memoryUsage().rss / 1048576) }, null, 2))
    return 0
  }
  throw new Error("Unknown command. Try agentx --help")
}
