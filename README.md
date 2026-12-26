# AgentXCode

AgentXCode is a terminal coding assistant based on [OpenCode v2.6.7](https://github.com/anomalyco/opencode/tree/e78283a2217c8c7501c5b45a4687ab1781f8e8c2). The **5.1.0 Rust preview** runs the terminal and backend locally in two native executables. It keeps the OpenTUI interface, responsive ASCII AGENTXCODE home screen, shortcuts and approval prompts.

## Install or update

Use Node.js 22 or newer. On Android, run `pkg install nodejs-lts npm` inside Termux first. If you use 5.0, export important sessions and run `agentxcode service stop` before updating.

```sh
npm install -g @agent-qofeno/agentx-cli@rust
agentxcode --version
agentxcode --standalone
```

The [npm package](https://www.npmjs.com/package/@agent-qofeno/agentx-cli) installs the matching Rust client and server. The installer checks both downloads against pinned SHA-256 hashes. Desktop builds target glibc Linux x64 and ARM64, macOS 13+ Intel and Apple silicon, and Windows x64. Android Termux builds target ARM64 and x86_64. See [setup, offline installation and upgrades](release/npm/README.md).

**Choose your version carefully.** The `rust` preview includes separate project files, Android and a new session store. The `latest` tag stays on 5.0.0, which bundles a Bun service. The preview lacks full support for MCP execution, third-party server plugins, persistent terminals, background jobs, file rollback and voice. TypeScript workspace projects and optional plugin code remain in the source tree. The npm installer and desktop launcher use JavaScript. OpenTUI provides the native renderer.

## First session

1. Open `/connect`. For ChatGPT, choose **OpenAI → Continue with ChatGPT**. AgentXCode requests **AGENTX CODE** as the display name on new browser registrations. Approve only the permissions you intend. For an independent provider account, enter its API key or configure its local endpoint.
2. Open `/models` to select a model. Entries marked **Using ChatGPT plan** use your eligible plan or credits. [Manage usage](https://chatgpt.com/settings/usage). API keys have separate billing. The native service keeps one active ChatGPT account per profile.
3. Use **Plan** for read-only project tools and **Build** to propose edits. Check each operation before approving. Use `/help` for shortcuts and `/sessions` to resume.
4. Run `agentxcode models` to list the available model IDs. This list can be empty until a provider is connected. A localhost model server is needed only if you configure one.

The bundled source catalog retains **334 providers and 11,667 model entries**, including entries that need extra setup or use unsupported APIs. The Rust chat backend understands OpenAI Chat Completions, Responses, Anthropic Messages and Gemini GenerateContent. OpenCode Zen and Go remain excluded. Model weights and paid access are separate.

## Commands for everyday work

| Command | What happens |
| --- | --- |
| `/context` in a session | Reports the last turn, estimated remaining context if the model supplies a limit, and session token totals. No model request. |
| `/subagent Compare two cache designs` | Two independent requests produce a plan and a risk review. |
| `/swarm Plan the migration` | Three concurrent requests produce a plan, a risk review and tests. Results appear as they finish. |
| `agentxcode session export SESSION_ID --markdown > conversation.md` | Writes user and assistant text without tool, shell or reasoning records. Review the text before sharing. |
| `agentxcode debug paths` | Shows the active local profile and the Rust session directory. |

Each worker request can be billed separately. Workers only receive the task text and their role. They cannot run tools, inspect your checkout or inherit the prior conversation. The service limits concurrent workers to three. Multi-request turns can count repeated input more than once in `/context`.

The default command reuses a local service. Run `agentxcode service stop` to release its memory. With `--standalone`, closing the terminal stops the service. On one Linux x64 host, standalone startup to the banner fell from 479 ms to 60 ms and combined resident memory fell from 323 MiB to 48 MiB versus 5.0.0. Both figures are medians of 11 runs without a model. See [startup and memory measurements](FORK.md#linux-startup-measurements).

## Keep OpenCode and AgentXCode separate

| What is saved | Default path |
| --- | --- |
| Settings and provider configuration | `~/.config/agentxcode/` |
| Conversations | `~/.local/share/agentxcode/rust-sessions/` |
| API keys | `~/.local/share/agentxcode/native-credentials.json` |
| ChatGPT registration and credentials | `~/.local/share/agentxcode/chatgpt/account.json` |
| Service registration, history and UI state | `~/.local/state/agentxcode/` |
| Cache | `~/.cache/agentxcode/` |

XDG overrides change the parent directories. Use `AGENTXCODE_CONFIG_DIR` for a separate settings path. AgentXCode skips OpenCode project files and ignores inherited OpenCode config and server executable overrides. Use `agentxcode.json` or `agentxcode.jsonc` at the project root or in `.agentxcode/`. Older global filenames are still readable within AgentXCode's own settings directory. Shared `.agents/skills` remains available.

**Existing users** can copy selected, trusted settings into the new filenames. Older versions could write to `opencode.json` via `mcp add`. This version leaves those files in place. Review previous changes using your own Git history or backups. To transfer a 5.0 session, use `agentxcode session export SESSION_ID > conversation.json` in 5.0 and `agentxcode session import conversation.json` in the preview. The Rust backend leaves the prior SQLite store alone. Reconnect providers.

Credentials are private local JSON files, unencrypted at rest. Keep the profile and conversation exports private. The optional shell requires `AGENTXCODE_ALLOW_SHELL=1` and individual approval. Approved shell commands execute with your OS permissions and can reach outside the project. Remote providers receive the context, attachments and tool results you send.

## Use a local endpoint

For an OpenAI-compatible server that accepts requests without authentication, you can add the following provider to the project's `agentxcode.json`. Replace `sample` with the server's model ID and set the correct local port.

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

## Build the Rust terminal and service

```sh
bun run build:agentxcode
./packages/cli-rs/target/release/agentxcode --standalone
```

Keep the two release executables together. If you use `CARGO_TARGET_DIR`, look under that directory. See the [native workspace guide](packages/cli-rs/README.md) for more configuration and tests.

## What changed

- [Fork history, removal report and retained features](FORK.md)
- [Every excluded provider and model ID](fork/removed-models.tsv)
- [Every changed source file](fork/changes.tsv)
- [Native checks](https://github.com/SohailKhan0525/agentxcode/actions/workflows/agentxcode.yml?query=branch%3Adev)

The original [license](LICENSE) and upstream commit history are preserved. Other language editions of the README and upstream development guides may describe the original distribution.
