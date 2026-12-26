import { expect, test } from "bun:test"
import { hostedEndpoint, hostedProvider, hostedRoute } from "../src/model-source"

test("excludes only the hosted providers and their gateway alias", () => {
  const ids = ["opencode", "opencode-go", "opencode-zen", "openrouter", "kilo", "openai", "opencode-local"]
  expect(ids.filter(hostedProvider)).toEqual(["opencode", "opencode-go", "opencode-zen"])
  expect(hostedProvider("OpenCode-Zen")).toBe(true)
  expect(hostedRoute({ canonical: "opencode-go" })).toBe(true)
  expect(hostedRoute({ package: "@opencode/ai/providers/opencode/openai" })).toBe(true)
  expect(hostedRoute({ package: "@opencode/ai/providers/openai" })).toBe(false)
})

test("matches the inference host, not an unrelated server's name or URL path", () => {
  for (const url of [
    "https://opencode.ai/inference/go/openai/v1",
    "https://user@OPENCODE.AI.:443/zen/v1",
    "https://models.opencode.ai/experimental/v2.0/api.json",
    "https://dev.opencode.ai/inference/openai/v1",
  ]) {
    expect(hostedEndpoint(url)).toBe(true)
    expect(hostedRoute({ settings: { baseURL: url } })).toBe(true)
  }
  for (const url of [
    "http://127.0.0.1:11434/v1",
    "https://opencode.ai.example.org/v1",
    "https://otheropencode.ai/v1",
    "https://models.dev/opencode.ai",
    "https://api.openai.com/v1",
    undefined,
  ])
    expect(hostedEndpoint(url)).toBe(false)
})

test("the bundled catalog retains independent providers without any hosted model endpoint", async () => {
  const file = Bun.file(new URL("../src/models-dev/snapshot.txt", import.meta.url))
  const text = await file.text()
  const catalog = JSON.parse(text)
  expect(Object.keys(catalog).filter(hostedProvider)).toEqual([])
  expect(text.includes("opencode.ai/inference")).toBe(false)
  for (const provider of ["openai", "anthropic", "google", "lmstudio", "openrouter", "kilo"])
    expect(Object.keys(catalog[provider].models).length).toBeGreaterThan(0)
})
