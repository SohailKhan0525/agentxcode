#!/usr/bin/env node
const { spawn } = require("node:child_process")
const { accessSync, constants } = require("node:fs")
const { join } = require("node:path")
const { assets } = require("./assets.js")

function launch() {
  const [client, server] = assets().map(({ executable }) => join(__dirname, "..", "native", executable))
  for (const binary of [client, server]) {
    try {
      accessSync(binary, constants.X_OK)
    } catch {
      throw new Error("The native installation is incomplete. Run npm rebuild -g @agent-qofeno/agentx-cli --allow-scripts=@agent-qofeno/agentx-cli --ignore-scripts=false --foreground-scripts")
    }
    // Source checkouts and npm link can retain an old native directory.
    if (process.platform === "android") require("./install.js").checkAndroid(binary)
  }
  const args = process.argv.slice(2)
  if (process.platform !== "win32" && typeof process.execve === "function") {
    // Keep the same process, terminal and signals. No Node process stays resident.
    process.execve(client, [client, ...args], process.env)
    return
  }
  const child = spawn(client, args, { stdio: "inherit", shell: false })
  const signals = process.platform === "win32" ? ["SIGINT", "SIGBREAK", "SIGTERM"] : ["SIGTERM", "SIGINT", "SIGHUP", "SIGQUIT"]
  const listeners = signals.map((signal) => {
    // Windows already delivers Ctrl+C and Ctrl+Break to the child's console.
    // child.kill on Windows would terminate it without restoring the terminal.
    const forward = () => {
      if (process.platform !== "win32" || signal === "SIGTERM") child.kill(signal)
    }
    process.on(signal, forward)
    return [signal, forward]
  })
  child.once("error", fail)
  child.once("close", (code, signal) => {
    for (const [event, listener] of listeners) process.off(event, listener)
    if (signal && process.platform !== "win32") process.kill(process.pid, signal)
    else process.exitCode ??= code ?? 1
  })
}

function fail(error) {
  console.error("agentxcode: " + error.message)
  process.exitCode = 1
}

try {
  launch()
} catch (error) {
  fail(error)
}
