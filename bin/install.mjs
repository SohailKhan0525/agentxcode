// npm runs preinstall before generating Windows command shims. The checked-in
// Node shebang remains usable when the package manager disables install scripts.
import {
  chmodSync, constants, copyFileSync, existsSync, linkSync, lstatSync, mkdtempSync, renameSync, rmSync,
} from "node:fs"
import { basename, dirname, join } from "node:path"
import { binary } from "./native.mjs"

function install() {
  const bin = import.meta.dirname
  const root = dirname(bin)
  // Do not rewrite a source checkout, even for npm link or a local install.
  if (!binary || basename(dirname(dirname(root))) !== "node_modules" ||
      existsSync(join(root, "Cargo.toml")) || existsSync(join(root, ".git"))) return

  const entry = join(bin, "agentxcode.exe")
  if (!lstatSync(dirname(binary)).isDirectory() || !lstatSync(binary).isFile() ||
      !lstatSync(entry).isFile()) {
    throw new Error("agentxcode: expected regular files in bin/ and native/")
  }

  // Replace only this package's entry atomically. Never write through a
  // symlink, modify a shared launcher in place or download an executable.
  const dir = mkdtempSync(join(bin, ".install-"))
  const staged = join(dir, "agentxcode.exe")
  try {
    try {
      linkSync(binary, staged)
    } catch {
      // FAT, some Android filesystems and restricted Windows installations.
      copyFileSync(binary, staged, constants.COPYFILE_EXCL)
      chmodSync(staged, 0o755)
    }
    renameSync(staged, entry)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

install()
