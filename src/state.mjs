import fs from "node:fs/promises"
import { randomUUID } from "node:crypto"
import os from "node:os"
import path from "node:path"

export const maxRecords = 500
export const maxBytes = 1024 * 1024
const maxValueBytes = 8192
const keyPattern = /^[a-zA-Z0-9_.:-]{1,128}$/

export function home() {
  const configured = process.env.AGENTX_HOME
  return configured ? path.resolve(configured) : path.join(os.homedir(), ".agentx-code")
}

export async function readState(name, fallback) {
  const filename = path.join(home(), name)
  try {
    const stat = await fs.lstat(filename)
    if (!stat.isFile() || stat.size > maxBytes) throw new Error(`Invalid AgentX state file: ${name}`)
    return JSON.parse(await fs.readFile(filename, "utf8"))
  } catch (error) {
    if (error.code === "ENOENT") return fallback
    throw error
  }
}

export async function writeState(name, value) {
  const dir = home()
  const filename = path.join(dir, name)
  const encoded = JSON.stringify(value, null, 2) + "\n"
  if (Buffer.byteLength(encoded) > maxBytes) throw new Error("Local data limit (1 MiB) exceeded")
  await fs.mkdir(dir, { recursive: true, mode: 0o700 })
  try {
    if (!(await fs.lstat(filename)).isFile()) throw new Error("Refusing to overwrite a non-regular file")
  } catch (error) {
    if (error.code !== "ENOENT") throw error
  }
  const temporary = path.join(dir, "." + name + "." + randomUUID())
  try {
    await fs.writeFile(temporary, encoded, { mode: 0o600, flag: "wx" })
    await fs.rename(temporary, filename)
  } finally {
    await fs.rm(temporary, { force: true })
  }
}

export async function memoryCommand([action, key, ...rest]) {
  const valid = ["set", "get", "list", "search", "forget", "clear", "stats", "prune"]
  if (!valid.includes(action)) throw new Error("Usage: agentx memory set|get|list|search|forget|clear|stats|prune")
  if (action === "clear") {
    if (key !== "--yes" || rest.length) throw new Error("Usage: agentx memory clear --yes (irreversible)")
    await writeState("memory.json", {})
    console.log("All AgentX memory entries deleted")
    return 0
  }
  const stored = await readState("memory.json", {})
  if (!stored || typeof stored !== "object" || Array.isArray(stored)) throw new Error("Invalid memory database")
  const records = Object.assign(Object.create(null), stored)
  for (const [name, record] of Object.entries(records)) {
    if (!keyPattern.test(name) || typeof record?.value !== "string" || !Number.isFinite(Date.parse(record.updatedAt))) {
      throw new Error("Invalid memory record")
    }
  }
  if (["set", "get", "forget"].includes(action) && !keyPattern.test(key ?? "")) {
    throw new Error("Invalid memory key")
  }
  if (action === "set") {
    if (!rest.length) throw new Error("Usage: agentx memory set <key> <value>")
    const value = rest.join(" ")
    if (Buffer.byteLength(value) > maxValueBytes) throw new Error("Memory value exceeds 8 KiB")
    if (!Object.hasOwn(records, key) && Object.keys(records).length >= maxRecords) {
      throw new Error("500-record memory limit reached")
    }
    records[key] = { value, updatedAt: new Date().toISOString() }
    await writeState("memory.json", records)
    console.log("Saved locally")
  }
  if (action === "get") {
    if (!Object.hasOwn(records, key)) return 2
    console.log(records[key].value)
  }
  if (action === "forget") {
    if (!Object.hasOwn(records, key)) return 2
    delete records[key]
    await writeState("memory.json", records)
    console.log("Memory entry deleted")
  }
  if (action === "list") Object.keys(records).sort().forEach((name) => console.log(name))
  if (action === "search") {
    if (!key) throw new Error("Search term required")
    const term = [key, ...rest].join(" ").toLowerCase()
    for (const name of Object.keys(records).sort()) {
      if (name.toLowerCase().includes(term) || records[name].value.toLowerCase().includes(term)) console.log(name)
    }
  }
  if (action === "stats") {
    console.log(JSON.stringify({ entries: Object.keys(records).length, bytes: Buffer.byteLength(JSON.stringify(records, null, 2) + "\n"), maxRecords, maxBytes }, null, 2))
  }
  if (action === "prune") {
    const days = Number(key ?? "90")
    if (!Number.isInteger(days) || days < 1 || days > 3650) throw new Error("Prune age must be 1–3650 days")
    const cutoff = Date.now() - days * 86400000
    let count = 0
    for (const [name, record] of Object.entries(records)) {
      if (Date.parse(record.updatedAt) >= cutoff) continue
      delete records[name]
      count++
    }
    if (count) await writeState("memory.json", records)
    console.log("Pruned " + count + " entries")
  }
  return 0
}
