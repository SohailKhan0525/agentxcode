const { readFileSync } = require("node:fs")
const { join } = require("node:path")

const targets = ["linux-x64", "linux-arm64", "darwin-arm64", "darwin-x64", "win32-x64", "android-arm64", "android-x64"]

function assets(target = process.platform + "-" + process.arch) {
  if (!targets.includes(target)) {
    throw new Error("No AgentXCode binary for " + target + ". Supported systems include " + targets.join(", ") + ".")
  }
  return ["agentxcode", "agentxcode-server"].map((name) => ({
    filename: name + "-" + target + ".br",
    executable: name + (target.startsWith("win32-") ? ".exe" : ""),
  }))
}

function checksums() {
  const sums = JSON.parse(readFileSync(join(__dirname, "..", "checksums.json"), "utf8"))
  // CI can pack one target for testing. Every represented target needs both binaries.
  let count = 0
  for (const target of targets) {
    const files = assets(target)
    if (!files.some(({ filename }) => Object.hasOwn(sums, filename))) continue
    for (const { filename } of files) {
      if (typeof sums[filename] !== "string" || !/^[a-f0-9]{64}$/.test(sums[filename])) {
        throw new Error("Missing or invalid SHA-256 for " + filename)
      }
      count++
    }
  }
  if (!count || count !== Object.keys(sums).length) throw new Error("Missing or unexpected release checksums")
  return sums
}

if (require.main === module) {
  try {
    checksums()
  } catch (error) {
    console.error("Run node script/manifest.mjs <release-assets-directory> before packing. " + error.message)
    process.exitCode = 1
  }
}

module.exports = { targets, assets, checksums }
