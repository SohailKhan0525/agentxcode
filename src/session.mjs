import { local } from "./tools.mjs"
import { settings, streamChat } from "./chat.mjs"
import { snapshot, proposal, apply } from "./workspace.mjs"
import { memoryCommand } from "./state.mjs"

export class Session {
  tasks = []
  theme = "reef"
  motion = !process.env.AGENTX_REDUCED_MOTION
  config = settings()
  history = []
  mode = "code"
  pending = null
  async run(prompt, write, signal) {
    const [cmd, ...words] = prompt.split(/ +/)
    const arg = words.join(" ")
    if (cmd.startsWith("/")) {
      const result = await local(this, cmd, arg, signal)
      if (result !== undefined) return write(result)
    }
    if (cmd === "/revert") {
      if (!this.reverse || this.mode !== "code") throw new Error("No reversible edit")
      await apply(this.reverse)
      this.reverse = this.pending = null
      return write("Reverted")
    }
    if (cmd === "/memory") {
      if (!["list","get","set","forget","search","stats"].includes(words[0])) throw new Error("See /help for memory commands")
      return memoryCommand(words, s => write(s + "\n"))
    }
    if (cmd === "/read") return write((await snapshot(arg)).text)
    if (cmd === "/apply") {
      if (!this.pending || this.mode !== "code") throw new Error("No edit available in this mode")
      await apply(this.pending)
      const {original, replacement} = this.pending
      this.reverse = { original:{...original,text:replacement}, replacement:original.text }
      this.pending = null
      return write("Saved")
    }
    if (cmd === "/drop") { this.pending = null; return write("Discarded") }
    if (cmd === "/plan" || cmd === "/code") {
      this.mode = cmd.slice(1)
      this.pending = null
      return write("Mode changed to " + this.mode)
    }
    if (cmd === "/new" || cmd === "/model") {
      if (cmd === "/model") {
        if (!/^[\w./:@+-]{1,160}$/.test(arg)) throw new Error("Use /model ID")
        this.config.model = arg
      }
      this.redo = this.branch = this.reverse = null
      this.tasks = []
      this.history = []
      this.pending = null
      return write("Context reset")
    }
    const edit = cmd === "/edit"
    let content = prompt, original
    if (edit || cmd === "/ask") {
      if (edit && this.mode !== "code") throw new Error("Switch to /code first")
      const divider = arg.indexOf("|")
      if (divider < 1 || !arg.slice(divider + 1).trim()) throw new Error("Use " + cmd + " PATH | TASK")
      original = await snapshot(arg.slice(0, divider).trim())
      content = arg.slice(divider + 1) + "\nFile: " + original.name + "\n" + original.text
    } else if (cmd.startsWith("/")) throw new Error("Unknown command. Try /help")
    this.pending = null
    const system = edit ? "Return the entire edited file in one fenced code block with LF line endings. No commentary." :
      this.mode === "plan" ? "Provide a plan only. Do not claim to have made changes." : "You are AgentX, a coding assistant. You cannot execute commands or access files directly."
    const user = { role: "user", content }
    const answer = await streamChat([{role:"system", content:system}, ...this.history, user], write, signal, this.config)
    signal.throwIfAborted()
    if (edit) {
      this.pending = proposal(original, answer)
      write("\nReview replacement for " + original.name + " · /apply to save or /drop")
    } else {
      this.redo = null
      this.history.push(user, { role:"assistant", content:answer })
      while (this.history.length > 16 || this.history.reduce((n,m) => n + m.content.length, 0) > 32000) this.history.splice(0,2)
    }
  }
}
