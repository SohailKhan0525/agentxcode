// Resolve the terminal plugin from this checkout even when the service starts
// in another project. The native launcher disables the project's Bun preloads.
import "@opentui/solid/preload"

await import("./index")
