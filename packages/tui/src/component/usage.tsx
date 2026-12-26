import type { ModelInfo, SessionMessageAssistant } from "@opencode/client"
import { TextAttributes } from "@opentui/core"
import { createEffect, createMemo, For, onCleanup, Show } from "solid-js"
import { useData } from "../context/data"
import { Keymap } from "../context/keymap"
import { useLocal } from "../context/local"
import { useLocation } from "../context/location"
import { useRoute } from "../context/route"
import { useTheme } from "../context/theme"
import { SplitBorder } from "../ui/border"
import { Link } from "../ui/link"
import { DialogHeader, DialogLayout } from "../ui/dialog"
import { useToast } from "../ui/toast"
import {
  formatDollars,
  formatReset,
  limitScope,
  modelUsage,
  refusalReset,
  retryReset,
  servedByConsole,
  usageLevel,
  type ModelUsage,
} from "../util/usage-limits"

/** Limits supplied by a compatible server, when available. */
export function useUsageLimits() {
  const data = useData()
  const location = useLocation()
  const ref = () => location.ref ?? data.location.default()
  const providers = createMemo(() => new Map((data.location.provider.list(ref()) ?? []).map((item) => [item.id, item])))
  const info = () => data.location.usage.limits(ref())
  const usage = (model: ModelInfo) => {
    const value = info()
    return value ? modelUsage(value, model, providers().get(model.providerID)) : undefined
  }
  return {
    /** Undefined until loaded, null when the server has no limits. */
    info,
    load: (refresh = false) => {
      if (refresh) data.location.usage.invalidate(ref())
      void data.location.usage.sync(ref()).catch(() => undefined)
    },
    models: () => data.location.model.list(ref()) ?? [],
    usage,
    served: (providerID: string) => servedByConsole(providers().get(providerID)),
    unlimited: (model: ModelInfo) =>
      Boolean(info()) &&
      servedByConsole(providers().get(model.providerID)) &&
      !model.cost.every((cost) => cost.input === 0) &&
      usage(model) === undefined,
  }
}

/** How a model's limits read where they are short on space: nothing while there's plenty left. */
export function limitLabel(usage: ModelUsage | undefined, model: ModelInfo) {
  if (!usage) return undefined
  const level = usageLevel(usage, model)
  if (level === "plenty") return undefined
  if (level === "reached") return { text: "Limit reached", danger: true }
  return { text: `${formatDollars(usage.left)} left`, danger: level === "out" }
}

/** Session totals are available locally, including when no account is connected. */
export function DialogUsage() {
  const data = useData()
  const route = useRoute()
  const theme = useTheme().surface("dialog")
  const session = createMemo(() => {
    const current = route.data
    return current.type === "session" ? data.session.get(current.sessionID) : undefined
  })
  return (
    <DialogLayout header={<DialogHeader title="Usage" />}>
      <Show when={session()} fallback={<text fg={theme.text.muted}>Open a session to see its usage.</text>}>
        {(info) => (
          <box flexDirection="column">
            <text fg={theme.text.base}>Input tokens {info().tokens.input.toLocaleString()}</text>
            <text fg={theme.text.base}>Output tokens {info().tokens.output.toLocaleString()}</text>
            <text fg={theme.text.base}>Reasoning tokens {info().tokens.reasoning.toLocaleString()}</text>
            <text fg={theme.text.base}>Cache reads {info().tokens.cache.read.toLocaleString()}</text>
            <text fg={theme.text.base}>Cache writes {info().tokens.cache.write.toLocaleString()}</text>
            <text fg={theme.text.muted}>Estimated session cost {formatDollars(info().cost)}</text>
          </box>
        )}
      </Show>
    </DialogLayout>
  )
}

/** Every limit on one model, the one setting what's left marked. */
export function DialogUsageModel(props: { model: ModelInfo }) {
  const limits = useUsageLimits()
  const theme = useTheme().surface("dialog")
  const usage = () => limits.usage(props.model)
  const short = () => {
    const value = usage()
    if (!value) return false
    const level = usageLevel(value, props.model)
    return level === "out" || level === "reached"
  }
  const workspace = () => limits.info()?.workspace.name

  return (
    <DialogLayout
      header={
        <DialogHeader
          titleView={
            <text fg={theme.text.base}>
              <span style={{ fg: theme.text.muted }}>Usage › </span>
              {props.model.name}
            </text>
          }
        />
      }
    >
      <Show when={usage()} fallback={<text fg={theme.text.muted}>No limits apply to {props.model.name}.</text>}>
        {(value) => (
          <box gap={1}>
            <box>
              <text fg={short() ? theme.text.feedback.error.base : theme.text.base} attributes={TextAttributes.BOLD}>
                {formatDollars(value().left)} remaining
              </text>
              <text fg={theme.text.muted}>Resets {formatReset(value().resetsAt)}</text>
            </box>
            <box>
              <text fg={theme.text.muted}>Limits</text>
              <For each={value().limits}>
                {(item, index) => (
                  <box>
                    <text fg={theme.text.base}>
                      <span
                        style={{
                          fg:
                            index() > 0
                              ? theme.text.muted
                              : value().reached
                                ? theme.text.feedback.error.base
                                : theme.text.feedback.warning.base,
                        }}
                      >
                        {index() === 0 ? "•" : "-"}{" "}
                      </span>
                      {formatDollars(item.spent)} used of {formatDollars(item.budget.limit)}
                    </text>
                    <box paddingLeft={2}>
                      <text fg={theme.text.muted} wrapMode="word">
                        {limitScope(item.budget, workspace())}
                      </text>
                    </box>
                  </box>
                )}
              </For>
            </box>
          </box>
        )}
      </Show>
    </DialogLayout>
  )
}

// Warn once per model during the current run.
const warned = new Set<string>()

/** Reloads limits as the session's turns end, and warns once as the selected model runs low and once at its limit. */
export function useUsageAlerts(sessionID: () => string) {
  const data = useData()
  const local = useLocal()
  const toast = useToast()
  const keymap = Keymap.use()
  const limits = useUsageLimits()
  onCleanup(
    data.on("session.execution.succeeded", (event) => {
      if (event.data.sessionID === sessionID() && limits.info()) limits.load(true)
    }),
  )
  createEffect(() => {
    const selected = local.model.current()
    const model = limits
      .models()
      .find((item) => item.providerID === selected?.providerID && item.id === selected?.modelID)
    const usage = model && limits.usage(model)
    if (!model || !usage) return
    const level = usageLevel(usage, model)
    if (level === "plenty") return
    const key = `${model.providerID}/${model.id}:${level === "reached" ? "reached" : "low"}`
    if (warned.has(key)) return
    warned.add(key)
    if (level === "reached") {
      toast.show({
        title: `${model.name} limit reached`,
        message: `Resets ${formatReset(usage.resetsAt)}`,
        variant: "error",
        action: { label: "Switch model", run: () => keymap.dispatch("model.list") },
      })
      return
    }
    toast.show({
      title: `Running low on ${model.name}`,
      message: `${formatDollars(usage.left)} left · resets ${formatReset(usage.resetsAt)}`,
      variant: "warning",
      action: { label: "View usage", run: () => keymap.dispatch("usage.show") },
    })
  })
}

/** Why a turn stopped at a usage limit or for lack of credits, and how to keep going; nothing for other errors. */
export function useLimitNotice(message: () => SessionMessageAssistant) {
  const limits = useUsageLimits()
  const shortcut = Keymap.useShortcut("model.list")
  return createMemo(() => {
    const value = message()
    const error = value.error
    if (!error) return
    const reset = refusalReset(error) ?? retryReset(error, value.time.completed ?? value.time.created)
    const resets = reset === undefined ? "" : `Resets ${formatReset(reset)}. `
    const name =
      limits.models().find((item) => item.providerID === value.model.providerID && item.id === value.model.id)?.name ??
      value.model.id
    // Older sessions can still contain refusals from a removed provider.
    if (error.type === "provider.go-limit" || error.type === "provider.go-access" || error.type === "provider.go-active")
      return { title: "Model unavailable", body: `${resets}Switch model with`, key: shortcut() ?? "/models" }
    if (error.type === "provider.model-budget-limit")
      return { title: `${name} usage limit reached`, body: `${resets}Switch model with`, key: shortcut() ?? "/models" }
    if (error.type === "provider.budget-limit")
      return {
        title: "Usage limit reached",
        body: `${resets}Paid models are paused. Switch to a free model with`,
        key: shortcut() ?? "/models",
      }
    return undefined
  })
}

export function UsageLimitNotice(props: {
  notice: {
    title: string
    body: string
    key?: string
    link?: { label: string; href: string }
    links?: ReadonlyArray<{ label: string; href: string }>
  }
}) {
  const theme = useTheme()
  return (
    <box
      marginLeft={2}
      border={["left"]}
      customBorderChars={SplitBorder.customBorderChars}
      borderColor={theme.border.base}
      paddingLeft={1}
      paddingTop={1}
      paddingBottom={1}
    >
      <text fg={theme.text.base}>{props.notice.title}</text>
      <text fg={theme.text.muted} wrapMode="word">
        {props.notice.body}
        <Show when={props.notice.key}>
          {(key) => (
            <>
              {" "}
              <span style={{ fg: theme.text.base }}>{key()}</span> to continue.
            </>
          )}
        </Show>
      </text>
      <Show when={props.notice.link}>
        {(link) => (
          <box paddingTop={1}>
            <text fg={theme.text.muted} wrapMode="word">
              {link().label}
            </text>
            <Link href={link().href} fg={theme.text.base} />
          </box>
        )}
      </Show>
      <Show when={props.notice.links?.length}>
        <box paddingTop={1}>
          <For each={props.notice.links}>
            {(link, index) => (
              <box paddingTop={index() > 0 ? 1 : 0}>
                <text fg={theme.text.muted} wrapMode="word">
                  {link.label}
                </text>
                <Link href={link.href} fg={theme.text.base} />
              </box>
            )}
          </For>
        </box>
      </Show>
    </box>
  )
}
