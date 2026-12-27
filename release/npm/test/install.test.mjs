import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { createHash } from "node:crypto"
import { cp, mkdir, mkdtemp, readFile, readdir, readlink, realpath, rm, stat, symlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { test } from "node:test"
import { brotliCompressSync } from "node:zlib"
import releases from "../bin/assets.js"

const target = process.platform + "-" + process.arch
const files = releases.assets()
const fixture = `#!/usr/bin/env node
const fs = require("node:fs")
const path = require("node:path")
const server = fs.readFileSync(path.join(__dirname, "agentxcode-server"), "utf8")
process.stdout.write(JSON.stringify({server, args: process.argv.slice(2), cwd: process.cwd()}))
process.exitCode = 17
`

// Inert header fixtures exercise the installer without running foreign binaries.
function elf(platform, { type = 3, loader = "/system/bin/linker64", machine } = {}) {
  const bytes = Buffer.alloc(256)
  bytes.set([0x7f, 69, 76, 70, 2, 1, 1])
  bytes.writeUInt16LE(type, 16)
  bytes.writeUInt16LE(machine ?? (platform === "android-arm64" ? 183 : 62), 18)
  bytes.writeUInt32LE(1, 20)
  bytes.writeBigUInt64LE(64n, 32)
  bytes.writeUInt16LE(64, 52)
  bytes.writeUInt16LE(56, 54)
  bytes.writeUInt16LE(2, 56)
  bytes.writeUInt32LE(loader ? 3 : 0, 64)
  bytes.writeBigUInt64LE(176n, 72)
  bytes.writeBigUInt64LE(BigInt(loader.length + 1), 96)
  bytes.writeUInt32LE(1, 120)
  bytes.writeUInt32LE(5, 124)
  bytes.writeBigUInt64LE(256n, 152)
  bytes.writeBigUInt64LE(256n, 160)
  bytes.writeBigUInt64LE(16384n, 168)
  bytes.write(loader, 176)
  return bytes
}

async function workspace(t, platform = target, installed = false) {
  const temp = await mkdtemp(join(tmpdir(), "AgentXCode npm test-"))
  t.after(() => rm(temp, { recursive: true, force: true }))
  const pkg = installed ? join(temp, "node_modules", "@agent-qofeno", "agentx-cli") : join(temp, "package")
  const assets = join(temp, "release")
  await mkdir(pkg, { recursive: true })
  await mkdir(assets)
  for (const name of ["package.json", "bin", "script", ".gitignore"]) {
    await cp(resolve(import.meta.dirname, "..", name), join(pkg, name), { recursive: true })
  }
  for (const name of ["LICENSE", "README.md"]) {
    await writeFile(join(pkg, name), "package fixture")
  }
  const content = platform.startsWith("android-")
    ? [elf(platform), elf(platform)]
    : [Buffer.from(fixture), Buffer.from("verified companion")]
  for (const [index, { filename }] of releases.assets(platform).entries()) {
    await writeFile(join(assets, filename), brotliCompressSync(content[index]))
  }
  const env = { ...process.env, AGENTXCODE_ASSET_DIR: assets, npm_config_cache: join(temp, "cache") }
  const run = (command, args, cwd = pkg) => {
    const result = spawnSync(command, args, { env, cwd, encoding: "utf8", timeout: 30_000 })
    assert.ifError(result.error)
    return result
  }
  const manifest = () => run(process.execPath, ["script/manifest.mjs", assets, platform])
  const [os, arch] = platform.split("-")
  await writeFile(join(temp, "platform.cjs"), `
    Object.defineProperty(process, "platform", { value: ${JSON.stringify(os)} })
    Object.defineProperty(process, "arch", { value: ${JSON.stringify(arch)} })
  `)
  const node = (script) => run(process.execPath, ["--require", join(temp, "platform.cjs"), script])
  const install = () => node("bin/install.js")
  const result = manifest()
  assert.equal(result.status, 0, result.stderr)
  return { temp, assets, pkg, manifest, install, run, node, content }
}

test("every supported target resolves to the exact client and sibling server", () => {
  assert.deepEqual([...releases.targets].sort(), [
    "android-arm64", "android-x64", "darwin-arm64", "darwin-x64", "linux-arm64", "linux-x64", "win32-x64",
  ])
  for (const platform of releases.targets) {
    const suffix = platform === "win32-x64" ? ".exe" : ""
    assert.deepEqual(releases.assets(platform), ["agentxcode", "agentxcode-server"].map((name) => ({
      executable: name + suffix,
      filename: name + "-" + platform + ".br",
    })))
  }
  for (const other of ["android-arm", "android-ia32", "linux-arm", "win32-arm64", "../invalid"]) {
    assert.throws(() => releases.assets(other), /No AgentXCode binary/)
  }
})

for (const platform of ["android-arm64", "android-x64"]) {
  test(platform + " installer checks both hashes and links directly with private permissions", {
    skip: process.platform === "win32" && "Requires POSIX symlinks and modes",
  }, async (t) => {
    const { pkg, assets, install } = await workspace(t, platform, true)
    const entry = join(pkg, "bin", "agentxcode.js")
    const native = join(pkg, "native")
    for (let i = 0; i < 2; i++) {
      const result = install()
      assert.equal(result.status, 0, result.stderr)
      assert.equal(await readlink(entry), "../native/agentxcode")
      for (const file of ["", "agentxcode", "agentxcode-server"]) {
        assert.equal((await stat(join(native, file))).mode & 0o777, 0o700)
      }
      assert.equal((await stat(join(native, "opencode.version"))).mode & 0o777, 0o600)
      assert.deepEqual(await readFile(entry), elf(platform))
      assert.deepEqual(await readFile(join(native, "agentxcode-server")), elf(platform))
    }
    await writeFile(join(assets, releases.assets(platform)[1].filename), "bad")
    assert.match(install().stderr, /SHA-256 mismatch/)
    assert.deepEqual(await readFile(entry), elf(platform))
  })

  for (const { executable, filename } of releases.assets(platform)) {
    test(platform + " rejects pinned incompatible " + executable + " and preserves a working pair", async (t) => {
      const { assets, install, manifest, pkg } = await workspace(t, platform)
      assert.equal(install().status, 0)
      const malformed = elf(platform)
      malformed.writeBigUInt64LE(0xffffffffffffffffn, 32)
      for (const [content, error] of [
        [elf(platform, { type: 2 }), /unexpected e_type: 2/],
        [elf(platform, { machine: platform === "android-arm64" ? 62 : 183 }), /wrong CPU/],
        [elf(platform, { loader: "/lib/ld-linux-x86-64.so.2" }), /expected Android loader/],
        [elf(platform, { loader: "" }), /missing Android loader/],
        [malformed, /invalid ELF program headers/],
        [Buffer.from("short"), /expected a little-endian ELF64/],
      ]) {
        await writeFile(join(assets, filename), brotliCompressSync(content))
        assert.equal(manifest().status, 0)
        const result = install()
        assert.equal(result.status, 1)
        assert.match(result.stderr, error)
        assert.ok(result.stderr.includes(executable + " ("))
        assert.match(result.stderr, /--allow-scripts=@agent-qofeno\/agentx-cli/)
        for (const { executable } of releases.assets(platform)) {
          assert.deepEqual(await readFile(join(pkg, "native", executable)), elf(platform))
        }
        assert.deepEqual((await readdir(pkg)).filter((name) => name.startsWith(".agentxcode-")), [])
      }
    })
  }
}

test("Android source launcher rejects stale binaries before executing and a rebuild replaces both", async (t) => {
  const platform = "android-arm64"
  const { pkg, install, node } = await workspace(t, platform)
  assert.equal(install().status, 0)
  for (const { executable } of releases.assets(platform)) {
    const path = join(pkg, "native", executable)
    await writeFile(path, elf(platform, { type: 2 }))
    const result = node("bin/agentxcode.js")
    assert.equal(result.status, 1)
    assert.match(result.stderr, /unexpected e_type: 2/)
    assert.equal(install().status, 0)
    assert.deepEqual(await readFile(path), elf(platform))
  }
})

test("Android keeps a source entry intact and refuses unexpected links in installed copies", {
  skip: process.platform === "win32" && "Requires POSIX symlinks",
}, async (t) => {
  const source = await workspace(t, "android-x64")
  const sourceEntry = join(source.pkg, "bin", "agentxcode.js")
  const before = await readFile(sourceEntry, "utf8")
  assert.equal(source.install().status, 0)
  assert.equal(await readFile(sourceEntry, "utf8"), before)
  const installed = await workspace(t, "android-x64", true)
  const entry = join(installed.pkg, "bin", "agentxcode.js")
  await rm(entry)
  await symlink(sourceEntry, entry)
  assert.match(installed.install().stderr, /unexpected AgentXCode launcher/)
  assert.equal(await readlink(entry), sourceEntry)
})

for (const platform of ["linux-arm64", "linux-x64", "darwin-arm64", "darwin-x64", "win32-x64"]) {
  test(platform + " preserves the correct native or Windows launcher on rebuild", {
    skip: process.platform === "win32" && "Requires POSIX symlinks",
  }, async t => {
    const pkg = await workspace(t, platform, true)
    const entry = join(pkg.pkg, "bin", "agentxcode.js")
    const before = await readFile(entry, "utf8")
    for (let install = 0; install < 2; install++) {
      const result = pkg.install()
      assert.equal(result.status, 0, result.stderr)
      if (platform.startsWith("win32")) {
        assert.equal(await readFile(entry, "utf8"), before)
      } else {
        assert.equal(await readlink(entry), "../native/agentxcode")
        assert.equal(await realpath(entry), await realpath(join(pkg.pkg, "native", "agentxcode")))
      }
    }
  })
}

test("manifest pins the compressed assets and a rebuild keeps the sibling version file", async (t) => {
  const { pkg, assets, install, content } = await workspace(t)
  const sums = JSON.parse(await readFile(join(pkg, "checksums.json")))
  for (const file of files) {
    const expected = createHash("sha256").update(await readFile(join(assets, file.filename))).digest("hex")
    assert.equal(sums[file.filename], expected)
  }
  for (let i = 0; i < 2; i++) {
    const result = install()
    assert.equal(result.status, 0, result.stderr)
    const native = join(pkg, "native")
    assert.deepEqual(await readFile(join(native, files[0].executable)), content[0])
    assert.deepEqual(await readFile(join(native, files[1].executable)), content[1])
    assert.equal(await readFile(join(native, "opencode.version"), "utf8"), JSON.parse(await readFile(join(pkg, "package.json"))).version + "\n")
    assert.deepEqual((await readdir(pkg)).filter((name) => name.startsWith(".agentxcode-")), [])
  }
})

test("a corrupted server cannot replace either previously installed binary", async (t) => {
  const { assets, pkg, install, content } = await workspace(t)
  assert.equal(install().status, 0)
  await writeFile(join(assets, files[1].filename), "not a valid brotli stream")
  const result = install()
  assert.equal(result.status, 1)
  assert.match(result.stderr, /SHA-256 mismatch for agentxcode-server-/)
  assert.deepEqual(await readFile(join(pkg, "native", files[0].executable)), content[0])
  assert.deepEqual(await readFile(join(pkg, "native", files[1].executable)), content[1])
  assert.deepEqual((await readdir(pkg)).filter((name) => name.startsWith(".agentxcode-")), [])
})

test("missing hashes, missing local files and invalid compressed bytes fail closed", async (t) => {
  const { assets, pkg, manifest, install } = await workspace(t)
  await writeFile(join(pkg, "checksums.json"), "{}")
  assert.match(install().stderr, /Missing or unexpected release checksums/)
  await writeFile(join(assets, files[0].filename), "bad stream")
  assert.equal(manifest().status, 0)
  assert.equal(install().status, 1)
  await rm(join(assets, files[0].filename))
  assert.match(install().stderr, /ENOENT/)
  assert.equal((await readdir(pkg)).includes("native"), false)
})

test("prepack refuses an absent manifest, incomplete target, malformed digest or unexpected file", async (t) => {
  const { pkg, run } = await workspace(t)
  const check = () => run(process.execPath, ["bin/assets.js"])
  const path = join(pkg, "checksums.json")
  const sums = JSON.parse(await readFile(path))
  await rm(path)
  assert.equal(check().status, 1)
  if (process.platform !== "win32") {
    const fail = run("npm", ["pack", "--offline", "--dry-run", "--ignore-scripts=false"])
    assert.notEqual(fail.status, 0)
    assert.match(fail.stdout + fail.stderr, /manifest.mjs/)
  }
  const hash = "c".repeat(64)
  for (const bad of [
    { [files[0].filename]: hash },
    { ...sums, [files[1].filename]: "invalid" },
    { ...sums, "unexpected.br": hash },
  ]) {
    await writeFile(path, JSON.stringify(bad))
    assert.equal(check().status, 1)
  }
  const complete = {}
  for (const name of releases.targets) {
    for (const { filename } of releases.assets(name)) complete[filename] = hash
  }
  await writeFile(path, JSON.stringify(complete))
  assert.equal(check().status, 0)
})

test("missing install scripts give an actionable error", async (t) => {
  const { run } = await workspace(t)
  const result = run(process.execPath, ["bin/agentxcode.js"])
  assert.equal(result.status, 1)
  assert.match(result.stderr, /npm rebuild/)
  assert.match(result.stderr, /--allow-scripts=@agent-qofeno\/agentx-cli/)
})

test("offline npm tarball installs and forwards the working directory, arguments and exit code", {
  skip: process.platform === "win32" && "The fake client uses a POSIX shebang",
}, async (t) => {
  const { pkg, temp, run } = await workspace(t)
  const pack = run("npm", ["pack", "--offline", "--json"])
  assert.equal(pack.status, 0, pack.stderr)
  const [tar] = JSON.parse(pack.stdout)
  assert.deepEqual(tar.files.map((file) => file.path).sort(), [
    "LICENSE", "README.md", "bin/agentxcode.js", "bin/assets.js", "bin/install.js", "checksums.json", "package.json",
  ])
  const prefix = join(temp, "installed")
  const install = run("npm", ["install", "--global", "--offline", "--no-audit", "--no-fund", "--ignore-scripts=false", "--prefix", prefix, join(pkg, tar.filename)])
  assert.equal(install.status, 0, install.stderr)
  if (process.platform === "android") {
    assert.deepEqual(await readFile(join(prefix, "bin", "agentxcode")), elf(target))
    return
  }
  const args = ["--help", "space in argument", "$HOME", "; exit 2"]
  const result = run(join(prefix, "bin", "agentxcode"), args, temp)
  assert.equal(result.status, 17, result.stderr)
  assert.deepEqual(JSON.parse(result.stdout), { args, server: "verified companion", cwd: await realpath(temp) })
})
