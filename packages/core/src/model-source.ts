// Filter routes, not model names. Other providers can offer the same underlying model.
export function hostedProvider(id: string | undefined) {
  const provider = id?.toLowerCase()
  return provider === "opencode" || provider === "opencode-go" || provider === "opencode-zen"
}

export function hostedEndpoint(value: unknown) {
  if (typeof value !== "string" || !URL.canParse(value)) return false
  const host = new URL(value).hostname.toLowerCase().replace(/\.$/, "")
  return host === "opencode.ai" || host.endsWith(".opencode.ai")
}

export function hostedRoute(route: {
  readonly canonical?: string
  readonly package?: string
  readonly settings?: { readonly baseURL?: unknown } | Readonly<Record<string, unknown>>
}) {
  return (
    hostedProvider(route.canonical) ||
    /^@opencode\/ai\/providers\/opencode(?:\/|$)/.test(route.package ?? "") ||
    hostedEndpoint(route.settings?.baseURL)
  )
}
