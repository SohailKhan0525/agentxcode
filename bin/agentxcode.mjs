#!/usr/bin/env node
import { spawn } from "node:child_process"
import { binary, name, target } from "./native.mjs"

function fail(message) {
  console.error(`agentxcode: ${message}`)
  process.exitCode = 1
}

function launch() {
  if (!binary) {
    return fail(`No native build for ${target}. Try building from source with Cargo.`)
  }
  // Register before spawning so an immediate interrupt cannot orphan Rust.
  const { platform } = process
  const signals = platform === "win32" ? ["SIGINT", "SIGTERM"] : ["SIGINT", "SIGTERM", "SIGHUP", "SIGQUIT"]
  const forwards = signals.map(signal => {
    const forward = () => child.kill(signal)
    process.on(signal, forward)
    return [signal, forward]
  })
  const child = spawn(binary, process.argv.slice(2), { stdio: "inherit" })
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
