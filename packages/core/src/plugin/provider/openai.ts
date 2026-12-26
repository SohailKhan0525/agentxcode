import { define } from "@opencode/plugin/effect/plugin"
import type { SessionRequest } from "@opencode/plugin/effect/session"
import { Effect, Schema, Semaphore } from "effect"
import { Credential } from "../../credential.js"
import { Integration } from "../../integration.js"
import { Model } from "../../model.js"
import { Provider } from "../../provider.js"
import { SessionAffinity } from "../../session/affinity.js"
import type { PluginInternal } from "../internal.js"
import { configuredSettings } from "./configured.js"
import { storedCredential } from "./credential-settings.js"
import { OpenAISubscriptionModels } from "./openai-subscription-models.js"
import { ProviderRefresh } from "./refresh.js"

// Existing legacy connections can be migrated by ChatGPTPlugin. Only that plugin registers sign-in.
const codexBaseURL = "https://chatgpt.com/backend-api/codex"
const browserMethodID = Integration.MethodID.make("chatgpt-browser")
const headlessMethodID = Integration.MethodID.make("chatgpt-headless")
// Used when the catalog has no Codex list: Codex rejects gpt-5.5 and older models, including gpt-5.3-codex-spark,
// for ChatGPT accounts.
const codexDisallowed = new Set(["gpt-5.6"])
// The image models the Codex client generates and edits with on the Codex login.
const codexImageModels = new Set(["gpt-image-2"])

export const OpenAIPlugin = define({
  id: "opencode.provider.openai",
  effect: Effect.fn(function* (ctx) {
    const loading = Semaphore.makeUnsafe(1)
    let chatgpt: Credential.OAuth | undefined

    const load = Effect.fn("OpenAIPlugin.load")(function* () {
      const { credential } = yield* storedCredential(ctx, "openai")
      const previous = chatgpt
      chatgpt =
        credential?.type === "oauth" &&
        (credential.methodID === browserMethodID || credential.methodID === headlessMethodID)
          ? credential
          : undefined
      return (
        (previous === undefined) !== (chatgpt === undefined) ||
        previous?.metadata?.accountID !== chatgpt?.metadata?.accountID
      )
    })

    yield* load()
    // Temporary: the Codex list from models.dev, see openai-subscription-models.ts.
    const plan = yield* OpenAISubscriptionModels.track("openai-codex", ctx.provider.reload())
    // Config applies after provider plugins, so read it here: a custom baseURL may not decode zstd.
    const configured = yield* configuredSettings(Provider.ID.openai)
    yield* ctx.provider.transform((providers) => {
      const item = providers.get(Provider.ID.openai)
      if (!item) return
      const account = chatgpt?.metadata?.accountID
      providers.update(item.provider.id, (provider) => {
        provider.settings = Provider.mergeOverlay(provider.settings, {
          transport: provider.settings?.transport ?? "websocket",
          ...(chatgpt ? { baseURL: codexBaseURL } : {}),
          // The ChatGPT backend rejects uncompressed bodies over ~1 MiB and decodes zstd.
          ...(chatgpt && configured?.baseURL === undefined ? { encoding: provider.settings?.encoding ?? "zstd" } : {}),
        })
        if (!chatgpt) return
        provider.headers = Provider.mergeHeaders(provider.headers, {
          originator: "AGENTX CODE",
          "x-codex-beta-features": "remote_compaction_v2",
          ...(typeof account === "string" ? { "chatgpt-account-id": account } : {}),
        })
      })
    })
    yield* ctx.model.transform((models) => {
      if (!chatgpt) return
      for (const model of models.list(Provider.ID.openai)) {
        // ChatGPT-plan tokens only authorize codex-eligible models, and the
        // subscription covers usage, so hide the rest and zero the cost.
        models.update(model.providerID, model.id, (draft) => {
          const apiID = draft.modelID ?? draft.id
          if (plan.current) {
            if (!plan.current.has(draft.id)) {
              draft.enabled = false
              return
            }
            const modalities = plan.current.get(draft.id)
            if (modalities) draft.capabilities = Model.mergeCapabilities(modalities, draft.capabilities)
            draft.cost = []
            return
          }
          if (Schema.is(Schema.Struct({ mode: Schema.Literal("pro") }))(draft.body?.reasoning)) {
            draft.enabled = false
            return
          }
          if (draft.type === "image") {
            if (codexImageModels.has(apiID)) draft.cost = []
            else draft.enabled = false
            return
          }
          const match = apiID.match(/^gpt-(\d+)(?:\.(\d+))?/)
          const major = Number(match?.[1])
          const minor = Number(match?.[2] ?? 0)
          if (codexDisallowed.has(apiID) || !match || !(major > 5 || (major === 5 && minor > 5))) {
            draft.enabled = false
            return
          }
          draft.cost = []
        })
      }
    })
    yield* ctx.session.hook(
      "model.request",
      (evt) =>
        Effect.gen(function* () {
          if (!chatgpt) return
          if (evt.baseURL && URL.canParse(evt.baseURL) && new URL(evt.baseURL).origin === "https://api.openai.com")
            evt.baseURL = codexBaseURL
          const session = yield* ctx.session
            .get({ sessionID: evt.sessionID })
            .pipe(Effect.orElseSucceed(() => undefined))
          evt.headers.originator = "AGENTX CODE"
          // ChatGPT routes its prompt cache on this header, so children share the parent's.
          evt.headers["session-id"] = session ? SessionAffinity.get(session) : evt.sessionID
        }),
      { providerID: Provider.ID.openai },
    )
    // The ChatGPT backend rejects a requested output limit, and OpenAI counts one against rate limits.
    const omitOutputLimit = (evt: SessionRequest) =>
      Effect.sync(() => {
        delete evt.options.maxTokens
      })
    for (const name of ["context", "compaction"] as const)
      yield* ctx.session.hook(name, omitOutputLimit, { providerID: Provider.ID.openai })
    yield* ProviderRefresh.onSwitch(
      "openai",
      loading.withPermit(ProviderRefresh.reloadIfChanged(load(), ctx.provider.reload())),
    )
  }),
} satisfies PluginInternal.InternalPlugin)
