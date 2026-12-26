# AgentXCode

AgentXCode is a terminal coding assistant. Its Rust interface opens with an ASCII AGENTXCODE banner, a prompt and the familiar OpenCode commands. A companion process runs locally and manages tools, sessions and provider connections.

## Install or update

Use Node.js 22 or newer and npm. Close active sessions before updating. If you have a running v5 background service, stop it with `agentxcode service stop` first.

```sh
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode --version
agentxcode
```

The installer downloads a matching client and companion from the [GitHub release](https://github.com/SohailKhan0525/agentxcode/releases/tag/v5.0.0). It verifies both compressed files against SHA-256 values in the npm package before installing the pair. Installation requires access to GitHub Releases and npm lifecycle scripts. The package includes the Bun runtime in the companion. You do not need a Rust toolchain or a separate Bun install.

| System | Processor |
| --- | --- |
| Linux with glibc | x64, ARM64 |
| macOS 13 or later | Intel, Apple silicon |
| Windows | x64 |

Native Android/Termux, musl Linux and Windows ARM64 builds are unavailable in v5. On those devices, keep your current working installation. Windows binaries have no publisher signature and macOS binaries are not notarized.

## Choose your provider

1. In your project folder, run `agentxcode`.
2. Enter `/connect` to choose a provider and complete its authentication.
3. Enter `/models` to select a model. On a fresh profile with no available model, this opens the connection picker.
4. Use `/help` to see commands and `/sessions` to return to previous work.

Use `agentxcode models` to see available model IDs from a shell. A local model server is needed only if you configure one. For a local OpenAI-compatible server, follow the [local endpoint example](https://github.com/SohailKhan0525/agentxcode/tree/dev#use-a-local-endpoint).

The CLI uses the bundled catalog of 334 providers and 11,667 model entries. Availability and charges depend on your provider and account. OpenCode Zen and Go are excluded. There are no model weights or bundled API keys. Remote providers receive the prompts and context you send. Check tool requests and permissions before accepting them.

## Running locally

The local service can stay running for quicker access to your next session. Use `agentxcode --standalone` to stop it when that session closes. To stop the managed service, run `agentxcode service stop`.

Version 5 is a new implementation based on OpenCode v2.6.7. It keeps upstream commands, configuration filenames such as `opencode.json` and plugin interfaces. It uses AgentXCode data directories. Keep a backup of previous configuration and sessions before changing versions. Reconnect your providers in the new interface. If you need the earlier CLI, install `@agent-qofeno/agentx-cli@4.2.0` explicitly.

If installation scripts were disabled, review the [installer](https://github.com/SohailKhan0525/agentxcode/blob/dev/release/npm/bin/install.js). Where permitted, run `npm rebuild -g @agent-qofeno/agentx-cli --ignore-scripts=false --foreground-scripts`. For offline installation, place the matching pair of `.br` assets in a directory and set `AGENTXCODE_ASSET_DIR` to its absolute path before installing the matching npm tarball. The same integrity checks apply.

[Source and issue tracker](https://github.com/SohailKhan0525/agentxcode) · [Changes and removed models](https://github.com/SohailKhan0525/agentxcode/blob/dev/FORK.md) · [Performance measurements](https://github.com/SohailKhan0525/agentxcode/blob/dev/FORK.md#linux-startup-measurements)
