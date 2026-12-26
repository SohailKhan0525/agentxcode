#!/usr/bin/env node
import { spawn } from "node:child_process"
import { fileURLToPath } from "node:url"

const { platform, arch } = process
const target = `${platform}-${arch}`

function fail(message) {
  console.error(`agentxcode: ${message}`)
  process.exitCode = 1
}

function launch() {
  const desktop = ["linux", "darwin", "win32"].includes(platform) && ["x64", "arm64"].includes(arch)
  const android = platform === "android" && ["arm64", "arm", "x64", "ia32"].includes(arch)
  if (!desktop && !android) {
    return fail(`No native build for ${target}. Try building from source with Cargo.`)
  }
  // Resolve relative to this package even when the command is a global npm symlink.
  const name = `agentxcode-${target}${platform === "win32" ? ".exe" : ""}`
  const binary = fileURLToPath(new URL(`../native/${name}`, import.meta.url))
  const child = spawn(binary, process.argv.slice(2), { stdio: "inherit" })
  const signals = platform === "win32" ? ["SIGINT", "SIGTERM"] : ["SIGINT", "SIGTERM", "SIGHUP", "SIGQUIT"]
  const forwards = signals.map(signal => {
    const forward = () => child.kill(signal)
    process.on(signal, forward)
    return [signal, forward]
  })
  child.once("error", error => {
    if (error.code === "ENOENT") {
      fail(`Missing native build for ${target}. Reinstall the npm package or run npm run build in a source checkout.`)
    } else {
      fail(`Cannot launch ${name} (${error.code ?? error.message}).`)
    }
  })
  child.once("close", (code, signal) => {
    for (const [event, forward] of forwards) process.off(event, forward)
    if (signal && platform !== "win32") process.kill(process.pid, signal)
    else process.exitCode ??= code ?? 1
  })
}

launch()
