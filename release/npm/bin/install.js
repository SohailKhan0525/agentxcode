const { createHash } = require("node:crypto")
const { closeSync, createReadStream, createWriteStream, fstatSync, openSync, readSync } = require("node:fs")
const { chmod, lstat, mkdir, mkdtemp, readdir, readlink, rename, rm, symlink, writeFile } = require("node:fs/promises")
const https = require("node:https")
const { basename, dirname, join } = require("node:path")
const { pipeline } = require("node:stream/promises")
const { createBrotliDecompress } = require("node:zlib")
const { assets, checksums } = require("./assets.js")
const { version } = require("../package.json")

const root = join(__dirname, "..")
const android = process.platform === "android"
const release = "https://github.com/SohailKhan0525/agentxcode/releases/download/v" + version + "/"
const origins = new Set(["https://github.com", "https://release-assets.githubusercontent.com", "https://objects.githubusercontent.com"])

async function download(filename) {
  let url = new URL(filename, release)
  const signal = AbortSignal.timeout(15 * 60 * 1000)
  for (let count = 0; count < 5; count++) {
    if (!origins.has(url.origin) || url.username || url.password) throw new Error("Untrusted release redirect")
    const response = await new Promise((resolve, reject) => {
      const request = https.get(url, { signal, headers: { "User-Agent": "AgentXCode/" + version } }, resolve)
      request.setTimeout(60_000, () => request.destroy(new Error("Download timed out")))
      request.on("error", reject)
    })
    if (response.statusCode === 200) return response
    response.destroy()
    if (![301, 302, 303, 307, 308].includes(response.statusCode) || !response.headers.location) {
      throw new Error("GitHub returned HTTP " + response.statusCode + " for " + filename)
    }
    url = new URL(response.headers.location, url)
  }
  throw new Error("Too many release redirects")
}

function limit(max, hash) {
  return async function* (source) {
    let total = 0
    for await (const data of source) {
      total += data.length
      if (total > max) throw new Error("Release asset exceeds the size limit")
      hash?.update(data)
      yield data
    }
    if (!total) throw new Error("Empty release asset")
  }
}

// Inspect only the ELF headers used by our NDK builds. Never run a downloaded
// program to test compatibility, even if the archive matches the release pin.
function checkAndroid(path) {
  const reject = (reason) => {
    throw new Error(
      "Incompatible Android " + process.arch + " " + basename(path) + " (" + reason + "). " +
      "Check AGENTXCODE_ASSET_DIR for stale assets or reinstall with " +
      "npm install -g --allow-scripts=@agent-qofeno/agentx-cli @agent-qofeno/agentx-cli@latest",
    )
  }
  const fd = openSync(path, "r")
  try {
    const file = fstatSync(fd)
    const header = Buffer.alloc(Math.min(file.size, 64 * 1024))
    let read = 0
    while (read < header.length) {
      const bytes = readSync(fd, header, read, header.length - read)
      if (!bytes) reject("truncated ELF header")
      read += bytes
    }
    if (header.length < 64 || !header.subarray(0, 7).equals(Buffer.from([0x7f, 69, 76, 70, 2, 1, 1]))) {
      reject("expected a little-endian ELF64 executable")
    }
    const type = header.readUInt16LE(16)
    if (type !== 3) reject("unexpected e_type: " + type + ", expected Android PIE")
    const machine = { arm64: 183, x64: 62 }[process.arch]
    if (header.readUInt16LE(18) !== machine) reject("wrong CPU architecture")

    const table = Number(header.readBigUInt64LE(32))
    const count = header.readUInt16LE(56)
    if (table < 64 || header.readUInt16LE(54) !== 56 || table + count * 56 > header.length) {
      reject("invalid ELF program headers")
    }
    const loader = Buffer.from("/system/bin/linker64\0")
    let interpreter = false
    let executable = false
    for (let i = 0; i < count; i++) {
      const pos = table + i * 56
      const kind = header.readUInt32LE(pos)
      const offset = Number(header.readBigUInt64LE(pos + 8))
      const size = Number(header.readBigUInt64LE(pos + 32))
      if (kind === 1) { // PT_LOAD
        if (offset + size > file.size) reject("truncated ELF segment")
        if (size && (header.readUInt32LE(pos + 4) & 1)) executable = true
      }
      if (kind === 3) { // PT_INTERP
        if (interpreter || size !== loader.length || !header.subarray(offset, offset + size).equals(loader)) {
          reject("expected Android loader /system/bin/linker64")
        }
        interpreter = true
      }
    }
    if (!interpreter) reject("missing Android loader")
    if (!executable) reject("missing executable ELF segment")
  } finally {
    closeSync(fd)
  }
}

async function install() {
  const files = assets()
  if (process.platform === "linux" && !process.report.getReport().header.glibcVersionRuntime) {
    throw new Error("The Linux package requires glibc. A native musl build is unavailable.")
  }
  // Check both pins before making any requests. Local staging follows exactly the same verification path.
  const sums = checksums()
  if (!sums[files[0].filename]) throw new Error("This package has no assets for " + process.platform + "-" + process.arch)
  const temp = await mkdtemp(join(root, ".agentxcode-"))
  const staged = join(temp, "new")
  const native = join(root, "native")
  const previous = join(temp, "previous")
  const offline = process.env.AGENTXCODE_ASSET_DIR
  let preserve = false
  try {
    await mkdir(staged, { mode: android ? 0o700 : 0o755 })
    for (const { filename, executable } of files) {
      const archive = join(temp, filename)
      const destination = join(staged, executable)
      const hash = createHash("sha256")
      const source = offline ? createReadStream(join(offline, filename)) : await download(filename)
      await pipeline(source, limit(512 * 1024 * 1024, hash), createWriteStream(archive, { flags: "wx" }))
      if (hash.digest("hex") !== sums[filename]) throw new Error("SHA-256 mismatch for " + filename)
      await pipeline(
        createReadStream(archive),
        createBrotliDecompress(),
        limit(1024 * 1024 * 1024),
        createWriteStream(destination, { flags: "wx", mode: 0o600 }),
      )
      if (android) checkAndroid(destination)
      await chmod(destination, android ? 0o700 : 0o755)
      await rm(archive)
    }
    // Rust reads this compatibility filename without having to start a second server.
    await writeFile(join(staged, "opencode.version"), version + "\n", { flag: "wx", mode: android ? 0o600 : 0o644 })
    // On POSIX start the Rust client directly, avoiding Node startup on every
    // command. Preserve the Windows npm shim and source checkouts (npm link).
    const direct = process.platform !== "win32" && basename(dirname(dirname(root))) === "node_modules"
    const entry = join(__dirname, "agentxcode.js")
    const link = join(temp, "link")
    if (direct) {
      const target = "../native/agentxcode"
      const oldEntry = await lstat(entry)
      if (!oldEntry.isFile() && !(oldEntry.isSymbolicLink() && await readlink(entry) === target)) {
        throw new Error("Refusing to replace an unexpected AgentXCode launcher")
      }
      await symlink(target, link)
    }
    const old = await lstat(native).catch((error) => {
      if (error.code !== "ENOENT") throw error
    })
    if (old) {
      const managed = new Set(["opencode.version", ...files.map((file) => file.executable)])
      if (!old.isDirectory() || (await readdir(native, { withFileTypes: true })).some((item) => !item.isFile() || !managed.has(item.name))) {
        throw new Error("Refusing to replace unexpected files in " + native)
      }
      await rename(native, previous)
    }
    let swapped = false
    try {
      await rename(staged, native)
      swapped = true
      if (direct) await rename(link, entry)
    } catch (error) {
      preserve = Boolean(old)
      if (swapped) await rename(native, staged)
      if (old) {
        await rename(previous, native)
        preserve = false
      }
      throw error
    }
  } finally {
    if (!preserve) await rm(temp, { recursive: true, force: true })
  }
}

if (require.main === module) {
  install().catch((error) => {
    console.error("AgentXCode installation failed. " + error.message)
    if (["EPERM", "EBUSY"].includes(error.code)) console.error("Stop the running AgentXCode service and retry.")
    process.exitCode = 1
  })
}

module.exports = { checkAndroid }
