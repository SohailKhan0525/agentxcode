# agentxcode

A Rust coding assistant for your terminal. Start with a local model or choose an external provider. Inspect files, plan work and review a unified diff before saving changes. The terminal, project tools and session storage run on your device.

## Install or upgrade

Use Node.js 22 or newer for npm. The package includes executables for Linux, macOS and Windows on x64 and ARM64, and Android through Termux on ARM64, ARMv7, x86-64 and x86.

```sh
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode --version
cd your-project
agentxcode
```

The command is `agentxcode`. In 4.1.0 the opening screen spells **AGENTXCODE** in responsive ASCII art. The native Rust TUI shows the active provider, model and mode. Press Ctrl+P or type `/` for commands. Use `/files`, `/grep TODO`, `/todo check the tests` and `/providers` offline.

The npm install hook links or copies the packaged executable. It downloads nothing. A normal install launches Rust directly. If your package manager disables scripts, the included Node launcher starts the same binary. To install without Node, run `cargo install --locked --path .` from the source tree.

**Android** · Use a current Termux terminal and store projects in its private home directory.

```sh
pkg update
pkg install nodejs-lts npm
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode doctor --json
agentxcode
```

Rotate for wider diffs. The Android executables run in Termux. No APK is required.

## Find a model

| In the terminal UI | What happens |
| --- | --- |
| `/providers` | Lists services and key variable names offline. |
| `/models` | In local mode, finds a compatible server or shows setup steps. With a named remote provider, shows its offline catalog. |
| `/models anthropic sonnet` | Searches a provider's built-in model IDs. Browsing keeps the current selection. |
| `/models openrouter deepseek --live` | Requests a current list, then filters it locally. |
| `/connect openai` then `/model gpt-5.4-mini` | Switches to a provider, then selects a model. |
| `/model gemini gemini-flash-latest` | Selects provider and model together. |
| `/connect local` | Returns to local mode. |
| `/setup` | Shows connection instructions. |

Model names above are examples. The offline snapshot includes 1,057 provider and model combinations across 25 services. Some services offer the same underlying model. A listing cannot guarantee current availability, chat support, account access or pricing. Use an exact model ID from your provider even if it is missing from the snapshot.

### On this device

Local mode is the default even if you have provider keys. To chat offline, run a trusted local server with downloaded model weights and an OpenAI-compatible Chat Completions API. For example, start Ollama, then run `ollama run qwen2.5-coder:7b` in a separate terminal if the model fits your device. The first run can download weights. Alternatively, load a model in LM Studio or start llama.cpp.

```sh
agentxcode models
agentxcode run "Explain how to write a regression test"
```

If you see **No local model server found**, start a server and load a model, or choose another provider. A connection refusal means the selected port was unavailable. Without a configured URL or local key, discovery checks loopback ports 11434, 1234 and 8080 in order. It requests IDs only and remembers the first nonempty list for that session. Use `agentxcode models local --live` for a strict check that exits with an error when unavailable.

To choose a server explicitly, use `/connect http://127.0.0.1:1234/v1`, then `/models`. With automatic selection, the first sorted ID without `embed` wins. For a fixed model or a server without listing support, set both the local API base and ID. In a POSIX shell run

```sh
AGENTXCODE_BASE_URL=http://127.0.0.1:1234/v1 AGENTXCODE_MODEL=local-model agentxcode
```

In PowerShell set `$env:AGENTXCODE_BASE_URL = 'http://127.0.0.1:1234/v1'` and `$env:AGENTXCODE_MODEL = 'local-model'` before launching. Substitute the actual model ID. The default base for a fixed model is `http://127.0.0.1:11434/v1`. The optional `AGENTXCODE_API_KEY` stays scoped to the configured local base.

### Use your own provider

Find the required variable with `agentxcode providers`. Set it privately in your environment before launching. **Never paste a key into chat, command arguments, a project file or a bug report.** Provider selection is explicit. The service receives prompts, retained context and files you attach. Usage may incur charges. To use a provider from a shell after provisioning its key, run

```sh
agentxcode models openai
agentxcode models openai --live
AGENTXCODE_PROVIDER=openai AGENTXCODE_MODEL=gpt-5.4-mini agentxcode run "Explain a unit test"
```

In PowerShell set `$env:AGENTXCODE_PROVIDER = 'openai'` and `$env:AGENTXCODE_MODEL = 'gpt-5.4-mini'`. Run `agentxcode doctor --json` to inspect the selection offline. To avoid carrying those choices into later launches, remove the variables after use.

| Provider names | Protocol and keys |
| --- | --- |
| `openai` | Responses with `OPENAI_API_KEY` and `store: false` |
| `anthropic` | Messages with `ANTHROPIC_API_KEY` |
| `gemini`, `openrouter`, `deepseek`, `groq`, `xai`, `mistral` | Chat Completions with `GEMINI_API_KEY`, `OPENROUTER_API_KEY`, `DEEPSEEK_API_KEY`, `GROQ_API_KEY`, `XAI_API_KEY`, `MISTRAL_API_KEY` respectively |
| `fireworks`, `together`, `cerebras`, `deepinfra`, `huggingface`, `qwen`, `zai`, `moonshot`, `perplexity`, `nvidia`, `sambanova`, `minimax`, `ollama-cloud`, `venice`, `chutes`, `nebius`, `scaleway` | Chat Completions. Run `agentxcode providers` for the exact key variable. |
| `custom` | A trusted Chat Completions HTTPS base in `AGENTXCODE_REMOTE_URL` and its own `AGENTXCODE_REMOTE_KEY` |

Chat Completions supports streaming. OpenAI and Anthropic return a checked, complete answer. Some providers omit the listing API. Use `/model PROVIDER ID` if you know the ID. Explicit `--live` public lists for OpenRouter, Hugging Face and NVIDIA use no credentials. Other live lists use the provider-specific key. An error never retries a prompt with another service. No account or key is bundled.

## What changed in 4.1

- Restored direct provider access and added offline model search. OpenCode Zen, Go, Kilo Gateway and their branded model routes are excluded. Independent models also offered through those gateways remain available through their providers.
- Replaced the raw connection error with setup guidance and added local server discovery.
- Isolated remote checkpoints by provider and endpoint. Switching providers resets active context. Automatic `/agent` file lookups remain local.
- Removed the resident Node launcher from the standard startup path. Rust handles the interface, animation, requests, editing, notes and sessions. The npm installer, fallback launcher, test tooling and CI still use JavaScript or shell.
- Kept the local project tools and review workflow. No hosted agentxcode backend, telemetry, automatic code upload or shell runner is required.

In a Linux x64 terminal test the median time to display the version footer fell from **39.65 ms to 2.89 ms**, with median idle process-tree RSS down from **30.33 MiB to 2.79 MiB**. These are local startup measurements. See the [comparison with eight CLIs](https://github.com/SohailKhan0525/agentxcode/blob/main/BENCHMARKS.md) for build details, measurement limits and reproduction steps.

## Review a change

1. Start `agentxcode` in a project. Use `/plan` and `/ask src/main.rs | How could the help text be clearer?`
2. Switch to `/code` and try `/edit src/main.rs, README.md | Keep the help and usage examples in sync`. For a new file try `/create NOTES.md | Write a short testing checklist`.
3. Read `/diff`. Use `/apply` to save or `/drop` to discard the preview. `/revert` reverses the last save in this session if the files still match. Run your own tests after review.

Each proposal accepts one to six comma-separated paths, up to 64 KiB combined in each direction. Use existing parent directories and UTF-8 text. The model must return the requested complete file or JSON pairs. Incomplete or malformed replies fail without saving. One-shot `run` previews disappear on exit.

## Work in the terminal

| Goal | Commands |
| --- | --- |
| Choose how to work | `/plan`, `/code`, `/debug`, `/review` |
| Investigate | `/agent TASK` lets the local model make up to six project lookups. `/review PATH[, PATH]` inspects selected code. |
| Navigate offline | `/files [filter]`, `/read PATH`, `/grep TEXT`, `/lines 3-12 PATH`, `/outline PATH`, `/stats PATH`, `/hash PATH` |
| Manage context | `/timeline`, `/context`, `/find TEXT`, `/last`, `/undo`, `/redo`, `/trim N`, `/compact` |
| Explore an alternative | `/fork [N]` branches the conversation and tasks in memory. `/back` restores the original. File changes are independent. |
| Keep local checkpoints | `/save NAME`, `/sessions`, `/resume NAME`, `/delete NAME` |
| Track work | `/todo TEXT`, `/tasks`, `/done N` |
| Keep notes | `/memory set KEY VALUE`, `get KEY`, `list`, `search TEXT`, `forget KEY`, `stats`, `prune DAYS`, `clear --yes` after `/memory` |
| Customize | `/theme reef`, `/theme iris`, `/theme ember`, `/motion off` or `/motion on` |
| Inspect or reset | `/models`, `/model ID`, `/status`, `/help`, `/new`, `/clear`, `/exit` |

Tab changes modes or completes a slash command. Ctrl+J inserts a newline. Up and Down recall prompts or select commands. PgUp and PgDn scroll. Esc dismisses the menu, clears a draft or interrupts a request. Ctrl+Q exits. Set `NO_COLOR` for a monochrome display or `AGENTXCODE_REDUCED_MOTION=1` to disable the animated busy indicator. Rendering blocks when idle and updates changed terminal cells while streaming.

Use `agentxcode run -` for a single prompt or slash command from trusted stdin. `agentxcode files`, `agentxcode grep TODO` and `agentxcode memory list` also work directly in a shell.

## Data and limits

Normal prompts include retained conversation context. `/agent` explicitly allows project search and file reads for that request. `/ask` and `/review PATH` include selected files in conversation context. File previews and notes are local tools. No command executes a model-generated shell command.

Context holds up to 16 complete turns and 128 KiB. `/compact` replaces it with a model summary. `/clear` clears the display. `/new` and `/model ID` reset the conversation, tasks and edit history. Project checkpoints are scoped by working directory. Remote checkpoints also use the service and endpoint. Checkpoints store conversation and tasks, overwrite the same name and omit pending edits. Notes are shared across projects. Both use plaintext files in `AGENTXCODE_HOME` or `~/.agentxcode`. Earlier installations' settings and saved data are left untouched. See [SECURITY.md](SECURITY.md).

## Build from source

Install current stable Rust. The runtime builds directly with Cargo. Node is needed for npm packaging and its tests.

```sh
cargo run --locked --release
cargo test --locked
npm run check
```

`npm run build` stages the native executable for this machine. `npm pack` then makes a single-platform development package. Release checks combine ten native builds and verify the tarball before publishing. Desktop jobs run the native and launcher tests on both CPU architectures. Android builds use the NDK targeting API 24 with 16 KiB page alignment. The x86 and x86-64 emulator jobs run the Rust tests and CLI smoke checks. ARM builds are cross-compiled. The test suite also exercises the launcher’s Android target selection and terminal resizing. See [THIRD_PARTY.md](THIRD_PARTY.md) for credits.
