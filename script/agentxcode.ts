// Build the native terminal, then start it in the caller's working directory.
// Its sibling service comes from this checkout, never an OpenCode install.
import path from "node:path"

const root = path.resolve(import.meta.dir, "..")
const workspace = path.join(root, "packages/cli-rs")
const target = path.resolve(workspace, process.env.CARGO_TARGET_DIR || "target")
const build = Bun.spawn([process.execPath, "run", "cargo", "build", "--locked", "--bin", "agentxcode", "--bin", "agentxcode-server"], {
  cwd: workspace,
  stdin: "inherit",
  stdout: "inherit",
  stderr: "inherit",
})
const result = await build.exited
if (result) process.exit(result)

const binary = process.platform === "win32" ? "agentxcode.exe" : "agentxcode"
const client = Bun.spawn([path.join(target, "debug", binary), ...Bun.argv.slice(2)], {
  stdin: "inherit",
  stdout: "inherit",
  stderr: "inherit",
  env: {
    ...process.env,
    AGENTXCODE_SERVER_BIN: process.env.AGENTXCODE_SERVER_BIN || path.join(target, "debug", process.platform === "win32" ? "agentxcode-server.exe" : "agentxcode-server"),
    OPENCODE_CHANNEL: process.env.AGENTXCODE_SERVER_BIN ? process.env.OPENCODE_CHANNEL || "local" : "local",
    OPENCODE_DISABLE_AUTOUPDATE: "1",
  },
})
process.exit(await client.exited)
