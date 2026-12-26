# agentxcode

A Rust coding assistant for your terminal. Explore a project, ask a local model for a plan, and inspect a unified diff before saving any change. Your files, notes and sessions stay on your machine when you use a fully local model server.

## Start

Install with Node.js 22 or newer. The npm release bundles native executables for **Linux, macOS and Windows** on **x64 and ARM64**, plus **Android via Termux** on ARM64, ARMv7, x86-64 and x86. The launcher uses the binary in the package. There is no install script or runtime binary download.

```sh
npm install -g @agent-qofeno/agentx-cli@latest
cd your-project
agentxcode
```

The package keeps its existing npm name. Version 4 uses the single command `agentxcode`. When upgrading from a pre-release, install `@latest` to move to the stable channel.

**Android** — Open Termux and use its private home directory for projects, executable files and state. The Android build runs in the terminal. It does not install an APK.

```sh
pkg update
pkg install nodejs-lts npm
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode doctor --json
agentxcode
```

On a phone, use `/` to open the command list. Rotate to landscape for wider diffs. Use a model server on the same device for chat and keep projects out of shared storage where file permissions can differ.

**Try it offline.** Press Ctrl+P, type `fi`, then Tab and Enter to list project files. Try `/grep TODO`, `/outline src/main.rs` or `/todo check the tests`. Browsing, search, notes and checkpoints work without a model.

**For chat and editing**, run a trusted local server with a downloaded chat model and a Chat Completions API. For example, if you already use Ollama locally, start it and load a local coding model. With a model already installed you can run `ollama run qwen2.5-coder:7b` in another terminal. Models are separate downloads and need enough memory for the chosen context.

```sh
agentxcode doctor --json
agentxcode models
agentxcode run "Explain how to write a regression test"
```

The default base is `http://127.0.0.1:11434/v1`. Automatic selection picks the first sorted model ID without `embed` in its name. Set `AGENTXCODE_MODEL` or use `/model ID` for a specific model, including servers without `/models`. For a different local port, set `AGENTXCODE_BASE_URL` to a loopback HTTP base including its API prefix. For example, in a POSIX shell.

```sh
AGENTXCODE_BASE_URL=http://127.0.0.1:1234/v1 AGENTXCODE_MODEL=local-model agentxcode
```

In PowerShell, use `$env:AGENTXCODE_BASE_URL = 'http://127.0.0.1:1234/v1'` and `$env:AGENTXCODE_MODEL = 'local-model'` before launching. Replace `local-model` with your server's actual ID. Only `AGENTXCODE_API_KEY` supplies an optional bearer token. `doctor` checks settings offline. `models` contacts the local server.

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

Context holds up to 16 complete turns and 128 KiB. `/compact` replaces it with a model summary. `/clear` clears the display. `/new` and `/model ID` reset the conversation, tasks and edit history. Project checkpoints store conversation and tasks, overwrite the same name and omit pending edits. Notes are shared across projects. Both use plaintext files in `AGENTXCODE_HOME` or `~/.agentxcode`. Earlier installations' settings and saved data are left untouched. See [SECURITY.md](SECURITY.md).

## Build from source

Install current stable Rust. Node is only needed for the npm launcher and packaging tests.

```sh
cargo run --locked --release
cargo test --locked
npm run check
```

`npm run build` stages the native executable for this machine. `npm pack` then makes a single-platform development package. Release checks combine ten native builds and verify the tarball before publishing. Desktop jobs run the native and launcher tests on both CPU architectures. Android builds use the NDK targeting API 24 with 16 KiB page alignment. The x86 and x86-64 emulator jobs run the Rust tests and CLI smoke checks. ARM builds are cross-compiled. The test suite also exercises the launcher’s Android target selection and terminal resizing. See [THIRD_PARTY.md](THIRD_PARTY.md) for credits.
