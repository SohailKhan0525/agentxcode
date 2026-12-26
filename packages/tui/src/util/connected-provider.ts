import type { IntegrationInfo, ModelInfo, ProviderInfo } from "@opencode/client"

export function hostedProvider(id?: string) {
  return id === "opencode" || id === "opencode-go" || id === "opencode-zen"
}

// Ignore old hosted credentials, but allow local models without a stored API key.
export function hasConnectedProvider(input: {
  integrations: readonly (Pick<IntegrationInfo, "connections"> & { id?: string })[]
  providers: readonly Pick<ProviderInfo, "id">[]
  models: readonly Pick<ModelInfo, "providerID" | "status">[]
}) {
  if (input.integrations.some((integration) => !hostedProvider(integration.id) && integration.connections.length > 0)) return true
  const providers = new Set(input.providers.map((provider) => provider.id))
  return input.models.some(
    (model) => !hostedProvider(model.providerID) && model.status !== "deprecated" && providers.has(model.providerID),
  )
}
