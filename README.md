# AgentXCode

AgentXCode is a terminal coding assistant based on [OpenCode v2.6.7](https://github.com/anomalyco/opencode/tree/e78283a2217c8c7501c5b45a4687ab1781f8e8c2). **Version 5.6.0** runs the terminal and backend locally in two native executables. It keeps the OpenTUI interface, responsive ASCII AGENTXCODE home screen, shortcuts and approval prompts.

## Install or update

Use Node.js 22 or newer. On Android, run `pkg install nodejs-lts npm` inside Termux first. If you use 5.0, export important sessions and run `agentxcode service stop` before updating.

```sh
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode --version
agentxcode doctor
agentxcode --standalone
```

The [npm package](https://www.npmjs.com/package/@agent-qofeno/agentx-cli) installs the matching Rust client and server. The installer checks both downloads against pinned SHA-256 hashes. Desktop builds target glibc Linux x64 and ARM64, macOS 13+ Intel and Apple silicon, and Windows x64. Android Termux builds target ARM64 and x86_64. See [setup, offline installation and upgrades](release/npm/README.md).

**Upgrading from 5.0.0** brings a new local Rust service and session store. [Export important sessions first](#keep-opencode-and-agentxcode-separate). Versions 5.1 through 5.5 use the same native session format. If a previous service is running, stop it with the updated `agentxcode service stop` before starting a new session. Node.js handles npm installation and the Windows launcher. Linux, macOS and Termux installations launch Rust directly. OpenTUI renders the interface. TypeScript tooling and optional plugin code remain in the source tree.

## New in 5.6

- **Completed replies** stay successful when the server repeats a stop marker with usage data. An earlier failed request no longer overrides a queued prompt's recorded success. Incomplete output, failed tool calls and provider errors still surface.
- **Token totals** include the reported input, output, reasoning and cache counts. Use `/context` for a session, `/stats` for the activity view or `agentxcode stats --full` for a breakdown. Totals can include several model requests per turn. [See how token counts work](release/npm/README.md#token-accounting).
- **Credential protection** covers known API keys returned in text or reasoning across multiple stream chunks. Temporary Pair clients can monitor or interrupt work. They cannot read saved keys, send paid prompts or approve tools. [Review storage and security limits](release/npm/README.md#credential-protection).

Finish active work, update the package and run `agentxcode service stop` once before reopening. No session migration is needed for versions 5.1 through 5.5.

The [fork report](FORK.md#measuring-rust-source) explains how to reproduce the Rust source counts and which files are documentation.

## Features introduced in 5.5

The Rust service now handles the three dialogs that previously returned a 404 or “Unknown endpoint”. After updating, finish active tasks, run `agentxcode service stop` once and reopen `agentxcode`.

| Command | What to do |
| --- | --- |
| `/automations` | Review paused drafts. Create one with `/automation in 30m \| Summarize this conversation`. Press Space to enable it. Each run can use paid tokens or credits. |
| `/worktrees` | Open a Git repository, press Ctrl+A to name a detached checkout, then submit a prompt in it. |
| `/pair` | Open a private, five-minute link once on this device. Browsers show a read-only status snapshot. Local API clients can monitor and interrupt active sessions. |

[Linux startup measurements for 5.6](FORK.md#agentxcode-560-compared-with-550) include median time to the banner and startup memory.

[Scheduling, worktree safety and pairing instructions](release/npm/README.md#automations-worktrees-and-pairing) explain what works offline and when a provider request is sent.

## Changes in 5.4

The terminal, backend, transitions and provider requests use Rust. [See the implementation breakdown and startup measurements](FORK.md#variants-startup-and-provider-limits-in-54).

- The AGENTXCODE wordmark fits one row on wide screens or two on phones. A short color sweep runs once. Turn off animations in the command palette for a static display.
- Select an effort from `/variant`, then check the exact local choice with `/modelinfo`. [See variant commands and limits](#choose-a-model-and-variant).
- Limit concurrent requests and respect cooldowns when a provider is busy. [Configure request limits](#request-limits).

## Upgrading from 5.2 or earlier

- **Termux startup.** Both binaries target Android's system linker. For `unexpected e_type: 2` on 5.2.0, [update directly in Termux](release/npm/README.md#android). The old CLI can stay closed.
- **Local security report.** `agentxcode doctor --json` reports warnings about storage, configuration and enabled local programs. It makes no network requests or repairs.
- **Automatic credential checks.** The service blocks known credentials in prompts, attachments and outgoing model data. CLI startup and failure logs omit free-form arguments. [Read the limits](release/npm/README.md#check-your-setup) before sharing data.

## First session

1. Open `/connect`. For ChatGPT, choose **OpenAI → Continue with ChatGPT**. AgentXCode requests **AGENTX CODE** as the display name on new browser registrations. Approve only the permissions you intend. For an independent provider account, enter its API key or configure its local endpoint.
2. Open `/models` to select a model. Entries marked **Using ChatGPT plan** use your eligible plan or credits. [Manage usage](https://chatgpt.com/settings/usage). API keys have separate billing. The native service keeps one active ChatGPT account per profile.
3. Use **Plan** for read-only project tools and **Build** to propose edits. Check each operation before approving. Use `/help` for shortcuts and `/sessions` to resume.
4. Run `agentxcode models` to list the available model IDs. This list can be empty until a provider is connected. A localhost model server is needed only if you configure one.

The bundled source catalog retains **334 providers and 11,667 model entries**, including entries that need extra setup or use unsupported APIs. The Rust chat backend understands OpenAI Chat Completions, Responses, Anthropic Messages and Gemini GenerateContent. OpenCode Zen and Go remain excluded. Model weights and paid access are separate.

## Which models can I use?

`/models` and `agentxcode models` intersect the supported chat catalog and configuration with the provider's authenticated model list. ChatGPT uses the visible models from its own account. Model checks also apply to `-m`, saved preferences and queued prompts. No test prompts are sent to discover access.

- **Two ways to pay.** Check the model label before sending. With no selection or configured default, the backend prefers a connected ChatGPT plan. If that plan cannot be verified, choose a model explicitly. Existing selections, including a configured API model, still apply. An unavailable configured default will not trigger an automatic switch to another account.
- **Keys and endpoints.** API model lists are cached in memory for up to two minutes per credential, endpoint and request headers. Switching keys uses a different list. ChatGPT stores a short-lived list tied to the signed-in account. A model refusal invalidates the matching cached access. Discovery and inference reject HTTP redirects. A changed vendor destination needs its own explicit key.
- **Empty list.** Confirm the account with `/connect`, check the model-list permission and retry `agentxcode --standalone models`. If the provider cannot be reached or rejects discovery, its authenticated list stays empty. No list can guarantee credits, quota or permission for every operation. For example, [OpenAI API discovery](https://developers.openai.com/api/reference/resources/models/methods/list) reports organization availability, while [ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference) exposes account-specific choices.
- **Manual entries.** A keyless local server can use [explicit IDs](#use-a-local-endpoint). For a custom gateway without a listing API, put the provider and explicit `models` in trusted user settings and set its `settings.discovery` to `false`. Those IDs are unverified. The built-in OpenAI, Anthropic, Google and OpenRouter connections require discovery. Never put a key in a project file.

## Choose a model and variant

1. Open `/connect`, then `/models`. When the model offers variants, the picker opens even if you’ve already saved a choice.
2. Run `/variant` to reopen it, cycle with Ctrl+T, or enter a listed choice such as `/variant high`. Use `/variant default` to hand the choice back to the provider. `/variants`, `/thinking` and `/effort` also work.
3. Run `/modelinfo` to check the selection locally, including the API model ID when an alias is used. No tokens are spent. A saved choice that's no longer available must be changed before sending.

From a shell, run `agentxcode models --variants`. Copy an ID from your list, replacing the example in the following commands.

```sh
agentxcode --model 'provider/model#high'
agentxcode run -m 'provider/model#high' 'Review the changes'
```

The service tells the model its requested ID and effort on each turn. **Provider default** means no explicit effort was sent. AgentXCode cannot verify a provider's internal routing, and a model can still describe itself incorrectly. Use `/modelinfo` as the local reference.

Some models have no variants. If you see no choices, try a different entry in `/models`. ChatGPT uses your signed-in account's advertised levels. For API keys, live model capabilities take precedence when available. Otherwise the client uses supported catalog or configured metadata. A provider can still refuse a request. After switching or updating an account, allow up to two minutes for cached listings to expire and reopen `/models`.

## Request limits

The local service limits concurrent model streams to three, including workers. To run one at a time, stop your old service, then run `AGENTXCODE_MAX_PARALLEL_REQUESTS=1 agentxcode` in a POSIX shell. The setting accepts 1, 2 or 3. Check it in the same shell with `agentxcode doctor`. Workers may still incur separate charges.

The service pauses the affected connection after HTTP 429 or a 503 with a retry delay. It reads `Retry-After` and `retry-after-ms`, with a 60-second fallback for 429. A pause lasts between one second and a day. There is no automatic resubmission. Model discovery and inference have separate pauses. This state lasts for the current service process. Follow your provider's terms and any longer wait it requests. These controls cannot guarantee account access, prevent suspension or enforce a spending cap.

## Commands for everyday work

| Command | What happens |
| --- | --- |
| `/undo` and `/redo` | Review or reverse built-in writes and edits. An independent file change blocks replay. |
| `/compact` | Build a short local digest for future turns without an extra model call. The original transcript stays on disk. |
| `/voice` in a session | Insert a draft from a local transcription program. Review and submit it yourself. |
| `/context` in a session | Reports the last turn, estimated remaining context if the model supplies a limit, and session token totals. No model request. |
| `/subagent Compare two cache designs` | Two independent requests produce a plan and a risk review. |
| `/swarm Plan the migration` | Three concurrent requests produce a plan, a risk review and tests. Results appear as they finish. |
| `agentxcode session export SESSION_ID --markdown > conversation.md` | Writes user and assistant text without tool, shell or reasoning records. Review the text before sharing. |
| `agentxcode debug paths` | Shows the active local profile and the Rust session directory. |

Each worker request can be billed separately. Workers only receive the task text and their role. They cannot run tools, inspect your checkout or inherit the prior conversation. The service limits concurrent workers to three. Multi-request turns can count repeated input more than once in `/context`.

The default command reuses a local service. Run `agentxcode service stop` to release its memory. With `--standalone`, closing the terminal stops the service. On one Linux x64 host, standalone startup to the banner fell from 479 ms to 76 ms and combined resident memory fell from 323 MiB to 49 MiB versus 5.0.0. Both figures are medians of 11 runs without a model. See [startup and memory measurements](FORK.md#linux-startup-measurements).

## Local tools and controls

Restart the service after changing its environment, or launch `agentxcode --standalone`. Only enable programs you trust. Local programs run with your OS permissions and can access files outside the project. Restricting inherited environment variables does not sandbox a program.

| To use | Set up |
| --- | --- |
| Automatic compaction | Set `AGENTXCODE_AUTO_COMPACT_BYTES=65536`. The minimum threshold is 16 KiB. The digest uses selected excerpts and may omit details. |
| Voice drafts | Set `AGENTXCODE_VOICE_COMMAND` to an absolute executable path. The program records and transcribes locally if configured to do so, and must print UTF-8 text within 60 seconds. No recorder or model is bundled. |
| Direct commands | Set `AGENTXCODE_ALLOW_JOBS=1`, then enter shell mode with `!` and type a command such as `git status`. Use a single program and arguments. The service tracks up to eight concurrent jobs, retains up to 64 KiB per job and supports cancellation of the direct child. |
| Session terminal | Set `AGENTXCODE_TERMINAL=1`, then use `/terminal` in a session on Unix. A pane survives reconnects until the service stops or the pane closes. Replay is limited to 128 KiB per pane. |
| Model-requested shell | Set `AGENTXCODE_ALLOW_SHELL=1` and approve individual operations in Build. This is separate from user commands. |

**Undo scope.** Private session files retain up to 256 edits or 8 MiB of before/after content. Keep backups. Changes by external programs, including shell commands and MCP tools, are outside the journal. Snapshot data is excluded from conversation exports. Local transcripts and snapshots may contain sensitive content.

### Local MCP tools

Place an entry like this in `~/.config/agentxcode/agentxcode.json`. Replace the path with a trusted executable. Discovery starts the program and reads its tool list. Each model-requested tool call needs approval. Only trusted user settings can register a server. Remote OAuth, resources and remote MCP transports remain unavailable.

```json
{
  "mcp": {
    "servers": {
      "docs": { "type": "local", "enabled": true, "command": ["/absolute/path/to/docs-server"] }
    }
  }
}
```

### Local command plugins

For a command called `/ext-review`, put `{"enabled":true,"description":"Review a topic","command":["/absolute/path/to/reviewer"]}` in `~/.config/agentxcode/server-plugins/review.json`. Running `/ext-review startup` passes one JSON line, `{"version":1,"command":"ext-review","text":"startup"}`, to the program's standard input. It has ten seconds to print a JSON object such as `{"prompt":"Review startup performance"}`. The returned prompt goes to the selected model in Plan mode and can incur charges. The program receives the command arguments without the chat transcript or provider environment.

General third-party OAuth, upstream JavaScript server hooks, Windows terminal panes and some upstream service commands are still unsupported. [See the detailed coverage report](FORK.md#native-service-in-52).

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

**Existing users** can copy selected, trusted settings into the new filenames. Older versions could write to `opencode.json` via `mcp add`. This version leaves those files in place. Review previous changes using your own Git history or backups. To transfer a 5.0 session, use `agentxcode session export SESSION_ID > conversation.json` in 5.0 and `agentxcode session import conversation.json` in the new version. The Rust backend leaves the prior SQLite store alone. Reconnect providers.

Credentials are private local JSON files, unencrypted at rest. Keep the profile and conversation exports private. Never share `agentxcode auth export` output. Credential filters can miss secrets. Remote providers receive the context, attachments and tool results you send.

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
