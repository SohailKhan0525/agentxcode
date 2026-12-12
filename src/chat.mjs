export function settings(env = process.env) {
  const base = new URL(env.AGENTX_BASE_URL || "https://api.openai.com/v1")
  const local = ["localhost", "127.0.0.1", "[::1]"].includes(base.hostname)
  if (base.username || base.password || base.search || base.hash ||
      !(base.protocol === "https:" || (local && base.protocol === "http:"))) {
    throw new Error("Use an HTTPS API base or loopback HTTP")
  }
  const key = env.AGENTX_API_KEY || (base.origin === "https://api.openai.com" && env.OPENAI_API_KEY)
  return { url: base.href.replace(/\/$/, "") + "/chat/completions", key, local,
    model: env.AGENTX_MODEL || "gpt-4.1-mini" }
}

export async function streamChat(messages, write, signal, config = settings()) {
  if (!config.local && !config.key) throw new Error("Set AGENTX_API_KEY or configure a local endpoint")
  const response = await fetch(config.url, {
    method: "POST", redirect: "error", signal: AbortSignal.any([signal, AbortSignal.timeout(300000)]),
    headers: { "Content-Type": "application/json", ...(config.key ? { Authorization: "Bearer " + config.key } : {}) },
    body: JSON.stringify({ model: config.model, messages, stream: true }),
  })
  if (!response.ok || !response.body) {
    await response.body?.cancel()
    throw new Error("Model request failed (HTTP " + response.status + ")")
  }
  let pending = "", answer = ""
  for await (const chunk of response.body.pipeThrough(new TextDecoderStream())) {
    const lines = (pending + chunk).split("\n")
    pending = lines.pop()
    if (pending.length > 131072) throw new Error("Stream line too long")
    for (const line of lines) {
      if (!line.startsWith("data:")) continue
      const data = line.slice(5).trim()
      if (data === "[DONE]" && answer) return answer
      let event
      try { event = JSON.parse(data) } catch { throw new Error("Invalid model stream") }
      if (event.error) throw new Error("Provider returned a stream error")
      const choice = event.choices?.[0]
      const part = choice?.delta?.content
      if (typeof part === "string") {
        if (answer.length + part.length > 48000) throw new Error("Response limit reached")
        answer += part
        write(part)
      }
      if (choice?.finish_reason === "stop" && answer) return answer
      if (choice?.finish_reason) throw new Error("Incomplete model answer")
    }
  }
  throw new Error("Model stream ended without a complete answer")
}
