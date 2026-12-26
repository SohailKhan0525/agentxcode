import { chmodSync, copyFileSync, mkdirSync } from "node:fs"

// A native build uses Node's own architecture, including on Termux. When
// cross-compiling, use the Cargo target instead of the build machine's ABI.
const android = new Map([
  ["aarch64-linux-android", "arm64"],
  ["x86_64-linux-android", "x64"],
  ["armv7-linux-androideabi", "arm"],
  ["i686-linux-android", "ia32"],
])
const [option, triple, ...rest] = process.argv.slice(2)
if (option !== undefined && (option !== "--target" || !android.has(triple) || rest.length)) {
  throw new Error("Use node scripts/stage.mjs [--target ANDROID_TRIPLE]")
}
const platform = triple ? "android" : process.platform
const arch = triple ? android.get(triple) : process.arch
const extension = platform === "win32" ? ".exe" : ""
const name = `agentxcode-${platform}-${arch}${extension}`
const target = triple ? `target/${triple}` : "target"
const source = new URL(`../${target}/release/agentxcode${extension}`, import.meta.url)
const directory = new URL("../native/", import.meta.url)
const destination = new URL(name, directory)
mkdirSync(directory, { recursive: true })
copyFileSync(source, destination)
chmodSync(destination, 0o755)
console.log(`Staged native/${name}`)
