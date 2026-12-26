# AgentXCode native CLI

The Rust client uses OpenTUI for rendering, animation, keyboard input and dialogs. It talks to the local TypeScript service over HTTP. See the [source setup](../../README.md) for dependencies and how to connect a model.

## Build and run

Run `bun run dev` from the repository root. The launcher builds the debug client and starts the matching service from this checkout. For a release build, run `bun run build:agentxcode`. Both commands use the workspace Cargo wrapper to prepare the native OpenTUI library and load `.cargo/config.toml`.

## Server

An explicit `AGENTXCODE_SERVER_BIN` selects the service. Use an absolute path to `packages/cli/src/agentxcode-server.ts` to start it with Bun, or set the path to a compatible service executable. The native binary also accepts the legacy `OPENCODE_TS_BIN` override. Without an override the binary looks for `agentxcode-server` next to itself and then on PATH.

To open a project, run the built client from that directory with the service path set. Use `-c` to continue the last session. The native client and its local service share AgentXCode's storage. Read the [fork notes](../../FORK.md) before using an existing profile.

## Editor

rust-analyzer finds no project at the repository root. Open `packages/cli-rs`, or set
`"rust-analyzer.linkedProjects": ["packages/cli-rs/Cargo.toml"]`.

## Plugins

The client runs the TypeScript TUI plugins on its own Bun process. It also runs script plugins in its own process:
a directory with a `plugin.toml` and an `init.js`, in a confined JavaScript.

- [`docs/plugins.md`](docs/plugins.md): how plugins work and how to write one.
- [`docs/plugin-abi.md`](docs/plugin-abi.md): the full plugin contract.

## More

- [`docs/architecture.md`](docs/architecture.md): the crates, the server connection, the store, and the TUI.
- [`docs/testing.md`](docs/testing.md): the parity suites against the TypeScript client and the other checks.
