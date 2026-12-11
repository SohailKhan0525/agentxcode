import { spawnSync } from "node:child_process"
import { existsSync, mkdirSync, renameSync, writeFileSync } from "node:fs"
import path from "node:path"
import { engines, hasEngine, binName, projectRoot, receiptFile, sourceRoot } from "../src/engines.mjs"

function processOutput(command, argv, { cwd = projectRoot, env = process.env, capture = false } = {}) {
  const result = spawnSync(command, argv, {
    cwd,
    env,
    shell: false,
    stdio: capture ? ["ignore", "pipe", "pipe"] : "inherit",
    encoding: "utf8",
  })
  if (result.error?.code === "ENOENT") throw new Error(`${command} is required for this operation`)
  if (result.error) throw result.error
  if (result.status !== 0) {
    const context = capture && result.stderr?.trim() ? ": " + result.stderr.trim() : ""
    throw new Error(`${command} ${argv.join(" ")} failed (${result.signal ?? result.status})${context}`)
  }
  return result.stdout?.trim()
}

function verifyPin(name) {
  const pinned = engines[name]
  const location = "upstreams/" + name
  if (!/^[a-f0-9]{40}$/.test(pinned.revision)) throw new Error(`Invalid ${name} manifest revision`)
  const staged = processOutput("git", ["ls-files", "--stage", "--", location], { capture: true })
  if (staged !== `160000 ${pinned.revision} 0\t${location}`) {
    throw new Error(`${name} Git submodule does not match src/engines.json`)
  }
  const url = processOutput("git", ["config", "-f", ".gitmodules", "--get", `submodule.${name}.url`], { capture: true })
  const configuredPath = processOutput("git", ["config", "-f", ".gitmodules", "--get", `submodule.${name}.path`], { capture: true })
  if (url !== pinned.repository + ".git" || configuredPath !== location) throw new Error(`${name} submodule URL or path differs from its manifest`)
}

function verifySource(name) {
  verifyPin(name)
  const cwd = sourceRoot(name)
  if (!existsSync(path.join(cwd, ".git"))) {
    throw new Error(`${name} source missing. Run: git submodule update --init -- upstreams/${name}`)
  }
  const revision = processOutput("git", ["rev-parse", "HEAD"], { cwd, capture: true })
  if (revision !== engines[name].revision) throw new Error(`${name} is at ${revision}, not ${engines[name].revision}`)
  const changes = processOutput("git", ["status", "--porcelain", "--untracked-files=no"], { cwd, capture: true })
  if (changes) throw new Error(`${name} contains changes to tracked source files. Review them before building against the recorded pin.`)
  for (const notice of name === "codex" ? ["LICENSE", "NOTICE"] : ["LICENSE"]) {
    if (!existsSync(path.join(cwd, notice))) throw new Error(`${name} is missing its ${notice}`)
  }
}

function build(name, { install, debug }) {
  verifySource(name)
  const cwd = sourceRoot(name)
  const env = { ...process.env }
  const platform = process.platform === "win32" ? "windows" : process.platform
  const target = `${platform}-${process.arch}`
  let artifact
  if (name === "codex") {
    const cargoRoot = path.join(cwd, "codex-rs")
    const targetDir = path.join(cargoRoot, "target", "agentx")
    const profile = debug ? "debug" : "release"
    processOutput("cargo", ["build", "--locked", ...(debug ? [] : ["--release"]), "--target-dir", targetDir, "-p", "codex-cli", "--bin", "codex"], {
      cwd: cargoRoot, env,
    })
    artifact = path.join(targetDir, profile, binName(name))
  } else {
    // The upstream release switches should never turn a local build into a release.
    for (const key of ["KILO_RELEASE", "KILO_VERSION", "OPENCODE_RELEASE", "OPENCODE_VERSION", "OPENCODE_CHANNEL",
      "OPENCODE_RELEASE_NOTES", "OPENCODE_TARGET", "BUN_COMPILE_RELEASE", "GITHUB_TOKEN", "GH_TOKEN", "NPM_TOKEN", "NODE_AUTH_TOKEN"]) {
      delete env[key]
    }
    if (install) processOutput("bun", ["install", "--frozen-lockfile"], { cwd, env })
    const packageName = name === "opencode" ? "cli" : "opencode"
    const packageRoot = path.join(cwd, "packages", packageName)
    const options = name === "opencode" ? ["--skip-web-ui"] : []
    processOutput("bun", ["run", "script/build.ts", "--single", "--skip-install", ...options], { cwd: packageRoot, env })
    const outputFolder = name === "opencode" ? `cli-${target}` : path.join("@kilocode", `cli-${target}`)
    artifact = path.join(packageRoot, "dist", outputFolder, "bin", binName(name))
  }
  if (!existsSync(artifact)) throw new Error(`Expected ${name} artifact not found at ${artifact}`)
  processOutput(artifact, ["--version"], { cwd: projectRoot, env })
  verifySource(name)
  const receipt = receiptFile(name)
  mkdirSync(path.dirname(receipt), { recursive: true })
  const temporary = receipt + "." + process.pid + ".tmp"
  writeFileSync(temporary, JSON.stringify({ revision: engines[name].revision, artifact: path.relative(cwd, artifact) }, null, 2) + "\n")
  renameSync(temporary, receipt)
  console.log(`Ready: ${name} (${artifact})`)
}

try {
  const [action, target = "all", ...flags] = process.argv.slice(2)
  if (!["pins", "verify", "build"].includes(action) || (target !== "all" && !hasEngine(target))
    || flags.some((flag) => action !== "build" || !["--no-install", "--debug"].includes(flag))) {
    throw new Error("Usage: node scripts/source.mjs <pins|verify|build> [opencode|kilo|codex|all] [--no-install] [--debug]")
  }
  const selected = target === "all" ? Object.keys(engines) : [target]
  for (const name of selected) {
    if (action === "build") build(name, { install: !flags.includes("--no-install"), debug: flags.includes("--debug") })
    else {
      if (action === "verify") verifySource(name)
      else verifyPin(name)
      console.log(`${name} ${engines[name].revision}`)
    }
  }
} catch (error) {
  console.error("agentx source: " + error.message)
  process.exitCode = 1
}
