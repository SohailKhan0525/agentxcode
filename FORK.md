# AgentXCode fork and removal report

## Starting point

The first fork commit has [OpenCode v2.6.7](https://github.com/anomalyco/opencode/commit/e78283a2217c8c7501c5b45a4687ab1781f8e8c2) as its direct parent. The upstream Git tree is `e1b53ec9f59e541df67f29b0cfd8d4e479f5308e`. The initial import matched all 18,237 upstream files. The existing GitHub repository keeps its own identity. This is a Git history fork inside that repository. The previous AgentXCode codebase remains available at [v4.2.0](https://github.com/SohailKhan0525/agentxcode/tree/v4.2.0). Its packaging and earlier custom TUI were never merged into this branch. After `dev` became the default, the [branch cleanup](https://github.com/SohailKhan0525/agentxcode/actions/runs/51975772718) verified that `main` still matched the release tag and deleted that one branch.

## Audit files

- [Removed models](fork/removed-models.tsv) lists every removed provider ID, model ID, type, display name and upstream status. A dash marks a field missing in the source or inapplicable to that row. The final section records the SDK protocol for each excluded SDK model.
- [Changed files](fork/changes.tsv) lists every deleted, edited, moved and added source, test, build and workflow file, plus the main README. It excludes this report and its two indexes. Counts use Git's line-based diff, so a single-line JSON catalog counts as one changed line.
- [Full upstream comparison](https://github.com/SohailKhan0525/agentxcode/compare/e78283a2217c8c7501c5b45a4687ab1781f8e8c2...dev) shows the actual code. For large files GitHub may omit the inline diff. The Git commands below work without that display limit.

## Model catalog

Only the two provider objects below were dropped from `packages/core/src/models-dev/snapshot.txt`. The count includes retired and beta entries.

| Provider key | Chat | Decision | Embedding | Image | Video | Speech | Transcription | Realtime | Total |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `opencode` | 164 | 7 | 12 | 7 | 11 | 6 | 7 | 2 | 216 |
| `opencode-go` | 53 | 5 | 3 | 0 | 0 | 0 | 0 | 0 | 61 |

The 277 routes include 90 deprecated entries and two beta entries. One underlying model may be offered by several providers. The legacy alias `opencode-zen` is filtered too. It had no separate object in this snapshot.

The original 336 provider objects and 11,944 model entries became **334 provider objects and 11,667 entries**. Serializing the original after deleting those two keys reproduced the committed file byte for byte. Its SHA-256 is `7a77bedbd20df7f3b6f323121c0eadab2a37530c37182513d82169890bca53ba`.

For example, the retained snapshot has 470 Kilo, 663 OpenRouter, 73 OpenAI, 57 Google, 18 Anthropic and three LM Studio entries. Direct providers, independent gateways and user-defined local endpoints remain. A catalog entry may require credentials or additional configuration, may be deprecated, or may be unavailable in a particular account. The runtime also generates variants, so live picker counts can differ.

## Removed SDK and inference connections

1. Both SDKs lost the dedicated OpenCode provider and its provider catalog. The two identical SDK catalogs contained 165 IDs each. This is one shared set of 165 entries and overlaps the application catalog. It should not be added to the 277.
2. Those SDK entries used 80 chat-completions, 28 messages, 41 responses, five generate-content, ten interactions and one mistral-chat route. Shared protocol implementations and their independent provider support remain.
3. Removed the Rust `opencode` provider feature, its module, registration and feature gates. Removed the TypeScript provider export and its decisions, speech and transcriptions entry points. Updated generated package loaders, examples, recording cost tools and type tests. Removed the `jeff-asr` timestamp exception. Word and segment timestamps are still tested with a compatible transcription model.
4. Removed the SDK's `OPENCODE_API_KEY` mapping and its OpenCode-specific header choices, including `x-api-key` and `x-goog-api-key`. Other providers retain their own authentication and header handling.
5. Removed the seven adapter bases below from `https://opencode.ai/inference/`.

| Former suffix | What it handled |
| --- | --- |
| `openai/v1` | OpenAI-compatible requests |
| `anthropic/v1` | Anthropic messages |
| `google/v1beta` | Google generation and interactions |
| `xai/v1` | xAI requests |
| `minimax` | MiniMax video |
| `byteplus/api/v3` | Seedance video |
| `systemone/v1` | System One requests |

## Removed service behavior in the original fork

The following details cover the 5.0 workspace and its TypeScript provider implementation. The [Rust preview](#rust-preview) has its own provider paths and credential store.

- **Catalog loading** — The client no longer depends on `models.opencode.ai`. The local service reads the bundled catalog by default. Setting `OPENCODE_MODELS_URL` to a trusted catalog enables refresh. The disable flag also prevents forced refresh. The maintenance script can still fetch public metadata from `models.dev` when explicitly run. Cached, configured and refreshed provider lists are filtered again.
- **Provider registration** — Removed automatic registration of the OpenCode Console provider, device login, service-account setup, token exchange and hosted model configuration. Removed the gateway and Bifrost Zen alias mappings, the hosted default and small-model preferences, request-specific gateway headers, encoding rules, variant special cases and the Go promotion in model errors. The local policy plugin remains guarded.
- **Discovery and credentials** — The service rejects model endpoints on `opencode.ai` and its subdomains before discovery by OpenRouter, Ollama, LM Studio, custom gateways, Bifrost, Kong, LiteLLM, Modal and Portkey. A rejected Portkey target cannot fall through to its public cloud for discovery. Stubbed HTTP tests check that saved and configured keys generate no request in the OpenRouter, Ollama, custom gateway and Portkey cases.
- **Provider display names** — OpenRouter, Kilo, NVIDIA, ZenMux, Cerebras and LLM Gateway now receive AgentXCode attribution where the original client identified itself. The application link in those headers points to this repository. User overrides keep the upstream precedence rules.
- **Voice** — Removed automatic fallback from an unconnected OpenAI realtime engine to Console credentials and Console-hosted realtime model discovery. A configured provider supplies its own credentials. Local and custom realtime transports remain.
- **Billing** — Removed automatic loading of hosted usage limits, balance and renewal actions, quota reset promotions, subscription offers, plan-specific error cards and Go upsell artwork. The old usage API responds without hosted account information. The Rust `/usage` dialog can display budgets a compatible service supplies and otherwise reports that limits are unavailable. The separate TypeScript view shows session totals.
- **Model selection** — Removed the two gateways and their alias from connection and model choices, native and mini selection, fallback selection and restored preferences. The CLI rejects those hosted model selectors. No credentials, sessions or model files on users' machines were deleted. A disconnected terminal can open `/connect` from `/models`.
- **Data and icons** — Removed default dashboard downloads of the hosted catalog, price list, labs and Zen model listing. Dashboard metadata now requires `AGENTXCODE_CATALOG_URL`. The UI build uses the existing provider icons unless given a catalog URL. Historical report parsing remains.

## All 22 deleted files

The paths in this table are relative to the italicized directory. [The exact paths and line counts](fork/changes.tsv) also include every partial deletion inside retained files.

| Directory | Deleted files | Count |
| --- | --- | ---: |
| *packages/ai-rs/crates/opencode-ai* | `catalog/opencode.json`, `src/providers/opencode.rs` | 2 |
| *packages/ai/src/providers* | `catalog/opencode.json`, `opencode.ts`, `opencode/decisions.ts`, `opencode/speech.ts`, `opencode/transcriptions.ts` | 5 |
| *packages/ai/test/fixtures/recordings/opencode* | `answers-over-chat-completions.json`, `answers-over-generate-content.json`, `answers-over-interactions.json`, `answers-over-messages.json`, `answers-over-responses.json` | 5 |
| *packages/ai/test/fixtures/recordings/opencode-decision* | `decides-choice-score-and-predicate-questions.json` | 1 |
| *packages/ai/test/provider* | `opencode.recorded.test.ts`, `opencode.test.ts` | 2 |
| *packages/cli-rs/crates/tui/src/dialogs* | `go_upsell.rs`, `go_upsell_art.rs` | 2 |
| *packages/cli-rs/parity/deviations* | `DLG07-go-upsell-art.md` | 1 |
| *packages/tui/src/component* | `dialog-go-upsell.tsx`, `dialog-model-free.tsx`, `go-upsell-art.ts` | 3 |
| *packages/tui/test/component* | `go-upsell-art.test.tsx` | 1 |

Removed test cases tied to Console device authentication, hosted inference, plan billing, redirect actions and upsell playback. Added or adapted checks for the independent providers, preserved protocols, hosted-route rejection, model discovery, non-hosted voice, responsive branding, service selection and offline operation. Historical recordings and scenarios for unrelated behavior remain.

## Original 5.0 changes and boundaries

- **Native terminal** — The default command now runs upstream's Rust CLI and OpenTUI renderer as `agentxcode`. The ASCII AGENTXCODE wordmark uses a wide layout, a stacked mobile layout or compact text. On very short terminals the prompt takes priority. Titles, prompts, help, theme labels, notifications, recovery messages and exit text use the new branding. Spinner layout reuses its width measurement. Unchanged shimmer colors preserve animation timing.
- **Local service** — The Rust binary starts a matching companion. The source launcher uses Bun in its lower-memory mode with automatic dependency installation, project Bun configuration and automatic dotenv loading disabled for that launch. The checked-out service and some plugin runtimes are still TypeScript. The existing Bun and Cargo workspaces remain. No claim of a complete Rust port or measured speedup is made.
- **Compatibility** — Upstream slash commands, shortcuts, project config names, SDK names, internal crate names, environment variables, storage formats and plugin identifiers remain. The default XDG folders now end in `agentxcode`. Explicit configuration overrides still work. In the npm distribution the upgrade command explains how to update both executables together. The bundled companion disables the upstream updater. Source builds retain the repository-specific upgrade code.
- **Automation** — All 28 upstream workflow files were moved unchanged to [an inactive directory](.github/upstream-workflows). They include upstream deployment, publishing, bots and CI. The temporary history import, branch retirement and terminal capture workflows were removed after use. The fork has its own [checks](.github/workflows/agentxcode.yml), [native builds](.github/workflows/native-release.yml), [service builds](.github/workflows/server-release.yml) and [package release workflow](.github/workflows/ci.yml). Ordinary development pushes cannot trigger publication.
- **Kept in source** — The desktop and web projects, unrelated infrastructure, plugins, permission checks, terminal tools, non-model integrations, upstream notices, translated documentation and license remain. Some historic names are part of API contracts or fixtures. The remaining Console module contains non-model hooks for workspace policy, watches, search and artifacts. It is no longer registered automatically with the removed provider. These hooks therefore do not activate through that login.
- **Network scope** — Remote providers, plugins, tools and explicit custom endpoints can still access the network. The provider filter applies to known IDs and model endpoints on `opencode.ai` and its subdomains. It is not a firewall against proxies or arbitrary plugin code. No provider account, subscription or cloud resource was modified.

## Version 5.0 distribution

The npm package installs a Rust client next to a matching self-contained Bun service for each supported target. The source of the npm launcher, including the hash check and rollback behavior, is under [release/npm](release/npm). Each compressed executable has its own SHA-256 pin generated from the corresponding build. A successful installation needs both executables. The package uses the operating system and CPU reported by Node. The GitHub release contains client license notices and the same compressed files as the installer uses.

The two language runtimes and the bundled model metadata account for much of the footprint. The CLI no longer requires a running model server to browse available integrations. For actual inference, users still need to connect their chosen provider or supply a local endpoint.

## Rust preview in 5.1

The [native service](packages/cli-rs/crates/backend/src) replaces the bundled TypeScript server in the **5.1.0** package. The existing Rust CLI and TUI continue to use the OpenTUI renderer. The npm installer, launcher, development tooling, optional plugin host and the rest of the upstream workspace still contain non-Rust code. The 5.0 package stays available separately.

### What changed in 5.1

| Area | Removed or replaced | What remains |
| --- | --- | --- |
| Runtime | Removed the bundled Bun executable and TypeScript service from the preview package | Two matching native executables. The service listens on authenticated IPv4 loopback, streams replies and saves sessions locally. |
| Models | No further removals from the checked-in catalog | Only chat models supported by the four implemented adapters are candidates. Keys, model access and provider behavior still matter. No bundled weights. |
| Sign-in | Removed the hardcoded browser and device client registration from the older OpenAI plugin. Changed the upstream sign-in label, wordmark and callback text. | New ChatGPT registrations request the name **AGENTX CODE**. Existing browser grants keep their previously authorized identity. The [Rust implementation](packages/cli-rs/crates/backend/src/chatgpt.rs) uses a per-profile host ID, a random local callback port, PKCE, nonce and state checks, signature validation and a protected credential file. ChatGPT plan inference uses the account model list and the public Responses endpoint. API-key connections are separate. |
| Saved work | Replaced shared project filenames and inherited OpenCode settings overrides. Removed fallback to the OpenCode server binary override. | `agentxcode.json`, `agentxcode.jsonc` and `.agentxcode/`. Global files use XDG roots with an `agentxcode` subdirectory. Only AgentXCode's own config directory can supply legacy global filenames. Shared `.agents/skills`, SDK names and internal protocol identifiers remain. |
| Sessions | No automatic SQLite conversion. Credentials and pending approvals are excluded from session migration. | Private JSON files under `rust-sessions/`, a streaming writer, and a metadata-only reader for the session list. JSON supports transfer. Markdown provides a readable transcript. |
| Permissions | Removed implicit tool execution from the preview's worker requests | Each regular file operation needs approval. The optional shell requires opt-in and approval and runs with OS permissions. Worker commands use two or three independent text-only requests with a three-worker concurrency limit. |
| Platform packaging | Replaced the desktop-only download map | Added Android ARM64 and x86_64. Versions 5.1 and 5.2 used a statically linked Linux client, Android NDK server and direct native launcher. The npm installer checks all downloads against the bundled hashes. |

Windows can use a short name and a long name for the same working directory. The Rust backend resolves those paths before identifying the project so that a later session listing can find a saved run.

The previous installation's settings, credentials and sessions remain on disk. No automatic cleanup, rewriting of previous project files or revocation of old browser grants occurs. A custom profile that redirects to OpenCode storage may be refused. [The isolation regression test](release/isolation.py) exercises default HOME, XDG overrides, credentials, terminal sessions, service registrations, linked files and MCP configuration writes in disposable profiles.

### Requests from CLI users

- [OpenCode #33324](https://github.com/anomalyco/opencode/issues/33324) and [Codex #36786](https://github.com/openai/codex/issues/36786) describe the need for clearer context and token counts. `/context` in an active session shows the latest turn, estimated remaining space when available, and input/output totals. The estimate can include repeated input from tool calls or workers.
- [Gemini CLI #22290](https://github.com/google-gemini/gemini-cli/issues/22290) discusses exporting readable sessions. `agentxcode session export SESSION_ID --markdown` keeps user and assistant text, including code blocks. It omits separate reasoning, tool and attachment records. Messages themselves can contain private information. Use `--sanitize` for diagnostics and review any text before sharing.

### Feature coverage in 5.1

The preview supports local and direct provider configuration, ChatGPT browser registration, API keys, streaming, session history and transfers, approved project tools, Plan and Build, Markdown skills and commands, and the worker commands. It does not implement the full upstream service. MCP configuration edits are separate from server execution. Third-party server plugins, general OAuth and device login, persistent terminals, long-running jobs, voice, full compaction, file rollback and some delegated CLI commands remain incomplete. Worker results stay in the current transcript. Workers are text-only and cannot independently edit projects. The older service's source remains available for compatibility work.

## Rust token counts, completed replies and credentials in 5.6

The [Rust service and terminal](https://github.com/SohailKhan0525/agentxcode/commit/764e37dc5b7a9c923d4eef0b5722f20250100d2b) count usage per model request. The [usage meter](packages/cli-rs/crates/backend/src/inference/usage.rs) handles Chat Completions, Responses, Messages and Gemini. It combines partial reports, counts repeated snapshots once, and keeps cache and reasoning tokens separate from ordinary input and output. Each tool round and worker contributes its own counts. For a provider that gives only a total, the UI keeps the figure under **unclassified**. Session data from earlier releases cannot supply missing counts.

- [Stream tests](release/streams.py) cover repeated empty stop events, late usage and a broken connection after a confirmed text completion. A provider error, length limit, incomplete frame or unfinished tool request still fails. A later successful prompt in a queue has its own outcome.
- [Usage tests](release/usage.py) save eight 50-token requests and one 17-token total-only request across six sessions. They check the 417-token total on the service and again with fresh CLI processes. The service also records reported usage on a failed generation. The tests use local fixtures and require no subscriptions.
- [Credential tests](release/keys.py) exercise outgoing prompt checks, redaction of echoed keys across chunks, saved transcripts and subsequent turns. The filter checks known credentials of eight bytes or more. File checks reject links, and Unix credential files must be private and owned by the current user. Raw failure chains no longer go into CLI logs. Stored keys remain unencrypted. Review the [limits](release/npm/README.md#credential-protection).
- [Temporary Pair access](release/pair.py) now permits status, active session listing, waiting and interruption only. It no longer permits credential export, starting model requests, approving tools or editing settings. The owner retains those operations. Browser pairing stays read-only.

I replayed the same local provider responses against the Linux x64 servers from 5.5.0 and the 5.6.0 build. Both versions displayed the completed text in the first three cases. The installed CLI changed from exit code 1 to 0 on all three. Truncation and a provider error still returned exit code 1. Each test used a single model request.

| Fixture | 5.5.0 | 5.6.0 |
| --- | ---: | ---: |
| Clean text stop followed by an early transport close | Failed | Succeeded |
| Repeated empty stop with usage | Failed | Succeeded |
| Responses completion followed by usage | Failed | Succeeded |
| Truncated answer or explicit provider error | Failed | Failed |
| Messages with cache reads and writes, 50 tokens | 30 | 50 |
| Gemini with thought and tool tokens, 50 tokens | 39 | 50 |
| Responses with cache and reasoning, 50 tokens | 50 | 50 |

No providers, models, saved sessions or documentation were removed in 5.6. The [change list](fork/changes.tsv) tracks the cumulative differences from the upstream checkout.

### Measuring Rust source

GitHub Linguist 9.8.2 counted **63,597,675 Rust bytes out of 111,075,887 detected source bytes (57.26%)** at `764e37dc`. At `a4ba0036` it counted 63,552,792 of 138,158,627 bytes (46.00%). The release adds 44,883 net Rust bytes. Most of the percentage change comes from identifying 1,969 MDX guides and translations under `services/site/src/docs/` as documentation in [.gitattributes](.gitattributes). All 27,147,018 bytes of those guides remain available. Including those guides as before gives 46.01% Rust. No executable code was reclassified. The percentage measures file size and says nothing about how much time the program runs Rust or how many features have been ported.

Reproduce the repository calculation from a checkout with both revisions in its history.

```sh
github-linguist --rev a4ba0036 --json
github-linguist --rev 764e37dc --json
```

The smaller CLI workspace and npm package measure **14,736,049 Rust bytes in 17,281,642 source bytes (85.27%)** with the [source extension count](#rust-scope). This count includes generated files and tests. OpenTUI, the npm installer, the Windows launcher, the SDKs and the site still include other languages.

## Rust service routes in 5.5

Three dialogs in the terminal had no corresponding implementation in the native service. Pair displayed a generic server information error when issuing the code failed. This release adds the following handlers without deleting sessions, models, providers or Git branches.

| Area | Added behavior | Boundaries |
| --- | --- | --- |
| [Automations](packages/cli-rs/crates/backend/src/automation.rs) | List, create, read, change, pause, resume, manually dispatch and delete timers under `/api/experimental/automation`. The `/automation` terminal command creates a paused draft. | One-time, interval and numeric cron triggers. The service must be running. Prompts use session history and may incur provider charges. No unattended shell, tools, code or event watchers. |
| [Worktrees](packages/cli-rs/crates/backend/src/worktree.rs) | List, refresh, create and remove local Git checkouts under `/api/worktree`. Move eligible sessions inside one project and recover a missing checkout. | Detached checkouts, local refs and AgentXCode-owned storage. No checkout hooks, credential helpers, remotes or projects requiring executable filters. |
| [Git review](packages/cli-rs/crates/backend/src/vcs.rs) | Branch lookup, base selection, status, working, branch and committed diffs, and bounded image previews. | Private paths and linked files are excluded from previews. Oversized comparisons require Git. |
| [Pair](packages/cli-rs/crates/backend/src/pair.rs) | `POST /api/pair` issues a one-use link. Browser redemption displays local status. A compatible local API client can obtain service access. | Loopback only, five minutes to redeem and up to one hour for a client session. Restarting the service clears both. No cross-device pairing, public listener or remote dashboard. |

The local scheduler saves prompts in `rust-automations.json` in the AgentXCode data directory. It binds the destination to the selected session, provider, model and connection. The private file contains prompt text in cleartext. Each timer slot is claimed before dispatch. If delivery fails, the schedule pauses for review. A provider error after acceptance appears in the session. The timer records dispatch separately from the model's result.

Release checks exercise [a local model fixture](release/automation.py), [a disposable Git repository](release/projects.py), [one-use links and replay rejection](release/pair.py) and [40-column terminal dialogs](release/termux/smoke.py). No paid provider credentials are required.

The same file-extension count used in 5.4 gives **14,691,166 Rust bytes out of 17,236,759 source bytes (85.23%)** under `packages/cli-rs` and `release/npm` at [the 5.5 server commit](https://github.com/SohailKhan0525/agentxcode/commit/b690101dc5cbfc7d4beac69f840546fc14f26e93). This percentage describes the native workspace and installer only. The rest of the repository includes the upstream site, applications, SDKs and documentation.

## Variants, startup and provider limits in 5.4

### What changed

- Replaced the hash-letter banner with a theme-colored ASCII wordmark. The full layout fits a 64×16 terminal and the stacked layout fits 32×21. Smaller terminals get a short name or more room for the prompt. The Rust painter shares one animation clock across the letters. It stops after 720 ms. Turning off animations skips the sweep. Reopening the home screen does not restart it.
- Kept the 500 ms threshold for displaying a slow session lookup. Reduced the minimum visible time from three seconds to 125 ms. With motion disabled the indicator disappears as soon as the lookup finishes.
- Removed the Node.js startup step from installed Linux and macOS commands. These now follow Termux and start the verified Rust binary directly. npm still runs a JavaScript installer. The Windows launcher and the fallback for linked development checkouts remain.
- Restored the picker when a model already has a saved variant. The terminal and noninteractive commands accept `provider/model#variant`. Run `agentxcode models --variants` to see choices. In the terminal use `/variant`, Ctrl+T or `/variant default`. A removed selection blocks sending until you choose again. A startup prompt for an invalid selection stays in the editor.
- Added `/modelinfo` for a local check without inference. Requests carry the API model ID and requested variant as sanitized metadata. Internal routing, subscription tier and the concrete effort chosen by a provider default are unknown. An answer about the model can still be inaccurate.
- Retained the account model filter. The ChatGPT plan cache now keeps the signed-in account's advertised reasoning levels. API-key connections prefer advertised capabilities and may use the catalog or explicit configuration if a listing only provides IDs. They cannot verify every account restriction. Recognized variant IDs never inject arbitrary headers or request bodies.
- Added local low, medium and high budget presets of 1,024, 2,048 and 4,096 tokens for supported direct Gemini 2.5 Pro, Flash, Flash-Lite and Claude Haiku 4.5 entries. The service checks capability limits and endpoint identity before using these presets.
- Added a service-wide limit of three simultaneous model streams. `AGENTXCODE_MAX_PARALLEL_REQUESTS` can lower it to one or two. A provider's 429 or 503 with retry guidance pauses new attempts on the affected connection. A 429 without a delay pauses for 60 seconds. The service keeps discovery and inference pauses separately in memory and never resends a throttled prompt automatically. Provider rules and spending limits still apply.
- Removed no providers, model IDs, sessions or settings in 5.4. Existing OpenCode files remain separate. The historical removals below still apply.

### Rust scope

The terminal, session service, animation, model selection and provider requests run in Rust with the OpenTUI renderer. The CLI workspace and npm directory together contain **14,598,923 Rust bytes out of 17,144,516 source bytes (85.15%)** at the [native build commit](https://github.com/SohailKhan0525/agentxcode/commit/f7707b174e36c3633d90200267254261e2ce90c1). This includes tests, generated source, build scripts and plugin examples. It measures source size, not CPU time, binary composition or the percentage of features ported. Reproduce from the release checkout with Git and awk.

```sh
git ls-tree -lr HEAD -- packages/cli-rs release/npm |
  awk '$5 ~ /\.(rs|ts|tsx|js|mjs|sh|ps1|scm|luau)$/ {total+=$4; if ($5~/\.rs$/) rust+=$4}
       END {print rust,total,100*rust/total}'
```

The [repository language totals](https://api.github.com/repos/SohailKhan0525/agentxcode/languages) have a different scope. They include the upstream site, MDX documentation, desktop app, SDKs and other packages. During this release GitHub reported about 46% Rust overall and about 57% after excluding MDX pages from the calculation. All those pages remain in the repository.

## Termux and credential protection in 5.3

- Replaced the static Linux client on Android. The 5.2 ARM64 release had ELF type 2 and no interpreter. Termux installations that pass the executable to Android's linker could fail even on `--version`. The new Android NDK targets are PIE binaries with `/system/bin/linker64`. The Android client uses the pinned OpenTUI renderer with Android bindings. Desktop targets keep their existing renderer.
- Added checks for both downloaded executables before installation. [Android regression tests](release/termux/smoke.py) now start the client directly and through the system linker, including local server discovery. The [Termux check](release/termux/check-termux.sh) exercises the npm installation in the app. [Android 14 x86_64 passed both launch paths](https://github.com/SohailKhan0525/agentxcode/actions/runs/52006086151). ARM64 checks covered both ELF files, page alignment and the installer. Physical devices were unavailable.
- Added an offline, read-only [doctor report](packages/cli-rs/crates/backend/src/doctor.rs) and [automatic credential checks](packages/cli-rs/crates/backend/src/inference/privacy.rs). Removed unrestricted command arguments from CLI startup and failure log fields. See the [scope and limits](release/npm/README.md#check-your-setup).
- No providers, model IDs, settings or saved sessions were removed in this update. The earlier model discovery limits still apply. Provider requests may incur charges.

## Native service in 5.2

The 5.2.0 npm release moves the Rust client and backend to `latest`. The [5.1.0 preview](https://github.com/SohailKhan0525/agentxcode/releases/tag/v5.1.0) and [5.0.0](https://github.com/SohailKhan0525/agentxcode/releases/tag/v5.0.0) remain available by version. Version 5.2 adds no new catalog deletions. The same 334 provider records and 11,667 model records remain in source. Source counts do not imply usable account access.

### Model selection and credentials

[OpenCode #4576](https://github.com/anomalyco/opencode/issues/4576) asks how to identify models a key can use. [OpenCode #62910](https://github.com/anomalyco/opencode/issues/62910) describes an unavailable default breaking a session. These problems also apply to direct providers.

| Previous behavior or risk | Change in 5.2 | Boundary |
| --- | --- | --- |
| Showing every compatible catalog entry after connecting a key | [Authenticated discovery](packages/cli-rs/crates/backend/src/providers/discovery.rs) intersects the active provider response with supported chat IDs and configured limits. It supports OpenAI-style lists, Anthropic, Google generation models and OpenRouter's user list. | Up to 32 distinct discovery requests per refresh, four in parallel. Offline, malformed, expired and denied results fail closed. Keyless loopback entries and manually configured gateways can remain unverified. |
| Stale models when switching credentials | Credentials, endpoint and request headers identify each in-memory API list. A successful result lasts at most two minutes. Failed lookups back off for ten seconds. A refusal during inference updates the picker. | An [organization list](https://developers.openai.com/api/reference/resources/models/methods/list) can overstate a particular key's permissions. No probe spends credits to test inference. |
| Mixing plan and API billing | [ChatGPT](packages/cli-rs/crates/backend/src/plan.rs) has a separate account-bound cache and a fixed destination. Only the [account's visible plan models](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference) qualify. Without a selection the service prefers a connected plan, and a failed plan lookup requires explicit selection. | Check the displayed model before submitting. A selected API model is still billed by its provider. Credentials are local JSON, unencrypted at rest. |
| A saved key following a configured vendor URL to a different host | Destination overrides need explicit credentials. Project configuration cannot supply an alternate URL for a saved vendor key. HTTP redirects are disabled. | Explicit user configuration is trusted. Local programs can access files under your OS account. |
| A blocked ID entered with `-m` or retained from a session | Resolution checks provider access on the server. Queued turns recheck the selected connection. A failed configured default does not trigger provider substitution. | Model availability, rate limits and credits can change at any time. |

[CLI checks](release/smoke.mjs) use two keys with disjoint lists, a revoked key and a forbidden direct request. The [interactive picker check](release/access.py) handles an HTTP 403 after initial discovery and checks that the response body stays private. A separate fixture verifies the plan is preferred and an empty plan does not default to an available API key. [Sign-in tests](release/signin.py) check the registration request, callback state and declined consent. The fixtures use no live subscriptions or billable prompts.

### Local features and limits

| Added | Behavior and verification |
| --- | --- |
| Local compaction and undo | [History checks](release/history.py) cover a write, undo, service restart, independent edits, safe redo, transcript preservation and an unbilled local digest. The journal stores at most 256 edits or 8 MiB of snapshots. No rollback for external tools. |
| Local MCP tools and managed commands | [Tool checks](release/tools.py) cover explicit approval and rejection, user versus project settings, environment filtering, output limits and cancellation. Only trusted local stdio tools are supported. The direct child can be cancelled. Descendant processes can outlive it. |
| Unix terminal panes and command plugins | [TUI checks](release/permissions.py) type into a session pane after undo, redo and compaction. [Terminal checks](release/terminal.mjs) exercise replay, single-use connection tickets, reconnect and explicit global executable plugins. Programs run with OS permissions. Shell state lasts for the life of the pane in the service. |
| Voice drafts | [Interactive checks](release/workers.py) exercise the draft with a stand-in recorder, verify no model submission and test two- and three-worker commands. The user supplies the actual transcription program. |

This release does not port the full upstream JavaScript plugin system, remote MCP, all third-party OAuth and device flows or Windows terminal panes. Some upstream service commands still lack native equivalents. The installer and desktop entry point retain Node.js. No OpenCode-hosted inference or new cloud infrastructure was added.

## Verification on Linux for 5.0

The native Linux x86-64 debug client from [the build at b2cec66](https://github.com/SohailKhan0525/agentxcode/actions/runs/51974842771) was exercised in real pseudo-terminals. A fresh 80-column home opened the normal managed service. A 100-column home used the standalone service. In both cases typing `/models` without a connection opened the integration picker. A 40-column terminal with a placeholder OpenAI key showed the two-line wordmark and searchable provider models. Each session closed successfully, and the managed service accepted `service stop`.

Model discovery with the placeholder key returned 81 OpenAI choices and no excluded provider IDs. A separate end-to-end test ran the Rust client against a temporary local OpenAI-compatible server without a key, listed its model, sent a prompt and read back the expected streamed answer. The server used a scripted reply. No paid model request was made. These checks exercise startup, discovery, layout and input. They do not establish paid account access, native Android support, Windows or macOS behavior, or the result of every upstream parity test.

## Linux startup measurements

### AgentXCode 5.6.0 compared with 5.5.0

I ran the [standalone terminal benchmark](release/benchmark.py) on Linux x64 in a 95×27 terminal with isolated profiles. The test used the release binaries and made no model requests. Each batch had one warmup and 11 timed starts in the order 5.6, 5.5, 5.5, 5.6. The [raw samples](fork/startup-5.6.0.tsv) include the warmups. Each row below covers 22 measured starts. RSS sums the client and server 400 ms after the footer appears and can double-count shared pages.

| Version | Median banner | p90 banner | Median footer | Median RSS | p90 RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| 5.5.0 | 46.02 ms | 65.73 ms | 46.10 ms | 49.78 MiB | 50.22 MiB |
| 5.6.0 | 43.76 ms | 93.87 ms | 43.89 ms | 49.46 MiB | 49.96 MiB |

The median banner arrived 2.26 ms earlier and median RSS fell 0.32 MiB on this host. Slower launches took longer in 5.6.0, with the 90th percentile up 28.14 ms. The sample is small and startup times varied across batches. These results do not establish a consistent speedup or measure model response time.

### AgentXCode 5.5.0 compared with 5.4.0

I ran the [Linux terminal benchmark](release/benchmark.py) in a 95×27 pseudo-terminal on one Linux x64 host with isolated profiles and no provider calls. The installed clients and servers came from their release builds. I ran the versions in the order 5.5, 5.4, 5.4, 5.5 with one warmup and 11 measured launches per batch. The table combines 22 samples per version. RSS sums the processes visible at the footer and may double-count shared pages.

| Version | Median banner | p90 banner | Median footer | Median RSS | p90 RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| 5.4.0 | 29.37 ms | 51.06 ms | 29.66 ms | 49.24 MiB | 49.58 MiB |
| 5.5.0 | 28.38 ms | 36.96 ms | 28.52 ms | 49.55 MiB | 49.99 MiB |

The median banner appeared about 1 ms sooner and median startup RSS rose 0.31 MiB. Small timing differences can reflect host load. These samples measure an empty standalone terminal. Git operations, active schedules, device performance and inference latency require separate tests.

### AgentXCode 5.4.0 compared with 5.3.0

I tested the installed commands on one Linux x64 host using the [standalone terminal benchmark](release/benchmark.py) with a 95×27 pseudo-terminal, clean profiles and no model calls. The harness drains the terminal during animation and shutdown for both releases. Each batch had one warm-up and 11 measured launches, in the order 5.4, 5.3, 5.3, 5.4. The [raw startup samples](fork/startup-5.4.0.tsv) include the warm-ups. The table excludes them.

| Version | Median banner | p90 banner | Median version footer | Median combined RSS | p90 combined RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| 5.3.0 | 71.57 ms | 86.14 ms | 71.57 ms | 48.91 MiB | 49.48 MiB |
| 5.4.0 | 29.98 ms | 50.65 ms | 30.08 ms | 49.15 MiB | 49.70 MiB |

The new command cut median time to the banner by 41.59 ms (58%). Combined terminal and backend resident memory rose by 0.24 MiB in this run. RSS is a sample 400 ms after the footer and can count shared pages twice. The figures describe this host. They do not measure inference speed, battery use or a phone's startup time.

#### Short commands on the same host

The [Rust benchmark](https://github.com/SohailKhan0525/agentxcode/blob/v4.2.0/scripts/bench.rs) rotated through five clients for 11 timed runs per flag after one warm-up. I used both installed AgentXCode commands and the Linux x64 binaries from the named third-party releases, bypassing their package launchers. See the [raw flag samples](fork/flags-5.4.0.tsv). A version or help flag exercises a different path from an interactive session. Peak RSS in this table refers to the short command only.

| Client | Median version flag | Median help flag | Highest process RSS for either flag |
| --- | ---: | ---: | ---: |
| AgentXCode 5.4.0 | 5.96 ms | 5.52 ms | 10.54 MiB |
| AgentXCode 5.3.0 | 55.92 ms | 62.41 ms | 28.07 MiB |
| OpenCode 1.19.6 | 688.60 ms | 715.99 ms | 141.86 MiB |
| Codex 0.180.0 | 17.87 ms | 9.39 ms | 18.71 MiB |
| Kilo 7.11.3 | 1296.58 ms | 1296.26 ms | 187.28 MiB |

### AgentXCode 5.3.0 compared with 5.2.0

I measured the installed npm command on one Linux x64 host with [the standalone benchmark](release/benchmark.py). The 5.3.0 client and server came from the release builds. I used the published 5.2.0 package with its matching binaries. I ran four batches in the order 5.3, 5.2, 5.2, 5.3. Each batch had one warm-up and 11 measured launches. The memory sample includes the client and service. No inference request was made.

| Version | Median time to banner | p90 time to banner | Median combined RSS | p90 combined RSS |
| --- | ---: | ---: | ---: | ---: |
| 5.2.0 | 69.84 ms | 158.01 ms | 48.95 MiB | 49.54 MiB |
| 5.3.0 | 72.53 ms | 146.81 ms | 49.03 MiB | 49.51 MiB |

Median startup was 2.69 ms slower and median resident memory rose by 0.08 MiB. The p90 time fell by 11.20 ms. These differences are small relative to run-to-run variation. This test does not measure phone performance, model latency or power use.

### AgentXCode 5.2.0, 5.1.0 and 5.0.0

The [standalone benchmark](release/benchmark.py) opened each installed npm command in a 95 × 27 pseudo-terminal on the same Linux x64 host. Each version used an empty project and profile, one warm-up and 11 measured launches. Every launch started a fresh local server. No provider credentials, prompts or model weights were involved.

| Version | Median time to banner | p90 time to banner | Median combined RSS | p90 combined RSS |
| --- | ---: | ---: | ---: | ---: |
| 5.0.0 with Bun | 478.9 ms | 588.6 ms | 322.6 MiB | 324.1 MiB |
| 5.1.0 with Rust | 60.4 ms | 76.2 ms | 48.4 MiB | 48.7 MiB |
| 5.2.0 with Rust | 76.5 ms | 95.2 ms | 49.1 MiB | 49.6 MiB |

With the new features in 5.2, median startup took about 16 ms longer and combined RSS rose by roughly 0.7 MiB compared with 5.1 on this host. Against 5.0, the median time to the banner fell by 84% and combined RSS fell by 85%. Measurements used the same procedure in separate runs. The [raw 5.2 samples](fork/startup-5.2.0.tsv) came from a local npm install with the Linux x64 release binaries. Those two executables total about 129 MiB installed. A prior candidate, before the terminal control fix, measured 65.6 ms and 49.0 MiB. Timing varies between runs.

In 5.1 compared with 5.0, median time to the banner fell by **87%** and combined resident memory fell by **85%** in this test. The first 5.1.0 candidate measured 71.2 ms and 47.9 MiB. The table uses the rebuilt server with consistent project IDs across path aliases. The timer includes launcher startup and ends at the first ASCII banner. Memory sums the client and its child processes 400 ms after the version footer appeared. Shared pages can be counted twice. These figures do not measure peak memory, model latency or performance on other devices. The preview also has fewer backend features than 5.0.0.

The two 5.1.0 Linux executables totaled about 128 MiB installed and 30.2 MiB compressed. The npm command took a median 58.56 ms for `--version` and 54.93 ms for `--help` over 11 runs each. To repeat the interactive comparison, run `python3 release/benchmark.py /absolute/path/to/agentxcode` for each installed version on an otherwise idle Linux host.

### AgentXCode 5.0.0 in an earlier run

On the Linux x64 test host, the optimized npm installation showed the ASCII banner in a median **57 ms** with the local server running. The first managed launch in a new profile took 834 ms. A fresh standalone server per invocation took a median 548 ms on subsequent runs.

| Installed release | Median banner | p90 banner | Median resident memory 400 ms after the footer |
| --- | ---: | ---: | ---: |
| Reuse an existing service | 57 ms | 75 ms | 41 MiB for the client, excluding the running server |
| Start a standalone service | 548 ms | 836 ms | 311 MiB for both processes |

These results include the npm launcher. The test installed the Linux pair from the release builds into an empty global prefix using local files and the same checksum-verifying installer as the public package. Each mode used an empty project, a fresh profile, one warm-up and 11 timed runs on a 95 × 27 pseudo-terminal. The timer ended when the client wrote the ASCII banner. Seeing a banner does not guarantee the provider is ready. Resident memory sums Linux process sizes and can count shared pages more than once. The two compressed assets totaled about 117 MiB and the executables used about 359 MiB on disk. Results from one host are not a performance guarantee.

The npm entry point took 43.92 ms for `--version` and 44.71 ms for `--help` (11-run medians). These commands include Node startup and do not measure model response time.

### Earlier development build

Leaving the managed service running between sessions gave the quickest return to the prompt on the test host. Use `agentxcode service stop` after your last session to free its memory. With `--standalone`, closing the terminal also stops its companion.

These results use the [Linux x86-64 debug client at 5c423d8](https://github.com/SohailKhan0525/agentxcode/actions/runs/51977041787) with the local Bun 1.4.4 service and the new discovery guards. One warm-up was followed by 11 sequential launches in each mode. Each launch had a 95 × 27 pseudo-terminal in an empty project without credentials. Timings start before the fork and end when the ASCII banner and the server-ready indicator first appear in terminal output. They exclude the build, dependency installation, terminal painting and model inference.

| Launch mode | Median banner | Median server ready | Median resident memory |
| --- | ---: | ---: | ---: |
| Managed service already running | 968 ms | 984 ms | 74.7 MiB for the client and its children |
| New standalone service | 1,892 ms | 2,609 ms | 488.5 MiB for the client and its companion |

The memory sample sums resident sizes from Linux `/proc` 400 ms after the ready indicator. **The managed figure excludes the separate background server.** The standalone sum can double-count shared pages. Neither is a peak or a full-machine requirement. The first managed launch from a new profile took 4.82 seconds to display the banner and 5.71 seconds to show the ready indicator.

### Short commands across coding CLIs

The same [Rust benchmark program](https://github.com/SohailKhan0525/agentxcode/blob/v4.2.0/scripts/bench.rs) measured 11 runs of each command. The 5.2.0 row uses the installed npm release candidate, measured separately. The dev and 4.2.0 rows were measured together. The remaining rows are [earlier samples](https://github.com/SohailKhan0525/agentxcode/blob/v4.2.0/benchmarks/startup-4.2.0.tsv) from the same Linux workspace. The fork is a direct debug executable. Other entries used their installed launchers. Differences in build profile, launcher and host load limit direct comparisons. These short commands do not open the interactive terminal or measure model quality.

| Client | Median version flag | Median help flag | Highest process RSS for either flag |
| --- | ---: | ---: | ---: |
| AgentXCode 5.2.0, npm | 41.21 ms | 44.82 ms | 28.07 MiB |
| AgentXCode dev, debug | 7.58 ms | 11.40 ms | 28.09 MiB |
| AgentXCode 4.2.0, previous implementation | 1.53 ms | 1.53 ms | 1.84 MiB |
| OpenCode 2.6.7 | 112.50 ms | 113.46 ms | 85.38 MiB |
| Codex 0.180.0 | 53.56 ms | 51.07 ms | 29.44 MiB |
| Kilo 7.11.3 | 1,302.87 ms | 1,367.13 ms | 189.07 MiB |
| Gemini 0.74.1 | 2,138.95 ms | 2,223.79 ms | 189.91 MiB |
| Qwen 0.32.0 | 55.60 ms | 98.73 ms | 42.57 MiB |
| Cline 3.0.77 | 1,127.44 ms | 1,128.06 ms | 221.97 MiB |
| Continue 1.5.47 | 1,696.02 ms | 1,639.72 ms | 273.73 MiB |
| Pi 1.12.0 | 304.37 ms | 375.90 ms | 92.25 MiB |

In the 5.2 run, the installed 5.1.0 command took 44.81 ms for version and 48.22 ms for help, and the direct Codex 0.172.0-alpha.2 executable took 7.58 ms and 9.25 ms. The [flag samples](fork/flags-5.2.0.tsv) include the maximum process RSS for each invocation.

An earlier follow-up using the same Rust benchmark compared the installed 5.1.0 command (37.74 ms for version, 39.28 ms for help) with 5.0.0 (38.28 ms, 37.82 ms) and a direct Codex 0.172.0-alpha.2 executable (6.32 ms, 6.09 ms). The npm launcher adds overhead even when no server is started. Run-to-run variation and the distinction between direct and npm launches matter here.

The previous minimal client used considerably less memory and completed both flags faster in this run. The separate v5 measurements above include the production npm launcher and optimized executables.

## Reproduce the comparison

Run from a checkout with upstream history. These commands read Git objects and the working tree.

```sh
base=e78283a2217c8c7501c5b45a4687ab1781f8e8c2
git merge-base --is-ancestor "$base" HEAD
git diff --find-renames=100% --name-status "$base" HEAD
git diff --diff-filter=D --name-only "$base" HEAD
git diff "$base" HEAD -- packages/cli-rs packages/core/src/model-source.ts
git show "$base:packages/core/src/models-dev/snapshot.txt" | bun -e '
  const before = await Bun.stdin.json()
  delete before.opencode
  delete before["opencode-go"]
  const after = await Bun.file("packages/core/src/models-dev/snapshot.txt").text()
  if (JSON.stringify(before) !== after) throw new Error("unexpected catalog difference")
  console.log(Object.keys(before).length, Object.values(before).reduce((n, p) => n + Object.keys(p.models).length, 0))
'
```
