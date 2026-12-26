export * as Voice from "./voice.js"

import { Secret, type AIError } from "@opencode/ai/effect"
import {
  Realtime,
  type RealtimeAuth,
  type RealtimeEngine,
  type RealtimeSession,
  type RealtimeTransport,
  type RealtimeTransportInput,
  type RealtimeTransportType,
} from "@opencode/ai/experimental"
import { makeLocationNode } from "@opencode/util/effect/app-node"
import { Context, Effect, Layer, Schema } from "effect"
import { HttpClient } from "effect/http"
import { Credential } from "./credential.js"
import { hostedProvider, hostedRoute } from "./model-source.js"
import { AIHttpClient, aiHttpClient } from "./effect/app-node-platform.js"
import { Integration } from "./integration.js"
import { Model } from "./model.js"
import { ModelsDev } from "./models-dev.js"

export interface ModelInfo {
  readonly model: string
  readonly name: string
  readonly engine: string
  readonly provider: string
  readonly transports: readonly RealtimeTransportType[]
  readonly available: boolean
}

export interface Models {
  readonly models: readonly ModelInfo[]
  readonly default?: string
}

export interface SessionInput {
  readonly model: string
  readonly session?: RealtimeSession
  readonly transport: RealtimeTransportInput
}

export class InvalidRequestError extends Schema.TaggedError<InvalidRequestError>()("Voice.InvalidRequestError", {
  message: Schema.String,
}) {}

export class UnavailableError extends Schema.TaggedError<UnavailableError>()("Voice.UnavailableError", {
  message: Schema.String,
  service: Schema.optional(Schema.String),
}) {}

export type Error = InvalidRequestError | UnavailableError

export interface Interface {
  readonly models: () => Effect.Effect<Models>
  readonly session: (input: SessionInput) => Effect.Effect<RealtimeTransport, Error>
}

export class Service extends Context.Service<Service, Interface>()("@opencode/Voice") {}

export const layer = Layer.effect(
  Service,
  Effect.gen(function* () {
    const http = yield* AIHttpClient
    const integrations = yield* Integration.Service
    const modelService = yield* Model.Service
    const modelsDev = yield* ModelsDev.Service

    // Integration lists the active credential first, then newer stored credentials, then non-empty env vars.
    const findConnection = (provider: string) =>
      integrations
        .get(Integration.ID.make(provider))
        .pipe(
          Effect.map((info) => info?.connections.find((item) => item.type === "env" || item.method === "key")),
        )

    // Every engine uses credentials for its own provider, including realtime sessions.
    const offered = Effect.fnUntraced(function* () {
      const catalog = yield* modelsDev.get()
      const realtime = (yield* modelService.available(["realtime"])).filter(
        (model) => !hostedProvider(model.providerID) && !hostedRoute(model),
      )
      const offeredModels = new Set<Model.Info>()
      const builtIns = yield* Effect.forEach(Realtime.engines, (engine) =>
        Effect.gen(function* () {
          const provider = engine.provider
          const connection = yield* findConnection(provider)
          const voices = (catalog.find((item) => item.info.id === provider)?.voices ?? []).filter(
            (voice) => voice.api === engine.api,
          )
          const matched = realtime.filter(
            (model) => model.providerID === provider && voices.some((voice) => voice.id === model.modelID),
          )
          const configured = matched.some((model) => hasDirectAccess(model))
          const offer = (info: { readonly model: string; readonly name: string }, model?: Model.Info) => {
            if (model) offeredModels.add(model)
            const transports = resolveTransports(engine, model)
            const available =
              transports.length > 0 && (connection !== undefined || (model !== undefined && hasDirectAccess(model)))
            return {
              engine,
              provider,
              connection,
              model,
              custom: false,
              info: { ...info, engine: engine.id, provider, transports, available },
            }
          }
          return !connection && !configured
            ? voices
                .toSorted((a, b) => b.releaseDate.localeCompare(a.releaseDate))
                .map((voice) => offer({ model: voice.id, name: voice.name }))
            : matched.map((model) => offer({ model: model.id, name: model.name }, model))
        }),
      )

      const custom = yield* Effect.forEach(
        realtime.filter((model) => !offeredModels.has(model) && model.realtime !== undefined),
        (model) =>
          Effect.gen(function* () {
            const engine = Realtime.engines.find((item) => item.id === model.realtime?.protocol)
            if (!engine) return undefined
            const transports = resolveTransports(engine, model)
            if (transports.length === 0) return undefined
            const connection = yield* findConnection(model.providerID)
            const auth = model.realtime?.auth ?? "ephemeral"
            const hasEndpoint = model.providerID === engine.provider || configuredBaseURL(model) !== undefined
            const hasCredential =
              auth === "none" ||
              configuredKey(model) !== undefined ||
              (connection !== undefined && (auth !== "direct" || connection.type === "env" || connection.method === "key"))
            return {
              engine,
              provider: model.providerID,
              connection,
              model,
              custom: true,
              info: {
                model: `${model.providerID}/${model.id}`,
                name: model.name,
                engine: engine.id,
                provider: model.providerID,
                transports,
                available: hasEndpoint && hasCredential,
              },
            }
          }),
      )

      const configuredCustom = custom.filter((item) => item !== undefined)
      const availableCustom = configuredCustom.filter((item) => item.info.available)
      const unavailableCustom = configuredCustom.filter((item) => !item.info.available)
      return [...availableCustom, ...builtIns.flat(), ...unavailableCustom]
    })

    const models = Effect.fn("Voice.models")(function* () {
      const list = (yield* offered()).map((item) => item.info)
      const first = list.find((item) => item.available)?.model
      return first ? { models: list, default: first } : { models: list }
    })

    const session = Effect.fn("Voice.session")(function* (input: SessionInput) {
      const list = yield* offered()
      const offer = list.find((item) => item.info.model === input.model)
      if (!offer)
        return yield* new InvalidRequestError({
          message: `Unsupported voice model: ${input.model}. This server lists ${list.map((item) => item.info.model).join(", ") || "none"}.`,
        })
      if (!offer.info.transports.some((type) => type === input.transport.type))
        return yield* new InvalidRequestError({
          message: `${input.model} only supports ${offer.info.transports.join(", ")} transport`,
        })

      const engine = offer.engine
      const baseURL = configuredBaseURL(offer.model)
      if (offer.custom && offer.provider !== engine.provider && baseURL === undefined)
        return yield* new UnavailableError({
          service: offer.provider,
          message: `Voice model ${offer.info.model} requires settings.baseURL on provider ${offer.provider}.`,
        })

      const auth = offer.model?.realtime?.auth ?? "ephemeral"
      const access =
        auth === "none"
          ? {
              ...(baseURL ? { baseURL } : {}),
              ...(offer.model?.headers ? { headers: offer.model.headers } : {}),
              auth,
            }
          : yield* resolveAccess(integrations, offer.provider, offer.connection, offer.model, auth)

      if (access === undefined)
        return yield* new UnavailableError({
          service: offer.custom ? offer.provider : engine.provider,
          message: offer.custom
            ? `Voice needs an API key on the server for provider ${offer.provider} (or realtime.auth: "none" for keyless local endpoints).`
            : engine.id === "openai-live"
              ? missingLiveKeyMessage
              : missingKeyMessage[engine.provider],
        })

      return yield* Realtime.connect({
        engine,
        model: offer.model?.modelID ?? input.model,
        session: input.session,
        transport: input.transport,
        ...access,
      }).pipe(
        Effect.provideService(HttpClient.HttpClient, http),
        Effect.mapError(
          (error: AIError): Error =>
            REJECTED.has(error.reason._tag)
              ? new InvalidRequestError({ message: error.message })
              : new UnavailableError({ message: error.message, service: offer.provider }),
        ),
      )
    })

    return Service.of({ models, session })
  }),
)

export const node = makeLocationNode({
  service: Service,
  layer,
  deps: [Integration.node, Model.node, ModelsDev.node, aiHttpClient],
})

const configuredBaseURL = (model: Model.Info | undefined) => {
  const value = model?.settings?.baseURL
  return typeof value === "string" && value !== "" ? value : undefined
}

const configuredKey = (model: Model.Info | undefined) => {
  const value = model?.settings?.apiKey
  return typeof value === "string" && value !== "" ? value : undefined
}

const hasDirectAccess = (model: Model.Info) => model.realtime?.auth === "none" || configuredKey(model) !== undefined

const resolveTransports = (engine: RealtimeEngine, model: Model.Info | undefined): readonly RealtimeTransportType[] => {
  const configured = model?.realtime?.transports
  if (!configured || configured.length === 0) return engine.transports
  return configured.filter((type) => engine.transports.some((supported) => supported === type))
}

const resolveAccess = Effect.fnUntraced(function* (
  integrations: Integration.Interface,
  provider: string,
  connection: Integration.Info["connections"][number] | undefined,
  model: Model.Info | undefined,
  auth: RealtimeAuth,
) {
  const resolved = connection
    ? yield* integrations.connection
        .resolve(connection)
        .pipe(Effect.mapError((error) => new UnavailableError({ service: provider, message: error.message })))
    : undefined
  const fallback = configuredKey(model)
  const credential = resolved ?? (fallback ? Credential.Key.make({ type: "key", key: fallback }) : undefined)
  if (credential?.type !== "key") return undefined
  const baseURL = configuredBaseURL(model)
  const headers = model?.headers
  return {
    apiKey: Secret.make(credential.key),
    ...(baseURL ? { baseURL } : {}),
    ...(headers ? { headers } : {}),
    auth,
  }
})

const missingLiveKeyMessage =
  "GPT-Live needs an OpenAI API key on the server (a stored key or OPENAI_API_KEY). ChatGPT sign-in can't start voice sessions."

const missingKeyMessage = {
  openai:
    "Voice needs an OpenAI API key on the server (a stored key or OPENAI_API_KEY). ChatGPT sign-in can't start voice sessions.",
  xai: "Voice needs an xAI API key on the server (a stored key or XAI_API_KEY).",
  google:
    "Voice needs a Google API key on the server (a stored key, GEMINI_API_KEY, GOOGLE_GENERATIVE_AI_API_KEY, or GOOGLE_API_KEY).",
} as const

// The provider or the route rejected the request itself, rather than failing to serve it.
const REJECTED = new Set<AIError["reason"]["_tag"]>([
  "InvalidRequest",
  "ContextOverflow",
  "PayloadTooLarge",
  "MediaLimit",
  "InvalidReasoning",
  "Unsupported",
])
