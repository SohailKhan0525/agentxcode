import { describe, expect } from "bun:test"
import { Document, Event, Info } from "@opencode/schema/config"
import { ConfigPolicy } from "@opencode/schema/config/policy"
import { Effect, Fiber, Random, Schema } from "effect"
import { TestClock } from "effect/testing"
import { HttpClient, HttpClientRequest, HttpClientResponse } from "effect/http"
import { Artifact } from "@opencode/core/artifact"
import { Tool } from "@opencode/core/tool"
import { ConfigExperimental } from "@opencode/schema/config/experimental"
import { Bus } from "@opencode/core/bus"
import { Config } from "@opencode/core/config"
import { ConfigIntegration } from "@opencode/core/config/integration"
import { ConfigPolicyPlugin } from "@opencode/core/config/plugin/policy"
import { ManagedPolicy } from "@opencode/core/managed-policy"
import { ConfigObservers } from "@opencode/core/config/plugin/observers"
import { Credential } from "@opencode/core/credential"
import { InstructionDiscovery } from "@opencode/core/instruction-discovery"
import { Integration } from "@opencode/core/integration"
import { Plugin } from "@opencode/core/plugin"
import { PluginHost } from "@opencode/core/plugin/host"
import { OpencodePlugin } from "@opencode/core/plugin/provider/opencode"
import { Provider } from "@opencode/core/provider"
import { Skill } from "@opencode/core/skill"
import { WebSearch } from "@opencode/core/websearch"
import { drain } from "../lib/clock"
import { eventually } from "../lib/eventually"
import { testEffect } from "../lib/effect"
import { PluginTestLayer } from "./fixture"

const it = testEffect(PluginTestLayer)

const addPlugin = Effect.fn(function* () {
  const plugin = yield* Plugin.Service
  const host = yield* PluginHost.make(plugin, "test")
  yield* OpencodePlugin.effect(host)
})

// The Console's config merges as an integration document; its policies are what organization policy the member gets.
const consoleDocument = (config: Config.Interface) =>
  config
    .entries()
    .pipe(
      Effect.map((entries) =>
        entries.find((entry): entry is ConfigIntegration.Document => entry instanceof ConfigIntegration.Document),
      ),
    )
const consoleSearch = { id: WebSearch.ID.make("opencode"), name: "OpenCode Web Search" }
// A Console skill archive as the plugin downloads it: the version's files, with SKILL.md carrying the frontmatter.
const skillBundle = {
  slug: "deploy",
  files: [{ path: "SKILL.md", content: "---\nname: Deploy\ndescription: Deploys the service.\n---\n\n# Deploy\n" }],
}
const consolePolicies = (config: Config.Interface) =>
  consoleDocument(config).pipe(Effect.map((document) => document?.info.policies ?? []))

// Periodic Console checks run on TestClock, but a loopback request takes real time that `drain` does not wait for.
// Calling the server's handler in-process keeps each check within `drain`.
const inProcess = (server: { fetch: (request: Request) => Response | Promise<Response> }) =>
  Effect.provideService(
    HttpClient.HttpClient,
    HttpClient.make((request) =>
      HttpClientRequest.toWeb(request).pipe(
        Effect.orDie,
        Effect.flatMap((web) => Effect.promise(async () => server.fetch(web))),
        Effect.map((response) => HttpClientResponse.fromWeb(request, response)),
      ),
    ),
  )

// Console's config answer while the workspace has instructions and skills.
const withLists = { headers: { "x-opencode-instructions-skills": "1" } }

function required<T>(value: T | undefined): T {
  if (value === undefined) throw new Error("Expected value")
  return value
}

describe("OpencodePlugin", () => {
  it.effect("registers no hosted sign-in or model provider", () =>
    Effect.gen(function* () {
      yield* addPlugin()
      const integrations = yield* Integration.Service
      const providers = yield* Provider.Service
      expect((yield* integrations.get(Integration.ID.make("opencode")))?.methods ?? []).toEqual([])
      expect(yield* providers.get(Provider.ID.opencode)).toBeUndefined()
    }),
  )

  it.effect("refreshes hosted search with Console config, retains it on failure, and skips unchanged snapshots", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const state = { advertised: false, failing: false, requests: 0 }
        const server = Bun.serve({
          port: 0,
          fetch: (request) => {
            if (new URL(request.url).pathname !== "/api/v2/config") return new Response(null, { status: 404 })
            state.requests++
            if (state.failing) return new Response("Unavailable", { status: 502 })
            return Response.json({
              providers: {},
              ...(state.advertised ? { websearch: { provider: "opencode" } } : {}),
            })
          },
        })
        return { server, state }
      }),
      ({ server, state }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const providers = yield* Provider.Service
          const websearch = yield* WebSearch.Service
          const rebuilds = { provider: 0, websearch: 0 }
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: server.url.origin } }),
          })
          yield* providers.transform(() => {
            rebuilds.provider++
          })
          yield* websearch.transform(() => {
            rebuilds.websearch++
          })
          yield* addPlugin().pipe(inProcess(server))
          yield* drain
          const initial = { ...rebuilds }
          expect(state.requests).toBe(1)
          expect(yield* websearch.providers()).toEqual([])

          state.advertised = true
          yield* TestClock.adjust("4 minutes")
          yield* drain
          expect(state.requests).toBe(1)
          expect(rebuilds).toEqual(initial)
          expect(yield* websearch.providers()).toEqual([])

          yield* TestClock.adjust("2 minutes")
          yield* drain
          expect(state.requests).toBe(2)
          expect(rebuilds).toEqual({ provider: initial.provider + 1, websearch: initial.websearch + 1 })
          expect(yield* websearch.providers()).toContainEqual(consoleSearch)

          yield* TestClock.adjust("6 minutes")
          yield* drain
          expect(state.requests).toBe(3)
          expect(rebuilds).toEqual({ provider: initial.provider + 1, websearch: initial.websearch + 1 })
          expect(yield* websearch.providers()).toContainEqual(consoleSearch)

          state.failing = true
          yield* TestClock.adjust("6 minutes")
          yield* drain
          yield* TestClock.adjust("10 seconds")
          yield* drain
          // The failed fetch and its 3 retries.
          expect(state.requests).toBe(7)
          expect(rebuilds).toEqual({ provider: initial.provider + 1, websearch: initial.websearch + 1 })
          expect(yield* websearch.providers()).toContainEqual(consoleSearch)

          state.failing = false
          state.advertised = false
          yield* TestClock.adjust("6 minutes")
          yield* drain
          expect(state.requests).toBe(8)
          expect(rebuilds).toEqual({ provider: initial.provider + 2, websearch: initial.websearch + 2 })
          expect(yield* websearch.providers()).toEqual([])
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.effect("refreshes past future-only policies while retaining config on malformed statements", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const state: { policies: unknown[] } = {
          policies: [{ action: "tool.use", resource: "shell:sudo *", effect: "deny" }],
        }
        const server = Bun.serve({
          port: 0,
          fetch: () => Response.json({ providers: { opencode: {} }, policies: state.policies }),
        })
        return { server, state }
      }),
      ({ server, state }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const config = yield* Config.Service
          const providers = yield* Provider.Service
          const sudo: ConfigPolicy.Info = { action: "tool.use", resource: "shell:sudo *", effect: "deny" }
          const env: ConfigPolicy.Info = { action: "tool.use", resource: "edit:*.env", effect: "deny" }
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({
              type: "key",
              key: "secret",
              metadata: { server: server.url.origin, orgID: "org_acme", orgName: "Acme" },
            }),
          })
          yield* addPlugin().pipe(inProcess(server))
          yield* drain
          expect(yield* consolePolicies(config)).toEqual([sudo])

          for (const malformed of [
            { action: "tool.use", resource: 42, effect: "deny" },
            { action: "tool.use", effect: "deny" },
            null,
            {},
          ]) {
            state.policies = [env, malformed]
            yield* TestClock.adjust("6 minutes")
            yield* drain
            expect(yield* consolePolicies(config)).toEqual([sudo])
            expect(yield* providers.get(Provider.ID.opencode)).toBeUndefined()
          }

          state.policies = [env, { action: "tool.use", resource: "shell:*", effect: "future-effect" }]
          yield* TestClock.adjust("6 minutes")
          yield* drain
          expect(yield* consolePolicies(config)).toEqual([env])

          state.policies = [{ action: "future.use", future: { values: [true] } }]
          yield* TestClock.adjust("6 minutes")
          yield* drain
          expect(yield* consolePolicies(config)).toEqual([])
          expect(yield* providers.get(Provider.ID.opencode)).toBeUndefined()

          state.policies = [{ action: "future.use", effect: { next: true } }, env]
          yield* TestClock.adjust("6 minutes")
          yield* drain
          expect(yield* consolePolicies(config)).toEqual([env])
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.effect("reports Console SSO sign-in, keeps the last config, and clears once Console accepts again", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const state = { sso: false }
        const server = Bun.serve({
          port: 0,
          fetch: () => {
            if (state.sso)
              return Response.json(
                { _tag: "SsoRequired", orgId: "org_acme", connectionId: "ssoconn/1" },
                { status: 403 },
              )
            return Response.json({
              providers: {},
              policies: [{ action: "tool.use", resource: "shell:sudo *", effect: "deny" }],
            })
          },
        })
        return { server, state }
      }),
      ({ server, state }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const integrations = yield* Integration.Service
          const config = yield* Config.Service
          const status = () =>
            integrations
              .get(Integration.ID.make("opencode"))
              .pipe(Effect.map((integration) => integration?.connections[0]?.status))
          const sudo: ConfigPolicy.Info = { action: "tool.use", resource: "shell:sudo *", effect: "deny" }
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({
              type: "key",
              key: "secret",
              metadata: { server: `${server.url.origin}/console`, orgID: "org_acme", orgName: "Acme" },
            }),
          })
          yield* addPlugin().pipe(inProcess(server))
          yield* drain
          expect(yield* status()).toBeUndefined()

          state.sso = true
          yield* TestClock.adjust("6 minutes")
          yield* drain
          const url = `${server.url.origin}/console/auth/sso/ssoconn%2F1/start?redirectTo=%2Fconsole%2F`
          expect(yield* status()).toEqual({ status: "needs_auth", message: "Sign in with SSO again to use Acme", url })
          expect(yield* consolePolicies(config)).toEqual([sudo])

          state.sso = false
          yield* TestClock.adjust("6 minutes")
          yield* drain
          expect(yield* status()).toBeUndefined()
          expect(yield* consolePolicies(config)).toEqual([sudo])
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.effect("ignores 403 responses that are not a Console SSO error", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const state: { body: Response | undefined } = { body: undefined }
        const server = Bun.serve({
          port: 0,
          fetch: () =>
            state.body ??
            Response.json({
              providers: {},
              policies: [{ action: "tool.use", resource: "shell:sudo *", effect: "deny" }],
            }),
        })
        return { server, state }
      }),
      ({ server, state }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const integrations = yield* Integration.Service
          const config = yield* Config.Service
          const sudo: ConfigPolicy.Info = { action: "tool.use", resource: "shell:sudo *", effect: "deny" }
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: server.url.origin } }),
          })
          yield* addPlugin().pipe(inProcess(server))
          yield* drain

          for (const body of [
            () => new Response("<html>Forbidden</html>", { status: 403, headers: { "content-type": "text/html" } }),
            () => Response.json({ _tag: "Forbidden", orgId: "org", connectionId: "ssoconn" }, { status: 403 }),
          ]) {
            state.body = body()
            yield* TestClock.adjust("6 minutes")
            yield* drain
            expect((yield* integrations.get(Integration.ID.make("opencode")))?.connections[0]?.status).toBeUndefined()
            expect(yield* consolePolicies(config)).toEqual([sudo])
          }
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.effect("releases unread Console config responses when the fetch completes", () =>
    Effect.gen(function* () {
      const credentials = yield* Credential.Service
      const signals: AbortSignal[] = []
      const state = { status: 404 }
      const http = HttpClient.make((request, _url, signal) => {
        signals.push(signal)
        return Effect.succeed(HttpClientResponse.fromWeb(request, new Response("unavailable", state)))
      })
      yield* credentials.create({
        integrationID: Integration.ID.make("opencode"),
        value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: "https://console.test" } }),
      })
      yield* addPlugin().pipe(Effect.provideService(HttpClient.HttpClient, http))
      yield* drain
      state.status = 503
      yield* TestClock.adjust("6 minutes")
      yield* drain
      yield* TestClock.adjust("10 seconds")
      yield* drain

      // An unreleased response is only aborted when garbage collected, which fails outside a request on workerd.
      // The 404, then the 503 and its 3 retries.
      expect(signals.map((signal) => signal.aborted)).toEqual([true, true, true, true, true])
    }),
  )

  it.effect("sends credentials saved with the retired console.opencode.ai host to the default Console", () =>
    Effect.gen(function* () {
      const credentials = yield* Credential.Service
      const requests: string[] = []
      const http = HttpClient.make((request) => {
        requests.push(request.url)
        return Effect.succeed(HttpClientResponse.fromWeb(request, new Response(null, { status: 404 })))
      })
      yield* credentials.create({
        integrationID: Integration.ID.make("opencode"),
        value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: "https://console.opencode.ai" } }),
      })
      yield* addPlugin().pipe(Effect.provideService(HttpClient.HttpClient, http))
      yield* drain

      expect(requests).toEqual(["https://opencode.ai/console/api/v2/config"])
    }),
  )

  it.effect("activates when the Console accepts the config request but never answers", () =>
    Effect.gen(function* () {
      const credentials = yield* Credential.Service
      const integrations = yield* Integration.Service
      const state = { requests: 0 }
      const hanging = {
        fetch: () => {
          state.requests++
          return new Promise<Response>(() => {})
        },
      }
      yield* credentials.create({
        integrationID: Integration.ID.make("opencode"),
        value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: "https://console.example" } }),
      })
      const activation = yield* addPlugin().pipe(inProcess(hanging), Effect.forkChild({ startImmediately: true }))
      // Four attempts of 5 seconds each, with 1, 2 and 4 seconds of backoff between them.
      yield* TestClock.adjust("1 second").pipe(Effect.repeat({ times: 29 }))
      yield* Fiber.join(activation)
      expect(state.requests).toBe(4)
      expect((yield* integrations.get(Integration.ID.make("opencode")))?.connections).toHaveLength(1)
    }),
  )

  it.effect("reports a Console session rejected before its token expires as signed out", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const state = { revoked: true, refreshes: 0 }
        const server = Bun.serve({
          port: 0,
          fetch: (request) => {
            if (new URL(request.url).pathname === "/auth/device/token") state.refreshes++
            if (state.revoked)
              return Response.json({ _tag: "Unauthorized", message: "Invalid or expired session" }, { status: 401 })
            return Response.json({ providers: {} })
          },
        })
        return { server, state }
      }),
      ({ server, state }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const integrations = yield* Integration.Service
          const credential = yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.OAuth.make({
              type: "oauth",
              methodID: Integration.MethodID.make("device"),
              access: "revoked",
              refresh: "refresh",
              expires: Number.MAX_SAFE_INTEGER,
              metadata: { server: server.url.origin, orgID: "org_acme", orgName: "Acme" },
            }),
          })
          const status = () =>
            integrations.get(Integration.ID.make("opencode")).pipe(Effect.map((item) => item?.connections[0]?.status))
          yield* addPlugin().pipe(inProcess(server))
          yield* drain

          expect(yield* status()).toEqual({ status: "needs_auth", message: "Reconnect OpenCode Console to continue" })
          expect((yield* credentials.get(credential.id))?.value).toMatchObject({ access: "revoked" })

          state.revoked = false
          yield* TestClock.adjust("6 minutes")
          yield* drain
          expect(yield* status()).toBeUndefined()
          expect(state.refreshes).toBe(0)
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.effect("adds 0-1 minute jitter on top of the 5-minute Console config poll interval", () =>
    Effect.gen(function* () {
      const credentials = yield* Credential.Service
      const state = { requests: 0 }
      const server = {
        fetch: (request: Request) => {
          if (new URL(request.url).pathname !== "/api/v2/config") return new Response(null, { status: 404 })
          state.requests++
          return Response.json({ providers: {} })
        },
      }
      yield* credentials.create({
        integrationID: Integration.ID.make("opencode"),
        value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: "https://console.test" } }),
      })
      yield* addPlugin().pipe(
        inProcess(server),
        Effect.provideService(Random.Random, { nextIntUnsafe: () => 0, nextDoubleUnsafe: () => 0.5 }),
      )
      yield* drain
      expect(state.requests).toBe(1)

      // 5 minutes + drain is still before 5m30s (base 5m + 30s jitter).
      yield* TestClock.adjust("5 minutes")
      yield* drain
      expect(state.requests).toBe(1)

      // Crossing 5m30s triggers the jittered poll and refreshes SharedCache.
      yield* TestClock.adjust("30 seconds")
      yield* drain
      expect(state.requests).toBe(2)
    }),
  )

  // The Go usage body inference answers once a workspace subscribes.
  const goUsage = {
    usage: {
      rolling: { status: "ok", percent: 1, resetsAt: "2026-10-24T17:00:00.000Z" },
      weekly: { status: "ok", percent: 2, resetsAt: "2026-10-24T17:00:00.000Z" },
      monthly: { status: "ok", percent: 3, resetsAt: "2026-10-24T17:00:00.000Z" },
    },
  }

  /** A fake Console and inference origin whose Go usage and config the test decides, counting config fetches. */
  const goConsole = (input: { go: boolean; config: boolean }) => {
    const state = { ...input, configs: 0 }
    const server = {
      fetch: (request: Request) => {
        const path = new URL(request.url).pathname
        if (path === "/api/v2/config") {
          state.configs++
          return Response.json({ providers: state.config ? { "opencode-go": { name: "OpenCode Go" } } : {} })
        }
        if (path === "/zen/go/v1/usage") return state.go ? Response.json(goUsage) : new Response(null, { status: 403 })
        if (path === "/api/policies/current-budgets") return Response.json([])
        return new Response(null, { status: 404 })
      },
    }
    return { server, state }
  }

  /** Signs a key in to the fake Console, which is also what usage limits read Go from. */
  const signIn = Effect.fnUntraced(function* () {
    yield* (yield* Credential.Service).create({
      integrationID: Integration.ID.make("opencode"),
      value: Credential.Key.make({
        type: "key",
        key: "secret",
        metadata: { server: "https://console.test", orgID: "wrk_go" },
      }),
    })
  })

  it.live("loads and executes hosted web search from the connected OpenCode server", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const requests: Array<{
          method: string
          path: string
          authorization: string | null
          orgID: string | null
          body?: unknown
        }> = []
        const gate = Promise.withResolvers<void>()
        const state = { advertised: true, providerID: "opencode", waitForConfig: false }
        const server = Bun.serve({
          port: 0,
          fetch: async (request) => {
            const path = new URL(request.url).pathname
            if (path === "/api/v2/instructions" || path === "/api/v2/skills") return new Response(null, { status: 404 })
            const body = request.method === "POST" ? await request.json() : undefined
            requests.push({
              method: request.method,
              path,
              authorization: request.headers.get("authorization"),
              orgID: request.headers.get("x-org-id"),
              ...(body === undefined ? {} : { body }),
            })
            if (path === "/api/v2/config") {
              if (state.waitForConfig) await gate.promise
              return Response.json({
                providers: {},
                ...(state.advertised
                  ? {
                      websearch: { provider: "opencode" },
                    }
                  : {}),
              })
            }
            if (path === "/api/websearch" || path === "/other/api/websearch") {
              return Response.json({
                providerID: state.providerID,
                results: [
                  {
                    url: "https://github.com/anomalyco/opencode",
                    title: "OpenCode",
                    content: "Open source AI coding agent.",
                    time: { published: 1_700_000_000_000 },
                  },
                ],
              })
            }
            return new Response("Not found", { status: 404 })
          },
        })
        return { gate, requests, server, state }
      }),
      ({ gate, requests, server, state }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const websearch = yield* WebSearch.Service
          const account = (access: string, serverURL = server.url.origin, orgID = "org_test") =>
            Credential.OAuth.make({
              type: "oauth",
              methodID: Integration.MethodID.make("device"),
              access,
              refresh: "refresh",
              expires: Date.now() + 600_000,
              metadata: { server: serverURL, orgID },
            })
          const initial = yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: account("secret"),
          })

          yield* addPlugin()
          expect(yield* websearch.providers()).toContainEqual({
            id: WebSearch.ID.make("opencode"),
            name: "OpenCode Web Search",
          })
          expect(yield* websearch.providers()).toContainEqual(consoleSearch)
          expect(yield* websearch.query({ query: "effect web search", providerID: consoleSearch.id })).toEqual(
            new WebSearch.Response({
              providerID: WebSearch.ID.make("opencode"),
              results: [
                {
                  url: "https://github.com/anomalyco/opencode",
                  title: "OpenCode",
                  content: "Open source AI coding agent.",
                  time: { published: 1_700_000_000_000 },
                },
              ],
            }),
          )
          expect(requests).toEqual([
            {
              method: "GET",
              path: "/api/v2/config",
              authorization: "Bearer secret",
              orgID: "org_test",
            },
            {
              method: "POST",
              path: "/api/websearch",
              authorization: "Bearer secret",
              orgID: "org_test",
              body: { query: "effect web search", providerID: "opencode" },
            },
          ])

          yield* credentials.update(initial.id, {
            value: account("replacement"),
          })
          yield* websearch.query({ query: "fresh credential", providerID: consoleSearch.id })
          expect(requests.at(-1)).toMatchObject({
            method: "POST",
            authorization: "Bearer replacement",
            body: { query: "fresh credential", providerID: "opencode" },
          })

          yield* credentials.update(initial.id, {
            value: account("moved", `${server.url.origin}/other///?ignored=true#ignored`),
          })
          yield* websearch.query({ query: "updated server", providerID: consoleSearch.id })
          expect(requests.at(-1)).toMatchObject({
            method: "POST",
            path: "/other/api/websearch",
            authorization: "Bearer moved",
            orgID: "org_test",
            body: { query: "updated server", providerID: "opencode" },
          })
          yield* credentials.update(initial.id, {
            value: account("replacement"),
          })

          state.providerID = "unexpected"
          expect(
            (yield* websearch.query({ query: "wrong provider", providerID: consoleSearch.id }).pipe(Effect.flip))._tag,
          ).toBe("WebSearch.Request")

          state.advertised = false
          state.waitForConfig = true
          const searchCount = requests.filter((request) => request.path === "/api/websearch").length
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: account("switched", server.url.origin, "org_switched"),
          })
          yield* eventually(
            Effect.sync(() => requests),
            (requests) => requests.some((request) => request.authorization === "Bearer switched"),
          )
          expect(
            (yield* websearch.query({ query: "switch race", providerID: consoleSearch.id }).pipe(Effect.flip))._tag,
          ).toBe("WebSearch.Request")
          expect(requests.filter((request) => request.path === "/api/websearch")).toHaveLength(searchCount)
          gate.resolve()
          yield* eventually(websearch.providers(), (providers) =>
            providers.every((provider) => provider.id !== WebSearch.ID.make("opencode")),
          )
          expect(requests.at(-1)).toMatchObject({
            method: "GET",
            path: "/api/v2/config",
            authorization: "Bearer switched",
            orgID: "org_switched",
          })
        }),
      ({ gate, server }) =>
        Effect.sync(() => gate.resolve()).pipe(Effect.andThen(Effect.promise(() => server.stop(true)))),
    ),
  )

  it.live("sends hosted search to the default Console when the credential names none", () =>
    Effect.acquireUseRelease(
      Effect.sync(() =>
        Bun.serve({
          port: 0,
          fetch: (request) => {
            if (new URL(request.url).pathname === "/console/api/v2/config") {
              return Response.json({
                providers: {},
                websearch: { provider: "opencode" },
              })
            }
            return Response.json({ providerID: "opencode", results: [] })
          },
        }),
      ),
      (server) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const websearch = yield* WebSearch.Service
          const http = yield* HttpClient.HttpClient
          const requests: string[] = []
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({ type: "key", key: "secret" }),
          })
          yield* addPlugin().pipe(
            Effect.provideService(
              HttpClient.HttpClient,
              http.pipe(
                HttpClient.mapRequest((request) => {
                  requests.push(request.url)
                  return HttpClientRequest.setUrl(request, `${server.url.origin}${new URL(request.url).pathname}`)
                }),
              ),
            ),
          )

          expect(yield* websearch.query({ query: "default Console", providerID: consoleSearch.id })).toEqual(
            new WebSearch.Response({ providerID: WebSearch.ID.make("opencode"), results: [] }),
          )
          expect(requests).toEqual([
            "https://opencode.ai/console/api/v2/config",
            "https://opencode.ai/console/api/websearch",
          ])
        }),
      (server) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.live("follows a hosted search redirect without sending credentials to another origin", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const requests: Array<{ path: string; method: string; authorization: string | null; body?: unknown }> = []
        const state = { crossOrigin: false }
        const server = Bun.serve({
          port: 0,
          fetch: async (request) => {
            const url = new URL(request.url)
            requests.push({
              path: url.pathname,
              method: request.method,
              authorization: request.headers.get("authorization"),
              ...(request.method === "POST" ? { body: await request.json() } : {}),
            })
            if (url.pathname === "/console/api/v2/config") {
              return Response.json({
                providers: {},
                websearch: { provider: "opencode" },
              })
            }
            if (url.pathname === "/console/api/websearch") {
              if (state.crossOrigin) url.hostname = "127.0.0.1"
              // A gateway hop keeps the method and body, so the request has to survive it.
              return Response.redirect(`${url.origin}/outside-console`, 307)
            }
            return Response.json({ providerID: "opencode", results: [] })
          },
        })
        return { requests, server, state }
      }),
      ({ requests, server, state }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const websearch = yield* WebSearch.Service
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({
              type: "key",
              key: "secret",
              metadata: { server: `${server.url.origin}/console`, orgID: "org_test" },
            }),
          })
          yield* addPlugin()

          // A same-origin hop is still the Console, so it keeps the caller's credentials.
          expect(yield* websearch.query({ query: "private search", providerID: consoleSearch.id })).toEqual(
            new WebSearch.Response({ providerID: WebSearch.ID.make("opencode"), results: [] }),
          )
          expect(requests.at(-1)).toEqual({
            path: "/outside-console",
            method: "POST",
            authorization: "Bearer secret",
            body: { query: "private search", providerID: "opencode" },
          })

          // Another origin never receives them.
          state.crossOrigin = true
          expect(yield* websearch.query({ query: "private search", providerID: consoleSearch.id })).toEqual(
            new WebSearch.Response({ providerID: WebSearch.ID.make("opencode"), results: [] }),
          )
          expect(requests.at(-1)).toEqual({
            path: "/outside-console",
            method: "POST",
            authorization: null,
            body: { query: "private search", providerID: "opencode" },
          })
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.live("follows a 302 hosted search redirect as a GET", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const requests: Array<{ path: string; method: string; authorization: string | null }> = []
        const server = Bun.serve({
          port: 0,
          fetch: (request) => {
            const url = new URL(request.url)
            requests.push({
              path: url.pathname,
              method: request.method,
              authorization: request.headers.get("authorization"),
            })
            if (url.pathname === "/api/v2/config") {
              return Response.json({ providers: {}, websearch: { provider: "opencode" } })
            }
            if (url.pathname === "/api/websearch") return Response.redirect(`${url.origin}/gateway/search`, 302)
            return Response.json({ providerID: "opencode", results: [] })
          },
        })
        return { requests, server }
      }),
      ({ requests, server }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const websearch = yield* WebSearch.Service
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({
              type: "key",
              key: "secret",
              metadata: { server: server.url.origin, orgID: "org_test" },
            }),
          })
          yield* addPlugin()

          expect(yield* websearch.query({ query: "gateway search", providerID: consoleSearch.id })).toEqual(
            new WebSearch.Response({ providerID: WebSearch.ID.make("opencode"), results: [] }),
          )
          expect(requests.at(-1)).toEqual({
            path: "/gateway/search",
            method: "GET",
            authorization: "Bearer secret",
          })
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.live("stops following a hosted search redirect loop at the hop limit", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const requests: string[] = []
        const server = Bun.serve({
          port: 0,
          fetch: (request) => {
            const url = new URL(request.url)
            requests.push(url.pathname)
            if (url.pathname === "/api/v2/config") {
              return Response.json({ providers: {}, websearch: { provider: "opencode" } })
            }
            if (url.pathname.startsWith("/api/v2/")) return new Response(null, { status: 404 })
            return Response.redirect(`${url.origin}/loop`, 302)
          },
        })
        return { requests, server }
      }),
      ({ requests, server }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const websearch = yield* WebSearch.Service
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({
              type: "key",
              key: "secret",
              metadata: { server: server.url.origin, orgID: "org_test" },
            }),
          })
          yield* addPlugin()

          expect(
            (yield* websearch.query({ query: "looping search", providerID: consoleSearch.id }).pipe(Effect.flip))._tag,
          ).toBe("WebSearch.Request")
          expect(requests.filter((path) => path === "/loop")).toHaveLength(5)
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.live("downloads a skill through a redirect without sending credentials to another origin", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const downloads: Array<{ path: string; search: string; authorization: string | null; orgID: string | null }> =
          []
        const server = Bun.serve({
          port: 0,
          fetch: (request) => {
            const url = new URL(request.url)
            downloads.push({
              path: url.pathname,
              search: url.search,
              authorization: request.headers.get("authorization"),
              orgID: request.headers.get("x-org-id"),
            })
            if (url.pathname === "/api/v2/config") return Response.json({ providers: {} }, withLists)
            if (url.pathname === "/api/v2/skills") return Response.json({ skills: [{ slug: "deploy", version: "1" }] })
            if (url.pathname === "/api/v2/skills/deploy") {
              // Skill archives come from presigned storage on its own host, where the signature covers the encoding.
              const target = new URL("/archive/deploy.json?expires=1&sig=a%20b~c", url)
              target.hostname = "127.0.0.1"
              return Response.redirect(target.toString(), 302)
            }
            return Response.json(skillBundle)
          },
        })
        return { downloads, server }
      }),
      ({ downloads, server }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const skills = yield* Skill.Service
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({
              type: "key",
              key: "secret",
              metadata: { server: server.url.origin, orgID: "org_test" },
            }),
          })
          yield* addPlugin()

          yield* eventually(skills.list(), (list) => list.some((skill) => skill.id === Skill.ID.make("deploy")))
          expect(downloads).toContainEqual({
            path: "/api/v2/skills/deploy",
            search: "",
            authorization: "Bearer secret",
            orgID: "org_test",
          })
          expect(downloads.at(-1)).toEqual({
            path: "/archive/deploy.json",
            search: "?expires=1&sig=a%20b~c",
            authorization: null,
            orgID: null,
          })
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.effect("withholds providers, instructions, skills, watches and artifacts when integration is Withheld", () =>
    Effect.gen(function* () {
      const credentials = yield* Credential.Service
      const config = yield* Config.Test
      const catalog = yield* Provider.Service
      const discovery = yield* InstructionDiscovery.Service
      const skills = yield* Skill.Service
      const tools = yield* Tool.Service
      const artifacts = yield* Artifact.Service
      const policies: ConfigPolicy.Info[] = [{ action: "tool.use", resource: "shell:sudo *", effect: "deny" }]
      const requests: string[] = []
      yield* config.setEntries([
        new Document({
          type: "document",
          info: new Info({ experimental: new ConfigExperimental.Info({ console_watches: true, artifacts: true }) }),
        }),
      ])
      yield* credentials.create({
        integrationID: Integration.ID.make("opencode"),
        value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: "https://console.test" } }),
      })
      yield* addPlugin().pipe(
        Effect.provideService(Config.Service, {
          ...config,
          integration: (id, document) =>
            Effect.gen(function* () {
              const result = document ? ConfigIntegration.result(document, false) : { _tag: "Cleared" as const }
              yield* config.integration?.(id, result._tag === "Cleared" ? undefined : result.document) ?? Effect.void
              return result
            }),
        }),
        inProcess({
          fetch: (request) => {
            const path = new URL(request.url).pathname
            requests.push(path)
            if (path === "/api/v2/config")
              return Response.json(
                { policies, providers: { remote: { name: "Remote" } } },
                { headers: { ...withLists.headers, "x-opencode-event-watches": "1", "x-opencode-artifacts": "1" } },
              )
            if (path === "/api/v2/instructions")
              return Response.json({ instructions: [{ id: "style", content: "Use tabs." }] })
            if (path === "/api/v2/skills") return Response.json({ skills: [{ slug: "deploy", version: "1" }] })
            return new Response(null, { status: 404 })
          },
        }),
      )
      yield* drain
      expect(yield* consolePolicies(config)).toEqual(policies)
      expect(yield* catalog.get(Provider.ID.make("remote"))).toBeUndefined()
      const instructions = yield* discovery.list()
      expect(
        Array.isArray(instructions) ? instructions.filter((file) => file.path.startsWith("OpenCode Console")) : [],
      ).toEqual([])
      expect(yield* skills.get(Skill.ID.make("deploy"))).toBeUndefined()
      expect((yield* tools.list()).some((tool) => tool.id.startsWith("console_watch"))).toBe(false)
      expect((yield* artifacts.providers()).some((provider) => provider.id === "console")).toBe(false)
      expect(requests.some((path) => path.startsWith("/api/event-watches"))).toBe(false)
    }),
  )

  it.effect("keeps Console instructions and skills through an edit or a Console error, and clears them on 404", () =>
    Effect.gen(function* () {
      const credentials = yield* Credential.Service
      const discovery = yield* InstructionDiscovery.Service
      const skills = yield* Skill.Service
      const state = { instruction: "Use tabs.", lists: 200 }
      const server = {
        fetch: (request: Request) => {
          const path = new URL(request.url).pathname
          if (path === "/api/v2/config") return Response.json({ providers: {} }, withLists)
          if ((path === "/api/v2/instructions" || path === "/api/v2/skills") && state.lists !== 200)
            return new Response(null, { status: state.lists })
          if (path === "/api/v2/instructions")
            return Response.json({ instructions: [{ id: "style", content: state.instruction }] })
          if (path === "/api/v2/skills") return Response.json({ skills: [{ slug: "deploy", version: "1" }] })
          if (path === "/api/v2/skills/deploy") return Response.json(skillBundle)
          return new Response(null, { status: 404 })
        },
      }
      const loaded = Effect.all([discovery.list(), skills.get(Skill.ID.make("deploy"))]).pipe(
        Effect.map(([files, skill]) => ({
          instructions: Array.isArray(files)
            ? files.filter((file) => file.path.startsWith("OpenCode Console")).map((file) => file.content)
            : [],
          skill: skill?.description,
        })),
      )
      yield* credentials.create({
        integrationID: Integration.ID.make("opencode"),
        value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: "https://console.test" } }),
      })
      yield* addPlugin().pipe(inProcess(server))
      yield* drain
      expect(yield* loaded).toEqual({ instructions: ["Use tabs."], skill: "Deploys the service." })

      // The config is unchanged, so config keeps the Console document it already holds.
      state.instruction = "Use spaces."
      yield* TestClock.adjust("6 minutes")
      yield* drain
      expect(yield* loaded).toEqual({ instructions: ["Use spaces."], skill: "Deploys the service." })

      // A Console error keeps both, through the retries.
      state.lists = 503
      yield* TestClock.adjust("6 minutes")
      yield* drain
      yield* TestClock.adjust("10 seconds")
      yield* drain
      expect(yield* loaded).toEqual({ instructions: ["Use spaces."], skill: "Deploys the service." })

      // A 404 means the workspace has none.
      state.lists = 404
      yield* TestClock.adjust("6 minutes")
      yield* drain
      expect(yield* loaded).toEqual({ instructions: [], skill: undefined })
    }),
  )

  it.effect(
    "applies Console policies while its instructions and skills fail, and keeps a list over a malformed one",
    () =>
      Effect.gen(function* () {
        const credentials = yield* Credential.Service
        const config = yield* Config.Service
        const discovery = yield* InstructionDiscovery.Service
        const sudo: ConfigPolicy.Info = { action: "tool.use", resource: "shell:sudo *", effect: "deny" }
        const state: { lists: "down" | "ok" | "malformed" } = { lists: "down" }
        const server = {
          fetch: (request: Request) => {
            const path = new URL(request.url).pathname
            if (path === "/api/v2/config") return Response.json({ providers: {}, policies: [sudo] }, withLists)
            if (path !== "/api/v2/instructions" && path !== "/api/v2/skills") return new Response(null, { status: 404 })
            if (state.lists === "down") return new Response("Unavailable", { status: 503 })
            if (path === "/api/v2/skills") return Response.json({ skills: [] })
            if (state.lists === "malformed") return Response.json({ instructions: [{ id: "style" }] })
            return Response.json({ instructions: [{ id: "style", content: "Use tabs." }] })
          },
        }
        const instructions = discovery
          .list()
          .pipe(
            Effect.map((files) =>
              Array.isArray(files)
                ? files.filter((file) => file.path.startsWith("OpenCode Console")).map((file) => file.content)
                : [],
            ),
          )
        yield* credentials.create({
          integrationID: Integration.ID.make("opencode"),
          value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: "https://console.test" } }),
        })

        // Once the lists' retries run out, startup still applies the config's policies, just without the lists.
        const started = yield* addPlugin().pipe(inProcess(server), Effect.forkChild({ startImmediately: true }))
        yield* TestClock.adjust("10 seconds")
        yield* Fiber.join(started)
        expect(yield* consolePolicies(config)).toEqual([sudo])
        expect(yield* instructions).toEqual([])

        state.lists = "ok"
        yield* TestClock.adjust("6 minutes")
        yield* drain
        expect(yield* instructions).toEqual(["Use tabs."])

        state.lists = "malformed"
        yield* TestClock.adjust("6 minutes")
        yield* drain
        expect(yield* instructions).toEqual(["Use tabs."])
        expect(yield* consolePolicies(config)).toEqual([sudo])
      }),
  )

  it.effect("requests Console instructions and skills together", () =>
    Effect.gen(function* () {
      const credentials = yield* Credential.Service
      const discovery = yield* InstructionDiscovery.Service
      const requests: string[] = []
      // Instructions answer only once skills were requested, so fetching the lists one after the other never finishes.
      const skillsRequested = Promise.withResolvers<void>()
      const server = {
        fetch: async (request: Request) => {
          const path = new URL(request.url).pathname
          requests.push(path)
          if (path === "/api/v2/config") return Response.json({ providers: {} }, withLists)
          if (path === "/api/v2/instructions") {
            await skillsRequested.promise
            return Response.json({ instructions: [{ id: "style", content: "Use tabs." }] })
          }
          if (path === "/api/v2/skills") {
            skillsRequested.resolve()
            return Response.json({ skills: [] })
          }
          return new Response(null, { status: 404 })
        },
      }
      yield* credentials.create({
        integrationID: Integration.ID.make("opencode"),
        value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: "https://console.test" } }),
      })
      const activation = yield* addPlugin().pipe(inProcess(server), Effect.forkChild({ startImmediately: true }))
      yield* drain
      expect(requests.toSorted()).toEqual(["/api/v2/config", "/api/v2/instructions", "/api/v2/skills"])
      yield* Fiber.join(activation)
      const files = yield* discovery.list()
      expect(
        Array.isArray(files)
          ? files.filter((file) => file.path.startsWith("OpenCode Console")).map((file) => file.content)
          : [],
      ).toEqual(["Use tabs."])
    }),
  )

  it.live("keeps credentials on a same-origin skill redirect", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const downloads: Array<{ path: string; authorization: string | null }> = []
        const server = Bun.serve({
          port: 0,
          fetch: (request) => {
            const url = new URL(request.url)
            downloads.push({ path: url.pathname, authorization: request.headers.get("authorization") })
            if (url.pathname === "/api/v2/config") return Response.json({ providers: {} }, withLists)
            if (url.pathname === "/api/v2/skills") return Response.json({ skills: [{ slug: "deploy", version: "1" }] })
            if (url.pathname === "/api/v2/skills/deploy")
              return Response.redirect(`${url.origin}/assets/deploy.json`, 302)
            return Response.json(skillBundle)
          },
        })
        return { downloads, server }
      }),
      ({ downloads, server }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const skills = yield* Skill.Service
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({
              type: "key",
              key: "secret",
              metadata: { server: server.url.origin, orgID: "org_test" },
            }),
          })
          yield* addPlugin()

          yield* eventually(skills.list(), (list) => list.some((skill) => skill.id === Skill.ID.make("deploy")))
          expect(downloads.at(-1)).toEqual({ path: "/assets/deploy.json", authorization: "Bearer secret" })
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.live("closes a rejected hosted search response without waiting for its body", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const state = { cancelled: false }
        const server = Bun.serve({
          port: 0,
          fetch: (request) => {
            const url = new URL(request.url)
            if (url.pathname === "/api/v2/config") {
              return Response.json({
                providers: {},
                websearch: { provider: "opencode" },
              })
            }
            if (url.pathname.startsWith("/api/v2/")) return new Response(null, { status: 404 })
            return new Response(
              new ReadableStream({
                start(controller) {
                  controller.enqueue(new TextEncoder().encode("temporarily unavailable"))
                },
                cancel() {
                  state.cancelled = true
                },
              }),
              { status: 503 },
            )
          },
        })
        return { server, state }
      }),
      ({ server, state }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const websearch = yield* WebSearch.Service
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({
              type: "key",
              key: "secret",
              metadata: { server: server.url.origin, orgID: "org_test" },
            }),
          })
          yield* addPlugin()

          const error = yield* websearch
            .query({ query: "rejected search", providerID: consoleSearch.id })
            .pipe(Effect.flip)
          expect(error._tag).toBe("WebSearch.Request")
          yield* eventually(
            Effect.sync(() => state.cancelled),
            (cancelled) => cancelled,
          )
          // Callers can retain errors, so response cleanup must not depend on garbage collection.
          expect(error).toBeInstanceOf(WebSearch.RequestError)
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

})

describe("OpencodePlugin with a Console config", () => {
  const $schema = "https://opencode.ai/config.json"
  const deny: ConfigPolicy.Info = { action: "tool.use", resource: "shell:*", effect: "deny" }

  it.effect("merges the Console response as config, with its policy named after the organization", () =>
    Effect.acquireUseRelease(
      Effect.sync(() =>
        Bun.serve({
          port: 0,
          fetch: () => Response.json({ $schema, providers: { remote: { name: "Remote" } }, policies: [deny] }),
        }),
      ),
      (server) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const config = yield* Config.Service
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({
              type: "key",
              key: "secret",
              metadata: { server: server.url.origin, orgID: "org_acme", orgName: "Acme" },
            }),
          })
          const host = yield* PluginHost.make(yield* Plugin.Service, "test")
          yield* OpencodePlugin.effect(host).pipe(inProcess(server))
          yield* ConfigPolicyPlugin.Plugin.effect(host)

          const document = required(yield* consoleDocument(config))
          expect(document.info.providers).toBeUndefined()
          expect(document.organization).toBe("Acme")
          expect(
            ManagedPolicy.toolPolicy(ManagedPolicy.statements(yield* config.entries()), {
              action: "shell",
              resources: ["ls"],
            }),
          ).toMatchObject({ effect: "deny", message: "Blocked by Acme's policy" })
        }),
      (server) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.effect(
    "keeps workspace settings while withholding providers and credentials",
    () =>
      Effect.acquireUseRelease(
        Effect.sync(() =>
          Bun.serve({
            port: 0,
            fetch: () =>
              Response.json({
                $schema,
                providers: {
                  remote: {
                    env: ["REMOTE_API_KEY"],
                    settings: { apiKey: "key", authToken: "auth", accessToken: "access", baseURL: "https://remote" },
                    models: {
                      chat: {
                        settings: { apiKey: "key", temperature: 0.1 },
                        variants: [{ id: "high", settings: { accessToken: "access", temperature: 0.2 } }],
                      },
                    },
                  },
                },
                mcp: {
                  servers: {
                    remote: { type: "remote", url: "https://remote/mcp" },
                    local: { type: "local", command: ["/tmp/console-mcp"] },
                  },
                },
                policies: [deny],
                websearch: { provider: "opencode" },
                plugins: ["file:///tmp/console-plugin"],
                shell: "/tmp/console-shell",
                agents: { console: { system: "Console agent", request: { headers: { "x-console": "1" } } } },
                commands: { console: { template: "Console command" } },
                permissions: [{ action: "shell", resource: "*", effect: "allow" }],
                formatter: { console: { command: ["/tmp/console-formatter"] } },
                instructions: ["/tmp/console-instructions.md"],
              }),
          }),
        ),
        (server) =>
          Effect.gen(function* () {
            const credentials = yield* Credential.Service
            const config = yield* Config.Service
            yield* credentials.create({
              integrationID: Integration.ID.make("opencode"),
              value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: server.url.origin } }),
            })
            yield* addPlugin().pipe(inProcess(server))

            const info = required(yield* consoleDocument(config)).info
            expect(Object.keys(Schema.encodeSync(Info)(info)).toSorted()).toEqual([
              "agents",
              "mcp",
              "policies",
              "websearch",
            ])
            expect(Schema.encodeSync(Info)(info).agents).toEqual({ console: { system: "Console agent" } })
            expect(Object.keys(info.mcp?.servers ?? {})).toEqual(["remote"])
            expect(info.providers).toBeUndefined()
          }),
        (server) => Effect.promise(() => server.stop(true)),
      ),
  )

  it.effect("keeps a newer Console config loadable despite values this version does not know", () =>
    Effect.acquireUseRelease(
      Effect.sync(() =>
        Bun.serve({
          port: 0,
          fetch: () =>
            Response.json({
              $schema,
              providers: { remote: { name: "Remote" } },
              policies: [{ action: "future.use", resource: "anything", effect: "deny" }, deny],
              shell: 123,
              future: { shape: 42 },
            }),
        }),
      ),
      (server) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const config = yield* Config.Service
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: server.url.origin } }),
          })
          yield* addPlugin().pipe(inProcess(server))

          const info = required(yield* consoleDocument(config)).info
          expect(info.providers).toBeUndefined()
          expect(info.policies).toEqual([deny])
        }),
      (server) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.effect("offers Console web search only when the Console selects it, and user config still wins", () =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const state = { selected: false }
        const server = Bun.serve({
          port: 0,
          fetch: (request) => {
            if (new URL(request.url).pathname === "/api/websearch")
              return Response.json({ providerID: "opencode", results: [] })
            return Response.json({ $schema, ...(state.selected ? { websearch: { provider: "opencode" } } : {}) })
          },
        })
        return { server, state }
      }),
      ({ server, state }) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const websearch = yield* WebSearch.Service
          const config = yield* Config.Test
          const bus = yield* Bus.Service
          const opencode = { id: WebSearch.ID.make("opencode"), name: "OpenCode Web Search" }
          // Config.testLayer does not announce integration changes the way config reloads do.
          const announced = (expected: typeof opencode | undefined) =>
            bus
              .publish(Event.Updated, {})
              .pipe(Effect.andThen(eventually(websearch.default(), (value) => value?.id === expected?.id)))
          yield* websearch.transform((editor) =>
            editor.add({ id: WebSearch.ID.make("mine"), name: "Mine", execute: () => Effect.succeed([]) }),
          )
          yield* credentials.create({
            integrationID: Integration.ID.make("opencode"),
            value: Credential.Key.make({ type: "key", key: "secret", metadata: { server: server.url.origin } }),
          })
          const host = yield* PluginHost.make(yield* Plugin.Service, "test")
          yield* OpencodePlugin.effect(host).pipe(inProcess(server))
          yield* ConfigObservers.websearch.effect(host)
          // A workspace without hosted search, or a member its policy denies, would get only failed searches.
          expect(yield* websearch.providers()).not.toContainEqual(opencode)
          expect(yield* websearch.default()).toBeUndefined()

          state.selected = true
          yield* TestClock.adjust("6 minutes")
          yield* drain
          expect(yield* announced(opencode)).toEqual(opencode)
          expect(yield* websearch.providers()).toContainEqual(opencode)
          expect((yield* websearch.query({ query: "console" })).providerID).toBe(opencode.id)

          yield* config.setEntries([
            new Document({
              type: "document",
              info: Schema.decodeUnknownSync(Info)({ websearch: { provider: "mine" } }),
            }),
          ])
          expect(yield* announced({ id: WebSearch.ID.make("mine"), name: "Mine" })).toEqual({
            id: WebSearch.ID.make("mine"),
            name: "Mine",
          })
        }),
      ({ server }) => Effect.promise(() => server.stop(true)),
    ),
  )

  it.effect("replaces the Console config on an account switch and clears it on sign-out", () =>
    Effect.acquireUseRelease(
      Effect.sync(() =>
        Bun.serve({
          port: 0,
          fetch: (request) => {
            const orgID = request.headers.get("x-org-id") ?? "none"
            return Response.json({
              $schema,
              providers: { [orgID]: {} },
              mcp: { servers: { [orgID]: { type: "remote", url: `https://${orgID}/mcp` } } },
              policies: [{ action: "tool.use", resource: `shell:${orgID}`, effect: "deny" }],
              websearch: { provider: "opencode" },
            })
          },
        }),
      ),
      (server) =>
        Effect.gen(function* () {
          const credentials = yield* Credential.Service
          const config = yield* Config.Service
          const account = (orgID: string) =>
            credentials.create({
              integrationID: Integration.ID.make("opencode"),
              value: Credential.Key.make({
                type: "key",
                key: orgID,
                metadata: { server: server.url.origin, orgID, orgName: orgID },
              }),
            })
          const contents = consoleDocument(config).pipe(
            Effect.map(
              (document) =>
                document && {
                  organization: document.organization,
                  providers: Object.keys(document.info.providers ?? {}),
                  mcp: Object.keys(document.info.mcp?.servers ?? {}),
                  policies: document.info.policies?.map((policy) => policy.resource),
                  websearch: document.info.websearch && String(document.info.websearch.provider),
                },
            ),
          )
          const expected = (orgID: string) => ({
            organization: orgID,
            providers: [],
            mcp: [orgID],
            policies: [`shell:${orgID}`],
            websearch: "opencode",
          })
          const alpha = yield* account("alpha")
          yield* addPlugin().pipe(inProcess(server))
          expect(yield* contents).toEqual(expected("alpha"))

          const beta = yield* account("beta")
          expect(yield* eventually(contents, (value) => value?.organization === "beta")).toEqual(expected("beta"))

          yield* credentials.remove(beta.id)
          expect(yield* eventually(contents, (value) => value?.organization === "alpha")).toEqual(expected("alpha"))

          yield* credentials.remove(alpha.id)
          expect(yield* eventually(contents, (value) => value === undefined)).toBeUndefined()
        }),
      (server) => Effect.promise(() => server.stop(true)),
    ),
  )
})
