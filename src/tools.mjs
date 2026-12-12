import fs from "node:fs/promises"
import path from "node:path"
import { snapshot } from "./workspace.mjs"
import { readState, writeState } from "./state.mjs"
import { createHash } from "node:crypto"

export const commands = {
  help:"Show commands", plan:"Plan without writing", code:"Enable reviewed edits",
  ask:"PATH | QUESTION · send file", edit:"PATH | TASK · propose replacement",
  diff:"Compare proposed edit", apply:"Save proposed edit", drop:"Discard proposal",
  revert:"Reverse last applied edit", read:"PATH · local preview", files:"[filter] · browse files",
  grep:"TEXT · local project search", outline:"PATH · JS or Python declarations",
  lines:"START-END PATH · excerpt", hash:"PATH · SHA-256 digest", stats:"PATH · file statistics",
  model:"ID · reset and switch", new:"Clear active context", context:"Inspect model context",
  timeline:"List previous turns", find:"TEXT · search conversation", undo:"Remove last turn",
  redo:"Restore turn", trim:"N · retain last N turns", save:"NAME · local checkpoint",
  resume:"NAME · restore checkpoint", sessions:"List checkpoints", delete:"NAME · remove checkpoint",
  fork:"N · branch after turn N in memory", back:"Restore pre-fork history",
  memory:"list|get|set|forget|search|stats", todo:"TEXT · add a task", tasks:"List session tasks",
  done:"N · complete a task", status:"Session and resource usage", theme:"reef | ember | iris",
  motion:"on | off", clear:"Clear screen only", last:"Show latest answer",
}
async function browse(filter, search, signal) {
  const queue = ["."], matches = []
  let budget = 500
  while (queue.length && budget > 0 && matches.length < 80) {
    const dir = await fs.opendir(queue.shift())
    for await (const item of dir) {
      signal.throwIfAborted()
      if (--budget <= 0 || matches.length >= 80) break
      if (item.name.startsWith(".") || ["node_modules","dist","target","build","coverage"].includes(item.name)) continue
      const file = path.join(dir.path,item.name)
      if (item.isDirectory()) queue.push(file)
      if (!item.isFile()) continue
      if (!search) {
        if (file.toLowerCase().includes(filter)) matches.push(file)
      } else {
        let data
        try { data = await snapshot(file) } catch { continue }
        for (const [i,line] of data.text.split("\n").entries()) {
          if (line.toLowerCase().includes(filter)) matches.push(file + ":" + (i+1) + "  " + line.slice(0,200))
          if (matches.length >= 80) break
        }
      }
    }
  }
  if (budget <= 0 || matches.length >= 80) matches.push("Scan limit reached")
  return matches.join("\n") || "No matches"
}

export async function local(s, cmd, arg, signal) {
  const h = s.history
  const n = Number(arg)
  const valid = max => { if (!Number.isInteger(n) || n < 1 || n > max) throw new Error("Choose a valid number") }
  switch (cmd) {
    case "/help": return Object.entries(commands).map(([k,v]) => "/" + k.padEnd(10) + v).join("\n")
    case "/files": case "/grep":
      if (cmd === "/grep" && !arg) throw new Error("Supply search text")
      return browse(arg.toLowerCase(),cmd === "/grep",signal)
    case "/lines": {
      const m = arg.match(/^(\d+)-(\d+) (.+)$/)
      if (!m || +m[1]<1 || +m[2]<+m[1]) throw new Error("Use /lines 1-10 PATH")
      return (await snapshot(m[3])).text.split("\n").slice(+m[1]-1,+m[2]).join("\n")
    }
    case "/stats": case "/hash": case "/outline": {
      const {text} = await snapshot(arg)
      if (cmd === "/hash") return createHash("sha256").update(text).digest("hex")
      const lines = text.split("\n")
      if (cmd === "/stats") return Buffer.byteLength(text) + " bytes · " + lines.length + " rows · " + (text.match(/\S+/g)?.length || 0) + " words"
      return lines.flatMap((line,i) => /^\s*(export |default |async )*(class|def|function|interface|type|const)\s/.test(line) ? [(i+1)+"  "+line] : []).join("\n") || "No declarations"
    }
    case "/context": return h.map(m => m.role+"  "+m.content.length+" chars  "+m.content.slice(0,60)).join("\n") || "Empty"
    case "/last": return h.at(-1)?.content || "No answer"
    case "/timeline": return h.flatMap((m,i) => i%2 ? [] : [(1+i/2)+"  "+m.content.slice(0,100)]).join("\n") || "No turns"
    case "/find": return h.filter(m => m.content.toLowerCase().includes(arg.toLowerCase())).map(m => m.content).join("\n") || "No matches"
    case "/undo":
      if (!h.length) throw new Error("No turns")
      s.redo = h.splice(-2)
      return "Removed one turn"
    case "/redo":
      if (!s.redo) throw new Error("Nothing to redo")
      h.push(...s.redo); s.redo = null
      return "Restored"
    case "/trim": case "/fork":
      valid(h.length/2)
      if (cmd === "/fork") s.branch = h.slice()
      s.history = cmd === "/fork" ? h.slice(0,n*2) : h.slice(-n*2)
      s.redo = null
      return "Kept " + n + " turns"
    case "/back":
      if (!s.branch) throw new Error("No fork")
      s.history = s.branch; s.branch = s.redo = null
      return "Original context restored"
    case "/sessions": case "/save": case "/resume": case "/delete": {
      const key = "sessions-" + createHash("sha256").update(process.cwd()).digest("hex") + ".json"
      const records = await readState(key,{})
      if (cmd === "/sessions") return Object.keys(records).join("\n") || "No checkpoints"
      if (!/^[a-zA-Z0-9-]{1,40}$/.test(arg)) throw new Error("Use a short alphanumeric name")
      if (cmd === "/save") records[arg] = h
      else if (!Object.hasOwn(records,arg)) throw new Error("Unknown checkpoint")
      else if (cmd === "/resume") {
        const data = records[arg]
        if (!Array.isArray(data) || data.length%2 || data.length>16 || data.some((m,i) => m?.role !== (i%2?"assistant":"user") || typeof m.content !== "string") || data.reduce((v,m)=>v+m.content.length,0)>32000) throw new Error("Invalid checkpoint")
        s.history = data.map(({role,content})=>({role,content}))
        s.branch = s.redo = s.pending = null
        return "Resumed " + arg + " · " + data.length/2 + " turns"
      } else delete records[arg]
      await writeState(key,records)
      return cmd === "/save" ? "Saved locally" : "Deleted"
    }
    case "/todo":
      if (!arg || arg.length>200 || s.tasks.length>=50) throw new Error("Use 1–200 characters, up to 50 tasks")
      s.tasks.push({text:arg,done:false})
      return "Added task " + s.tasks.length
    case "/tasks": return s.tasks.map((x,i)=>(i+1)+(x.done?" ✓ ":" ○ ")+x.text).join("\n") || "No tasks"
    case "/done": valid(s.tasks.length); s.tasks[n-1].done=true; return "Completed " + n
    case "/status": return h.length/2+" turns · "+Math.round(process.memoryUsage.rss()/1048576)+" MiB RSS · "+Math.round(process.uptime())+"s uptime"
    case "/theme":
      if (!["reef","iris","ember"].includes(arg)) throw new Error("Choose reef, iris or ember")
      s.theme = arg; return "Theme " + arg
    case "/motion":
      if (!["on","off"].includes(arg)) throw new Error("Choose on or off")
      s.motion = arg === "on"; return "Motion " + arg
    case "/diff": {
      if (!s.pending) throw new Error("No proposal")
      const a = s.pending.original.text.split("\n"), b = s.pending.replacement.split("\n")
      let start = 0
      while (start<a.length && a[start]===b[start]) start++
      while (a.length>start && b.length>start && a.at(-1)===b.at(-1)) { a.pop(); b.pop() }
      return ["@@ line "+(start+1), ...a.slice(start).map(l=>"- "+l), ...b.slice(start).map(l=>"+ "+l)].join("\n")
    }
  }
}
