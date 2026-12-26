# AgentXCode

AgentXCode is a terminal coding assistant based on [OpenCode v2.6.7](https://github.com/anomalyco/opencode/tree/e78283a2217c8c7501c5b45a4687ab1781f8e8c2). The `dev` branch starts the Rust CLI and OpenTUI interface. It keeps the upstream command system, shortcuts, sessions, plugins, tools and permissions. The local service still runs in TypeScript with Bun.

The bundled catalog contains **334 providers and 11,667 model entries**. OpenCode's own Zen and Go routes are excluded. You can connect to a provider directly, use a compatible endpoint or run your own model server. Provider access, credentials and fees depend on your choice. AgentXCode does not bundle model weights.

## Install or update

Use Node.js 22 or newer. The [npm package](https://www.npmjs.com/package/@agent-qofeno/agentx-cli) installs a Rust client and a bundled local service. No separate Rust or Bun installation is needed.

```sh
npm install -g @agent-qofeno/agentx-cli@5.0.0
agentxcode --version
agentxcode
```

Linux glibc x64 and ARM64, macOS 13+ Intel and Apple silicon, and Windows x64 are supported. The installer needs access to GitHub Releases and enabled lifecycle scripts. It checks both binaries against hashes shipped with the npm package. See [installation details, offline mode and upgrade notes](release/npm/README.md).

**Moving from v4** — Back up your settings and sessions before upgrading. This is a different implementation. Reconnect providers in the new interface. Native Android/Termux, musl and Windows ARM64 builds are unavailable in v5. Keep your prior version on unsupported systems.

## First session

1. Open `/connect` and select your provider. Use its sign-in flow or enter its key in the credential prompt.
2. Open `/models` to select a model. On a new profile with no eligible model, this opens the connection picker. The catalog includes options that require setup before they can be selected.
3. Use `/help` for the available commands and shortcuts. Use `/sessions` to return to a conversation.
4. Run `agentxcode models` to list available model IDs from the shell. An unconfigured profile can return an empty list.

If you choose a local server, start it first and check its configured address. To use a remote provider, connect to it directly. A running localhost model server is only needed for a provider configured to use one.

The default mode keeps a local service running between sessions. Use `agentxcode service stop` to release its memory, or `agentxcode --standalone` for a one-session service. See [measured startup times, memory and CLI comparisons](FORK.md#linux-startup-measurements).

## Use a local endpoint

For an OpenAI-compatible server that accepts requests without authentication, you can add the following provider to the project's `opencode.json`. Replace `sample` with the server's model ID and set the correct local port. The filename is kept for upstream compatibility.

```json
{
  "providers": {
    "loopback": {
      "name": "Local server",
      "package": "aisdk:@ai-sdk/openai-compatible",
      "settings": { "baseURL": "http://127.0.0.1:8080/v1" },
      "models": { "sample": {} }
    }
  }
}
```

Use `agentxcode models` to check discovery, then `agentxcode run -m loopback/sample "Hello"` to send a request. The [integration check](packages/cli-rs/script/check-agentxcode.ts) exercises this setup with a temporary server and a scripted streaming response.

## Run the development branch

Use Git, Bun 1.4.4, rustup, and a C/C++ build toolchain. The native workspace pins Rust 1.99.1. Run these commands from a terminal.

```sh
git clone --branch dev --single-branch https://github.com/SohailKhan0525/agentxcode.git
cd agentxcode
bun install --frozen-lockfile --ignore-scripts --filter @opencode/cli --filter @opencode/cli-rs --filter @opencode/core --filter @opencode/ai --filter @opencode/tui
bun run dev --version
bun run dev
```

The first build downloads the Rust dependencies and the OpenTUI native library. Later launches reuse the build. Use `bun run dev` in place of `agentxcode` when testing this checkout.

## Build an optimized client

From the repository root on a Unix-like shell, run the following. Keep the checkout and Bun available for the service.

```sh
bun run build:agentxcode
export AGENTXCODE_SERVER_BIN="$PWD/packages/cli/src/agentxcode-server.ts"
export OPENCODE_CHANNEL=local
export OPENCODE_DISABLE_AUTOUPDATE=1
./packages/cli-rs/target/release/agentxcode
```

If you set `CARGO_TARGET_DIR`, use the binary under that directory. See the [native client guide](packages/cli-rs/README.md) for server selection and build details.

## Configuration and privacy

AgentXCode uses its own `agentxcode` directories for configuration, data, cache and state. Existing OpenCode sessions and credentials are not automatically copied. The fork keeps upstream project config filenames, environment variables, plugin APIs and internal package names for compatibility. Review the configuration and plugins in any project you open. Keep API keys out of source control.

The local service uses the bundled catalog by default. Set `OPENCODE_MODELS_URL` to a trusted compatible catalog to enable metadata refresh. Use `OPENCODE_DISABLE_MODELS_FETCH=1` to prevent it.

The client runs locally. A remote model receives the requests and context you send it. Choosing a local model does not disable other network-capable tools or plugins.

## What changed

- [Fork history, removal report and retained features](FORK.md)
- [Every excluded provider and model ID](fork/removed-models.tsv)
- [Every changed source file](fork/changes.tsv)
- [Native checks](https://github.com/SohailKhan0525/agentxcode/actions/workflows/agentxcode.yml?query=branch%3Adev)

The original [license](LICENSE) and upstream commit history are preserved. Other language editions of the README and upstream development guides may describe the original distribution.
