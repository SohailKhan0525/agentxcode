import { join } from "node:path"

const { platform, arch } = process
export const target = `${platform}-${arch}`
const desktop = ["linux", "darwin", "win32"].includes(platform) && ["x64", "arm64"].includes(arch)
const android = platform === "android" && ["arm64", "arm", "x64", "ia32"].includes(arch)
export const name = `agentxcode-${target}${platform === "win32" ? ".exe" : ""}`
export const binary = desktop || android ? join(import.meta.dirname, "..", "native", name) : null
