import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { copyFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

const entry = fileURLToPath(new URL("../bin/agentxcode.mjs", import.meta.url))
const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"))
const root = dirname(dirname(entry))
const windows = process.platform === "win32"
const native = `agentxcode-${process.platform}-${process.arch}${windows ? ".exe" : ""}`

function fixture(t) {
  const cwd = mkdtempSync(join(tmpdir(), "agentxcode cli "))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(AGENTXCODE_|PATH$)/i.test(k)))
  env.PATH = ""
  env.AGENTXCODE_HOME = join(cwd, ".state")
  env.AGENTXCODE_MODEL = "local-smoke"
  const invoke = (args, expected = 0, { launcher = entry, input } = {}) => {
    const result = spawnSync(process.execPath, [launcher, ...args], {
      cwd, env, input, encoding: "utf8", timeout: 15000,
    })
    assert.ifError(result.error)
    assert.equal(result.status, expected, result.stderr || result.stdout)
    return (expected ? result.stderr : result.stdout).trim()
  }
  return { cwd, env, invoke }
}

test("npm launcher resolves the native build outside the package directory", t => {
  const { invoke } = fixture(t)
  assert.equal(pkg.name, "@agent-qofeno/agentx-cli")
  assert.deepEqual(pkg.bin, { agentxcode: "bin/agentxcode.exe" })
  assert.equal(invoke(["--version"]), pkg.version)
  const info = JSON.parse(invoke(["doctor", "--json"]))
  assert.equal(info.version, pkg.version)
  assert.equal(info.model, "local-smoke")
  assert.equal(info.local, true)
  assert.match(info.provider, /^http:\/\/127\.0\.0\.1:/)
})

test("offline npm install launches Rust directly and --ignore-scripts retains the Node launcher", t => {
  const { cwd, env } = fixture(t)
  const npmCli = process.env.npm_execpath ||
    (windows && join(dirname(process.execPath), "node_modules", "npm", "bin", "npm-cli.js"))
  function npm(dir, ...args) {
    const result = spawnSync(npmCli ? process.execPath : "npm", [
      ...(npmCli ? [npmCli] : []), ...args, "--offline", "--cache", join(cwd, "cache"),
    ], { cwd: dir, encoding: "utf8", timeout: 60000 })
    assert.ifError(result.error)
    assert.equal(result.status, 0, result.stderr || result.stdout)
  }
  npm(root, "pack", "--ignore-scripts", "--pack-destination", cwd)
  const tarball = join(cwd, `agent-qofeno-agentx-cli-${pkg.version}.tgz`)
  for (const fallback of [false, true]) {
    const prefix = join(cwd, fallback ? "scripts disabled" : "native command")
    npm(cwd, "install", "--no-audit", "--no-fund", "--prefix", prefix, `--ignore-scripts=${fallback}`, tarball)
    const modules = join(prefix, "node_modules")
    const command = join(modules, ".bin", "agentxcode")
    const target = join(modules, pkg.name, pkg.bin.agentxcode)
    const expected = join(root, fallback ? pkg.bin.agentxcode : join("native", native))
    if (fallback) {
      assert.equal(readFileSync(target, "utf8").replaceAll("\r\n", "\n"),
        readFileSync(expected, "utf8").replaceAll("\r\n", "\n"))
    } else {
      assert.ok(readFileSync(target).equals(readFileSync(expected)), "bin must point to the Rust executable")
    }
    if (windows) {
      for (const ext of [".cmd", ".ps1"]) {
        const shim = readFileSync(command + ext, "utf8").replace(/^\s*#.*$/gm, "")
        assert.match(shim, /bin[\\/]agentxcode\.exe/)
        assert.equal(/\bnode\b/i.test(shim), fallback)
      }
    }
    // Leave Node out of PATH in the normal case. An accidental wrapper would fail.
    const args = windows ? ["/d", "/c", "node_modules\\.bin\\agentxcode.cmd --version"] : ["--version"]
    const result = spawnSync(windows ? process.env.ComSpec : command, args, {
      cwd: prefix, env: { ...env, PATH: fallback ? dirname(process.execPath) : "" },
      encoding: "utf8", timeout: 15000,
    })
    assert.ifError(result.error)
    assert.equal(result.status, 0, result.stderr)
    assert.equal(result.stdout.trim(), pkg.version)
  }
})

test("preinstall leaves source checkouts alone and never follows a linked native binary", t => {
  const { cwd, invoke } = fixture(t)
  const checkout = join(cwd, "node_modules", pkg.name)
  cpSync(join(root, "bin"), join(checkout, "bin"), { recursive: true })
  const launcher = join(checkout, "bin", "install.mjs")
  const source = join(checkout, "Cargo.toml")
  writeFileSync(source, "")
  invoke([], 0, { launcher })
  assert.deepEqual(readFileSync(join(checkout, pkg.bin.agentxcode)), readFileSync(join(root, pkg.bin.agentxcode)))
  // Creating symlinks on Windows requires a privilege or Developer Mode.
  if (windows) return
  rmSync(source)
  mkdirSync(join(checkout, "native"))
  symlinkSync(process.execPath, join(checkout, "native", native))
  assert.match(invoke([], 1, { launcher }), /regular files/)
})

test("doctor refuses a remote provider before making a request", t => {
  const { env, invoke } = fixture(t)
  env.AGENTXCODE_BASE_URL = "https://example.invalid/v1"
  assert.match(invoke(["doctor", "--json"], 1), /loopback/i)
})

test("local file commands use the caller's directory and neutralize control codes", t => {
  const { cwd, invoke } = fixture(t)
  writeFileSync(join(cwd, "demo"), "start\x1b[2J\x07\u202eend")
  assert.match(invoke(["run", "/files"]), /^demo$/m)
  const text = invoke(["run", "/read demo"])
  assert.equal(text, "startend")
  assert.equal(invoke(["run", "-"], 0, { input: "/read demo\n" }), text)
})

test("memory respects home isolation, limits and explicit clearing", t => {
  const { cwd, env, invoke } = fixture(t)
  const home = env.AGENTXCODE_HOME
  const value = "hello & world | echo $(example)"
  invoke(["memory", "set", "key", value])
  assert.equal(invoke(["memory", "get", "key"]), value)
  if (process.platform !== "win32") assert.equal(statSync(join(home, "memory.json")).mode & 0o777, 0o600)
  env.AGENTXCODE_HOME = join(cwd, ".other")
  assert.equal(JSON.parse(invoke(["memory", "stats"])).entries, 0)
  env.AGENTXCODE_HOME = home
  invoke(["memory", "set", "key", "x".repeat(8193)], 1)
  invoke(["memory", "clear"], 1)
  assert.equal(invoke(["memory", "get", "key"]), value)
  invoke(["memory", "clear", "--yes"])
  assert.equal(JSON.parse(invoke(["memory", "stats"])).entries, 0)
  invoke(["memory", "get", "key"], 2)
})

test("missing packaged binary produces a clear failure without a cwd fallback", t => {
  const { cwd, invoke } = fixture(t)
  const isolated = join(cwd, "empty package", "bin")
  mkdirSync(isolated, { recursive: true })
  const launcher = join(isolated, "agentxcode.mjs")
  copyFileSync(entry, launcher)
  copyFileSync(join(root, "bin", "native.mjs"), join(isolated, "native.mjs"))
  mkdirSync(join(cwd, "native"))
  writeFileSync(join(cwd, "native", native), "invalid executable")
  assert.match(invoke(["--version"], 1, { launcher }), /Missing native build/)
})

test("Android staging, preinstall without hardlinks and the Termux launcher agree for each ABI", t => {
  const cwd = join(fixture(t).cwd, "node_modules", pkg.name)
  cpSync(join(root, "bin"), join(cwd, "bin"), { recursive: true })
  const localEntry = join(cwd, "bin", "agentxcode.mjs")
  const script = join(cwd, "scripts", "stage.mjs")
  mkdirSync(join(cwd, "scripts"))
  copyFileSync(new URL("../scripts/stage.mjs", import.meta.url), script)
  // Isolate simulated process properties and intercept spawn. Never execute
  // foreign binaries or change the test runner's process or built-in modules.
  const simulate = `
    import cp from "node:child_process"
    import fs from "node:fs"
    import { EventEmitter } from "node:events"
    import { syncBuiltinESMExports } from "node:module"
    import { basename } from "node:path"
    import { pathToFileURL } from "node:url"
    const launcher = pathToFileURL(process.argv[1])
    Object.defineProperty(process, "platform", { value: "android" })
    Object.defineProperty(process, "arch", { value: process.argv[2] })
    fs.linkSync = () => { throw new Error("No hardlinks") }
    cp.spawn = binary => {
      console.log(basename(binary))
      const child = new EventEmitter()
      queueMicrotask(() => child.emit("close", 0, null))
      return child
    }
    syncBuiltinESMExports()
    await import(new URL("./install.mjs", launcher))
    await import(launcher.href)
  `
  for (const [arch, triple] of [
    ["arm64", "aarch64-linux-android"],
    ["x64", "x86_64-linux-android"],
    ["arm", "armv7-linux-androideabi"],
    ["ia32", "i686-linux-android"],
  ]) {
    const build = join(cwd, "target", triple, "release")
    mkdirSync(build, { recursive: true })
    writeFileSync(join(build, "agentxcode"), triple)
    const stage = spawnSync(process.execPath, [script, "--target", triple], { encoding: "utf8" })
    assert.equal(stage.status, 0, stage.stderr)
    const launch = spawnSync(process.execPath, ["--input-type=module", "-e", simulate, localEntry, arch], { encoding: "utf8" })
    assert.equal(launch.status, 0, launch.stderr)
    const name = launch.stdout.trim()
    assert.equal(name, `agentxcode-android-${arch}`)
    assert.equal(readFileSync(join(cwd, "native", name), "utf8"), triple)
    assert.equal(readFileSync(join(cwd, pkg.bin.agentxcode), "utf8"), triple)
  }
})

test("provider discovery stays offline, redacts keys and cannot activate remote chat", t => {
  const { env, invoke } = fixture(t)
  env.OPENAI_API_KEY = "sk-test-placeholder"
  env.AGENTXCODE_API_KEY = "local-private"
  env.AGENTXCODE_BASE_URL = "http://127.0.0.1:1/v1"
  const offline = invoke(["models"])
  assert.match(offline, /\/setup/)
  assert.match(offline, /\/providers/)
  assert.doesNotMatch(offline, /os error|tcp connect|client error/i)
  assert.match(invoke(["models", "local", "--live"], 1), /Cannot reach/)
  const providers = invoke(["providers"])
  assert.match(providers, /OPENAI_API_KEY · set/)
  assert.match(providers, /GEMINI_API_KEY/)
  assert.doesNotMatch(providers, /opencode|kilocode|kilo-auto/i)
  const catalog = invoke(["models", "openai", "mini"])
  assert.match(catalog, /gpt-5\.4-mini/)
  assert.match(catalog, /Offline catalog/)
  assert.match(invoke(["models", "openrouter", "deepseek"]), /deepseek\//)
  const info = invoke(["doctor", "--json"])
  assert.equal(JSON.parse(info).local, true)
  assert.doesNotMatch([offline, providers, catalog, info].join(" "), /sk-test-placeholder|local-private/)
})

test("invalid remote configuration fails closed and never borrows another provider's key", t => {
  const { env, invoke } = fixture(t)
  env.AGENTXCODE_PROVIDER = "openai"
  env.AGENTXCODE_API_KEY = "local-private"
  env.ANTHROPIC_API_KEY = "test-other-private"
  env.AGENTXCODE_REMOTE_KEY = "test-custom-private"
  delete env.OPENAI_API_KEY
  assert.equal(JSON.parse(invoke(["doctor", "--json"])).local, false)
  assert.match(invoke(["run", "hello"], 1), /OPENAI_API_KEY/)
  assert.match(invoke(["models", "openai", "--live"], 1), /OPENAI_API_KEY/)
  assert.match(invoke(["agent", "investigate"], 1), /\/connect local/)
  env.AGENTXCODE_PROVIDER = "custom"
  env.AGENTXCODE_REMOTE_URL = "https://api.kilo.ai/gateway"
  assert.match(invoke(["doctor"], 1), /AGENTXCODE_REMOTE_URL/)
  env.AGENTXCODE_REMOTE_URL = "https://private:sk-fake@example.com/v1"
  assert.doesNotMatch(invoke(["run", "hello"], 1), /private|sk-fake/)
  for (const value of ["unknown-provider", "opencode", "opencode-go", "kilo"]) {
    env.AGENTXCODE_PROVIDER = value
    assert.match(invoke(["run", "hello"], 1), /Invalid AGENTXCODE_PROVIDER/)
  }
})
