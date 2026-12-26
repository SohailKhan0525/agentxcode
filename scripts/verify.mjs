// A local npm pack supports testing one build. Distribution requires all ten.
import { execFileSync } from "node:child_process"
import { lstatSync, readFileSync, readdirSync } from "node:fs"
import assert from "node:assert/strict"

const pkg = JSON.parse(readFileSync("package.json", "utf8"))
const targets = ["linux", "darwin", "win32"].flatMap(os =>
  ["x64", "arm64"].map(arch => `agentxcode-${os}-${arch}${os === "win32" ? ".exe" : ""}`))
targets.push(...["arm64", "x64", "arm", "ia32"].map(arch => `agentxcode-android-${arch}`))
const builds = readdirSync("native").sort()
assert.ok(builds.length, "Run npm run build first")
for (const name of builds) {
  assert.ok(targets.includes(name), `Unexpected build file: ${name}`)
  const stat = lstatSync(`native/${name}`)
  assert.ok(stat.isFile() && stat.size > 0, `Invalid executable: ${name}`)
  if (process.platform !== "win32") assert.ok(stat.mode & 0o111, `Missing executable bit: ${name}`)
}
if (process.argv.includes("--all")) assert.deepEqual(builds, targets.sort())
assert.deepEqual(pkg.bin, { agentxcode: "bin/agentxcode.exe" })
assert.equal(pkg.scripts.preinstall, "node bin/install.mjs")
// An install must never replace the portable launcher in the release source.
assert.equal(readFileSync(pkg.bin.agentxcode, "utf8").replaceAll("\r\n", "\n"),
  '#!/usr/bin/env node\nimport("./agentxcode.mjs")\n')
const version = execFileSync(process.execPath, [pkg.bin.agentxcode, "--version"], { encoding: "utf8" })
assert.equal(version.trim(), pkg.version)
assert.equal(pkg.name, "@agent-qofeno/agentx-cli")
