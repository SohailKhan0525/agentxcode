import fs from "node:fs/promises"
import path from "node:path"
import { randomUUID } from "node:crypto"

export async function snapshot(name) {
  const root = await fs.realpath(process.cwd())
  const file = path.resolve(root, name)
  const relative = path.relative(root, file)
  if (!relative || path.isAbsolute(relative) || relative.split(path.sep).some(s =>
    s === ".." || s.startsWith(".") || /[:\x00-\x1f]/.test(s))) throw new Error("Choose a non-hidden workspace file")
  if (await fs.realpath(path.dirname(file)) !== path.dirname(file)) throw new Error("Linked directory refused")
  const stat = await fs.lstat(file)
  if (!stat.isFile() || stat.size > 16384 || stat.nlink !== 1) throw new Error("Choose a regular text file up to 16 KiB")
  const bytes = await fs.readFile(file)
  const text = bytes.toString()
  if (text.includes("\0") || !Buffer.from(text).equals(bytes)) throw new Error("Expected UTF-8 text")
  return { name: relative, text, file, mode: stat.mode }
}

export async function apply(change) {
  const { original, replacement } = change
  const current = await snapshot(original.name)
  if (current.file !== original.file || current.text !== original.text) throw new Error("File changed. Review a new edit.")
  const temp = current.file + "." + randomUUID()
  try {
    await fs.writeFile(temp, replacement, { flag: "wx", mode: current.mode & 0o777 })
    await fs.rename(temp, current.file)
  } finally {
    await fs.rm(temp, { force: true })
  }
}

export function proposal(original, answer) {
  const replacement = answer.match(/^```[^\n]*\n([\s\S]*?)\n```\s*$/)?.[1]
  if (!replacement || replacement.includes("```") || /[\x00-\x08\x0b-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/.test(replacement))
    throw new Error("Expected one fenced text block without control codes")
  const text = replacement + (original.text.endsWith("\n") ? "\n" : "")
  if (Buffer.byteLength(text) > 16384) throw new Error("Proposed file exceeds 16 KiB")
  return { original, replacement: original.text.includes("\r\n") ? text.replaceAll("\n", "\r\n") : text }
}
