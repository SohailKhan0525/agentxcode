const { createHash } = require("node:crypto")
const { createReadStream, createWriteStream } = require("node:fs")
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
      await chmod(destination, android ? 0o700 : 0o755)
      await rm(archive)
    }
    // Rust reads this compatibility filename without having to start a second server.
    await writeFile(join(staged, "opencode.version"), version + "\n", { flag: "wx", mode: android ? 0o600 : 0o644 })
    // Termux has no /usr/bin/env. Link npm's command straight to the Rust
    // client. Only change installed copies, never a source checkout or npm link.
    const direct = android && basename(dirname(dirname(root))) === "node_modules"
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

install().catch((error) => {
  console.error("AgentXCode installation failed. " + error.message)
  if (["EPERM", "EBUSY"].includes(error.code)) console.error("Stop the running AgentXCode service and retry.")
  process.exitCode = 1
})
