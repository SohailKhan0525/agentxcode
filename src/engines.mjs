import { spawn } from "node:child_process"
import { accessSync, constants, readFileSync, statSync } from "node:fs"
import { createRequire } from "node:module"
import { constants as osConstants } from "node:os"
import path from "node:path"
import { fileURLToPath } from "node:url"

const require = createRequire(import.meta.url)
export const engines = require("./engines.json")
export const projectRoot = fileURLToPath(new URL("../", import.meta.url))
const windows = process.platform === "win32"

export const binName = (name) => name + (windows ? ".exe" : "")
export const sourceRoot = (name) => path.join(projectRoot, "upstreams", name)
export const receiptFile = (name) => path.join(projectRoot, ".agentx-builds", name + ".json")
export const hasEngine = (name) => typeof name === "string" && Object.hasOwn(engines, name)
export const binVariable = (name) => `AGENTX_${name.toUpperCase()}_BIN`

function isExecutable(candidate) {
  try {
    accessSync(candidate, windows ? constants.F_OK : constants.X_OK)
    return statSync(candidate).isFile()
  } catch {
    return false
  }
}

export function resolveEngine(name, env = process.env) {
  const override = env[binVariable(name)]
  if (override) {
    if (!path.isAbsolute(override) || !isExecutable(override) || (windows && !/\.exe$/i.test(override))) {
      throw new Error(`${binVariable(name)} must point to an absolute path to an executable${windows ? " .exe" : ""}`)
    }
    return { command: override, args: [], origin: "explicit" }
  }
  try {
    const local = JSON.parse(readFileSync(receiptFile(name), "utf8"))
    const filename = path.resolve(sourceRoot(name), local.artifact)
    const relative = path.relative(sourceRoot(name), filename)
    if (local.revision === engines[name].revision && relative && !relative.startsWith(".." + path.sep)
      && relative !== ".." && !path.isAbsolute(relative) && isExecutable(filename)) {
      return { command: filename, args: [], origin: "source-build" }
    }
  } catch (error) {
    if (error.code !== "ENOENT") throw new Error(`Cannot read the ${name} source-build receipt: ${error.message}`)
  }
  const searchPath = env.PATH ?? env.Path ?? env.path ?? ""
  for (const folder of searchPath.split(path.delimiter)) {
    // Do not treat an empty or relative PATH entry as the working directory.
    if (!path.isAbsolute(folder)) continue
    const filename = path.join(folder, binName(name))
    if (isExecutable(filename)) return { command: filename, args: [], origin: "path" }
    if (!windows) continue
    // Resolve supported npm shims to the package's JS entry point, without executing cmd.exe.
    if (!isExecutable(path.join(folder, name + ".cmd"))) continue
    for (const nodeModules of [path.join(folder, "node_modules"), path.join(folder, "..")]) {
      const packageRoot = path.resolve(nodeModules, engines[name].package)
      try {
        const metadata = JSON.parse(readFileSync(path.join(packageRoot, "package.json"), "utf8"))
        const script = typeof metadata.bin === "string" ? metadata.bin : metadata.bin?.[name]
        if (metadata.name !== engines[name].package || typeof script !== "string") continue
        const target = path.resolve(packageRoot, script)
        const relative = path.relative(packageRoot, target)
        if (!relative || relative === ".." || relative.startsWith(".." + path.sep) || path.isAbsolute(relative)) continue
        if (!isExecutable(target)) continue
        if (/\.exe$/i.test(target)) return { command: target, args: [], origin: "npm" }
        const header = readFileSync(target, "utf8").slice(0, 160)
        if (/\.[cm]?js$/i.test(target) || /^#![^\n]*\bnode\b/.test(header)) {
          return { command: process.execPath, args: [target], origin: "npm" }
        }
      } catch {
        // A missing or unrecognized shim is not an executable candidate.
      }
    }
  }
  return null
}

export function runEngine(name, args, { interactive = false } = {}) {
  const engine = resolveEngine(name)
  if (!engine) {
    throw new Error(`${engines[name].label} is unavailable. Build it from source or install ${engines[name].package}. See 'agentx doctor'.`)
  }
  return new Promise((resolve, reject) => {
    const child = spawn(engine.command, [...engine.args, ...(interactive ? [] : [engines[name].run]), ...args], {
      stdio: "inherit",
      shell: false,
    })
    const handlers = new Map()
    for (const signal of ["SIGINT", "SIGTERM", ...(windows ? [] : ["SIGHUP"])]) {
      const forward = () => child.kill(signal)
      handlers.set(signal, forward)
      process.on(signal, forward)
    }
    const cleanup = () => {
      for (const [signal, forward] of handlers) process.off(signal, forward)
    }
    child.once("error", (error) => {
      cleanup()
      reject(error)
    })
    child.once("exit", (code, signal) => {
      cleanup()
      resolve(signal ? 128 + (osConstants.signals[signal] ?? 1) : (code ?? 1))
    })
  })
}
