# AgentXCode 5.6.0

AgentXCode runs a Rust terminal interface and a Rust service on your machine. The OpenTUI terminal keeps the ASCII AGENTXCODE home screen, model picker, shortcuts and approval prompts. You can use a local model, a provider API key, or a separate ChatGPT plan connection.

The home screen adapts to narrow terminals. A short highlight runs once. You can disable animations in the command palette. Sessions that take a while to resume no longer have a three-second minimum loading screen.

## Install or update

Use Node.js 22 or newer. Before upgrading a 5.0 installation, export any conversations you want to carry over and run `agentxcode service stop`.

```sh
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode --version
agentxcode doctor
agentxcode --standalone
```

Check for **5.6.0**. The `latest` channel includes the Rust client and service. Both use the same `agentxcode` command as older releases. Versions 5.1 through 5.5 use the same native session format. If a previous service is running, stop it with the updated `agentxcode service stop` before starting a new session.

| Platform | CPU |
| --- | --- |
| Linux with glibc | x64, ARM64 |
| macOS 13 or newer | Intel, Apple silicon |
| Windows | x64 |
| Android with Termux | ARM64, x86_64 |

### Android

Install inside Termux and work under your Termux home directory. Keep the npm installation on the private app filesystem. Run these commands in Termux.

```sh
pkg update
pkg upgrade
pkg install nodejs-lts npm
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode --standalone
```

Upgrade the Termux packages together before installing Node.js. Older bootstraps can lack the OpenSSL library required by new Node.js releases.

**Recover from `unexpected e_type: 2` on 5.2.0.** Android's linker rejects the older Linux executable. You can upgrade even if the old CLI cannot start. The npm script warning is separate. With a version of npm that supports `--allow-scripts`, run the following in Termux.

```sh
npm install -g --allow-scripts=@agent-qofeno/agentx-cli @agent-qofeno/agentx-cli@latest
hash -r
agentxcode --version
agentxcode doctor
agentxcode --standalone
```

Version 5.6.0 targets Android 10 or later. Both native executables use Android's system linker. The installer checks the hashes, ELF format, CPU and interpreter of both before replacing an existing pair. Keep your settings and session files in place.

On Android, Linux and macOS the installed command starts the Rust client directly. Windows keeps its npm launcher. You can check your Node target with `node -p 'process.platform + "-" + process.arch'`. Android builds require `android-arm64` or `android-x64`. No 32-bit, Windows ARM64 or general-purpose musl Linux package is included. Windows builds are unsigned and macOS builds are not notarized.

### Check your setup

Run `agentxcode doctor` for a local report. Use `agentxcode doctor --json` for automation. Check the `status` and `warnings` fields. Findings alone leave the exit status at zero. The report checks settings, enabled programs and storage metadata without making model requests, printing credentials or changing permissions. It stops after 4,096 session entries. On Windows, review access control lists separately.

The Rust service checks prompts, queued work, attachments and outgoing tool and model data for exact matches to known provider credentials of at least eight bytes. A match blocks the operation locally. Remove the sensitive text and retry, or start a clean session if it is in earlier messages. This check cannot identify every secret, transformed values or text in image pixels. Credentials are stored unencrypted on disk. Never paste a real key as a test.

## Token accounting

Use `/context` inside a session for the last reported turn and cumulative usage. Use `/stats` for activity, `agentxcode stats --full` for per-model figures or `agentxcode stats --json` for the underlying counts.

A provider can report input that already includes cached tokens, or output that already includes reasoning. AgentXCode separates those parts before adding the categories. It tracks cache reads, cache writes, reasoning and provider-reported tool prompt tokens, and counts repeated snapshots once per model request. A multi-step tool turn, `/subagent` or `/swarm` can involve several separately billed requests. Each contributes its own usage.

A provider that reports only a total leaves the breakdown unknown. The difference is shown as **unclassified**. Chat Completions requests ask for final usage. If a compatible server explicitly rejects that option on the first request, the service can retry without it. A provider can omit usage, especially on interrupted streams. The client cannot reconstruct missing counts from old sessions or measure private provider operations. Check the provider's usage dashboard for billing.

## Credential protection

Use `/connect` for API keys. Keep your profile in a private user directory. On Unix the native credential file must be owned by the current user, private and free of links. AgentXCode rejects linked log files and omits raw failure details from CLI diagnostics. A changed vendor endpoint needs its own explicit credential.

The local guard checks for known credentials in outgoing data and masks exact matches in generated text and reasoning, including matches split across stream chunks. It covers stored keys, configured provider and model keys, and recognized sensitive headers. The exact-match filter skips values shorter than eight bytes to avoid blocking common local placeholders. It cannot reliably recognize transformed secrets or unknown keys.

Credentials are stored as **unencrypted local files**. Programs running as your user may still read them. Never paste credentials into prompts or commit them to a repository. Revoke and replace any key you have already exposed. Run `agentxcode doctor` to look for unsafe local settings.

## Automations, worktrees and pairing

If an older service is running, finish active work and run `agentxcode service stop` once after updating. Reopen `agentxcode` so the client and service both use 5.6.0. A stale service can still return an unknown endpoint or 404.

### Schedule a prompt

Choose a model and variant in the session you want to use. Type one of these commands in the terminal interface.

```text
/automation in 30m | Summarize the decisions in this conversation.
/automation every 1h | List the unresolved questions in this session.
/automation cron 0 9 * * 1-5 | Suggest a next step for each open issue we discussed.
```

You can also use `/automation at YYYY-MM-DDTHH:MM | prompt` with a future local time. These commands save **paused drafts**. Open `/automations`, review the schedule, then press **Space** to enable or pause it. **Ctrl+R** runs an active schedule now. **Ctrl+D** deletes it. An empty list is normal before you save a draft.

**Each enabled run can use paid model tokens or subscription credits.** The service sends a text prompt with session context. Scheduled turns cannot call tools or run shell commands. If you change the connection, model, variant or project, review and recreate the schedule. Check the session for the actual reply. A fired timer means the service accepted the prompt.

Timers run only while the local service is running. Standalone mode ends the service when you exit. Missed repetitions do not build up a queue. A past-due one-time prompt can run when you resume. Repeats must be at least a minute apart.

### Work in another checkout

Open a Git repository with at least one commit. Install Git first if needed (`pkg install git` in Termux). Open `/worktrees`, use **Ctrl+A** to name a checkout and submit your prompt. The home screen creates the checkout on the first prompt. Use **Ctrl+R** to refresh. Outside Git, the list is empty.

AgentXCode creates detached checkouts in `~/.agentxcode-worktrees/<projectID>/`. Create a branch to keep commits before removing a checkout. Only unlocked checkouts created by AgentXCode are eligible for deletion. Review uncommitted changes and ignored files before confirming. Fork a session with edit history before moving it.

### Pair on this device

Open `/pair` or run `agentxcode pair`. A private link works once for five minutes on the same device. Opening it directly in a browser consumes it and shows a read-only status snapshot. A compatible local API client can exchange it for up to one hour of monitoring, waiting for or interrupting active sessions. It cannot access stored credentials, session messages, files, approvals or paid model requests. Only give that access to a client you trust. Keep the link out of logs, screenshots and chat. Stop the service to invalidate links and sessions. Pairing does not expose a network listener to other devices.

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

## Connect and work

- Open `/connect`, choose OpenAI and **Continue with ChatGPT** for a new **AGENTX CODE** registration. Review the requested permissions in your browser. For a separate API account, choose **API key**. From a shell, the browser flow is `agentxcode auth login openai --method chatgpt`.
- Choose a model with `/models`. Models labeled **Using ChatGPT plan** use the signed-in plan or credits. [Manage ChatGPT usage](https://chatgpt.com/settings/usage). Other providers and OpenAI API keys have their own billing. AgentXCode supports one active ChatGPT sign-in per profile. Sign out before switching accounts.
- Use `/context` inside a conversation to check the last reported turn, approximate space left where the model publishes a limit, and session totals across all reported categories. This command runs locally. Repeated context in a multi-request turn can inflate the estimate.
- Try `/subagent Review this caching strategy…` for two independent perspectives, or `/swarm Design a safe database migration…` for three. **Each request may be billed separately.** Workers receive the text you type with the command. They have no tools, previous conversation or file attachments. The service runs up to three at once.
- Use `/sessions` to resume, `/help` for shortcuts and `agentxcode models` for model IDs. With no connected provider, the list can be empty. For an OpenAI-compatible server, use the [local endpoint example](https://github.com/SohailKhan0525/agentxcode/tree/dev#use-a-local-endpoint). Install and start the model separately.

Run `agentxcode` to reuse a local service between sessions. Use `agentxcode service stop` to release it. With `--standalone`, the service stops on exit. The service runs locally and connects to the model provider you choose. A remote model receives prompts, selected attachments and tool results.

## Model access and private data

The picker and direct requests use the active credential's provider listing. ChatGPT plan models stay separate from API models. With no selection or configuration, the backend prefers a connected plan. Check the selected model before sending. An explicit selection still applies. The service caches successful discovery for up to two minutes and removes denied models. It does not send billable test prompts to check access. Providers can still limit credits, quotas, individual keys or operations. Explicit local model IDs and opt-in manual gateway lists are unverified.

An empty authenticated list can mean discovery was denied or the provider is offline. Check the account, then run `agentxcode --standalone models`. Changing a vendor endpoint requires a separate explicit key. See [model access](https://github.com/SohailKhan0525/agentxcode/tree/dev#which-models-can-i-use) for configuration.

## New session controls

- `/undo` and `/redo` cover approved built-in edits. History is capped at 256 edits or 8 MiB. Independent edits block replay. Keep a backup.
- `/compact` reduces future context locally. `AGENTXCODE_AUTO_COMPACT_BYTES=65536` enables automatic compaction. Original messages and file snapshots can remain in local storage.
- `/voice` uses an executable you provide via `AGENTXCODE_VOICE_COMMAND`. Review the draft before sending.
- [Local tools](https://github.com/SohailKhan0525/agentxcode/tree/dev#local-tools-and-controls) include opt-in jobs, Unix terminal panes, local stdio MCP tools and executable command plugins. Enable trusted programs only. They run with your OS permissions.

## Separate storage and upgrades

Run `agentxcode debug paths` to see the resolved directories. AgentXCode appends `agentxcode` to each XDG root. With default roots, it saves settings in `~/.config/agentxcode/`, data in `~/.local/share/agentxcode/`, state in `~/.local/state/agentxcode/` and cache in `~/.cache/agentxcode/`. Sessions use `rust-sessions/` in the data directory. API keys use `native-credentials.json`. ChatGPT uses `chatgpt/account.json`. Keep these files private. Local credentials are unencrypted.

Use `agentxcode.json` or `agentxcode.jsonc` in the repository root or `.agentxcode/`. Use `AGENTXCODE_CONFIG_DIR` for a separate custom profile. AgentXCode ignores inherited OpenCode configuration and binary overrides. It skips project `opencode.json`, `opencode.jsonc` and `.opencode/`. Older global configuration names are read only inside AgentXCode's own settings folder. Review and copy desired settings manually. The old CLI could edit OpenCode project configuration with `mcp add`. This update leaves those existing files as it finds them.

Before switching from 5.0, run `agentxcode session export SESSION_ID > conversation.json` using the old version. Then install 5.6, reconnect and run `agentxcode session import conversation.json` in the desired project. The new backend leaves the old SQLite store in place. Keep transcripts private. To export readable text, use `agentxcode session export SESSION_ID --markdown > conversation.md`. Add `--sanitize` for a redacted diagnostic export. Only JSON can be imported.

## Limits and installation help

The service supports four streaming protocols, approved file operations, Markdown skills and project commands. OpenCode Zen and Go remain excluded. Remote MCP, general third-party OAuth, JavaScript server hooks and Windows terminal panes remain unavailable. Shell and MCP changes are outside undo history. The optional model shell requires `AGENTXCODE_ALLOW_SHELL=1` and approval. Credential filtering cannot catch every secret. Keep keys out of prompts and project files. Never share authentication exports.

The [installer](https://github.com/SohailKhan0525/agentxcode/blob/dev/release/npm/bin/install.js) downloads both executables from the [GitHub release](https://github.com/SohailKhan0525/agentxcode/releases/tag/v5.6.0) and verifies the SHA-256 hashes shipped in the npm tarball. It needs lifecycle scripts and GitHub access. If npm requires approval, allow this package's install script and reinstall. For offline installation, download the matching tarball and both platform `.br` files. Set `AGENTXCODE_ASSET_DIR` to their absolute directory and install the tarball with npm. No Rust toolchain or separate Bun installation is needed.

[Source](https://github.com/SohailKhan0525/agentxcode) · [Removal report and measurements](https://github.com/SohailKhan0525/agentxcode/blob/dev/FORK.md) · [Report a problem](https://github.com/SohailKhan0525/agentxcode/issues)
