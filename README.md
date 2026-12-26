# AgentXCode

AgentXCode is a terminal coding assistant based on [OpenCode v2.6.7](https://github.com/anomalyco/opencode/tree/e78283a2217c8c7501c5b45a4687ab1781f8e8c2). The `dev` branch starts the Rust CLI and OpenTUI interface. It keeps the upstream command system, shortcuts, sessions, plugins, tools and permissions. The local service still runs in TypeScript with Bun.

The bundled catalog contains **334 providers and 11,667 model entries**. OpenCode's own Zen and Go routes are excluded. You can connect to a provider directly, use a compatible endpoint or run your own model server. Provider access, credentials and fees depend on your choice. AgentXCode does not bundle model weights.

## Run the development branch

Use Git, Bun 1.4.4, rustup, and a C/C++ build toolchain. The native workspace pins Rust 1.99.1. Run these commands from a terminal.

```sh
git clone --branch dev --single-branch https://github.com/SohailKhan0525/agentxcode.git
cd agentxcode
bun install --frozen-lockfile --ignore-scripts --filter @opencode/cli --filter @opencode/cli-rs --filter @opencode/core --filter @opencode/ai --filter @opencode/tui
bun run dev --version
bun run dev
```

The first build downloads the Rust dependencies and the OpenTUI native library. Later launches reuse the build. The npm package at v4.2.0 belongs to the previous codebase. Use this checkout to try the fork.

1. Open `/connect` and select your provider. Use its sign-in flow or enter its key in the credential prompt.
2. Open `/models` to select a model. On a new profile with no eligible model, this opens the connection picker. The catalog includes options that require setup before they can be selected.
3. Use `/help` for the available commands and shortcuts. Use `/sessions` to return to a conversation.
4. Run `bun run dev models` to list available model IDs from the shell. An unconfigured profile can return an empty list.

If you choose a local server, start it first and check its configured address. To use a remote provider, connect to it directly. A running localhost model server is only needed for a provider configured to use one.

The default mode keeps a local service running between sessions. Use `bun run dev service stop` to release its memory, or `bun run dev --standalone` for a one-session service. See [measured startup times, memory and CLI comparisons](FORK.md#linux-startup-measurements).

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

Use `bun run dev models` to check discovery, then `bun run dev run -m loopback/sample "Hello"` to send a request. The [integration check](packages/cli-rs/script/check-agentxcode.ts) exercises this setup with a temporary server and a scripted streaming response.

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
