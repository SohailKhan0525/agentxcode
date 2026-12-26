import { expect, test } from "bun:test"
import { UsageLimits } from "@opencode/core/usage-limits"
import { Effect } from "effect"

test("older usage clients get no hosted limits without requiring credentials or an HTTP client", async () => {
  const result = await Effect.flatMap(UsageLimits.Service, (limits) => limits.get()).pipe(
    Effect.provide(UsageLimits.layer),
    Effect.runPromise,
  )
  expect(result).toBeUndefined()
})
