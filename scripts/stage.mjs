import { chmodSync, copyFileSync, mkdirSync } from "node:fs"

const { platform, arch } = process
const extension = platform === "win32" ? ".exe" : ""
const name = `agentxcode-${platform}-${arch}${extension}`
const source = new URL(`../target/release/agentxcode${extension}`, import.meta.url)
const directory = new URL("../native/", import.meta.url)
const destination = new URL(name, directory)
mkdirSync(directory, { recursive: true })
copyFileSync(source, destination)
chmodSync(destination, 0o755)
console.log(`Staged native/${name}`)
