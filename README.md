# AgentX Code

AgentX is one terminal entry point for OpenCode, Kilo Code, and OpenAI Codex. It runs a single engine per command, in your current directory, with that engine’s own configuration, account, and permissions. AgentX has no required service or account of its own.

This is the v4 beta source project. It includes the three upstream source trees as pinned Git submodules. They remain separately buildable engines, with their own runtimes and licenses.

## Run it

Use Node.js 22 or later. Install at least one of the engine packages listed below, then run AgentX from the project directory you want the engine to work on. During development, use the absolute path to this checkout’s `bin/agentx.mjs`, or run `npm link` from this checkout.

```sh
agentx doctor
agentx backend use opencode
agentx open
agentx run --backend kilo "Explain this repository"
agentx run --backend codex "Summarize the latest changes"
```

Put `--backend <name>` immediately after `open` or `run`. Subsequent arguments are passed unchanged to the engine. AgentX maps `run` to `opencode run`, `kilo run`, or `codex exec`. Model access and any associated costs are determined by the selected engine and provider.

| Engine | Published CLI package | Explicit binary override |
| --- | --- | --- |
| OpenCode | `opencode-ai` | `AGENTX_OPENCODE_BIN` |
| Kilo Code | `@kilocode/cli` | `AGENTX_KILO_BIN` |
| Codex | `@openai/codex` | `AGENTX_CODEX_BIN` |

AgentX prefers an explicit absolute executable path, then a locally built engine recorded for the current source pin, then an installed engine on `PATH`. An override on Windows must point to a native `.exe`. `doctor --json` lists what AgentX can resolve without starting any engines. A resolved executable may still have its own dependencies or setup requirements.

## Unified terminal workspace

Run `agentx` in an interactive terminal or use `agentx tui --backend codex`. The workspace keeps all three engines one keystroke away without loading them into memory together.

| Key | Action |
| --- | --- |
| Tab / Shift+Tab | Switch engines between jobs |
| Enter | Run the prompt with the selected engine |
| Up / Down | Recall this session’s prompts |
| Page Up / Page Down | Scroll streamed output |
| Ctrl+L | Clear the visible transcript |
| Ctrl+C | Stop an active run, or exit when idle |
| Ctrl+Q | Stop and exit |

Use `/model <id>` to set an engine-specific model for the current session, or `/model` to clear it. AgentX passes the model and prompt as separate arguments. The TUI retains only the latest 48,000 transcript characters and 64 prompts, all in memory. It does not automatically pass earlier prompts to a new run. For native interactive engine conversations or approvals, use `agentx open`. For scripts, use `agentx run`.

## Build from source

```sh
git clone --branch main --recurse-submodules https://github.com/SohailKhan0525/agentxcode.git
cd agentxcode
npm run source:verify
npm run check
```

Initialize submodules in an existing checkout with `git submodule update --init --recursive`. Each engine has separate build prerequisites and may download dependencies. OpenCode and Kilo use Bun 1.4.4. Kilo’s Linux build also needs Zig to build its bundled Bubblewrap helper. Codex uses the Rust toolchain in its source checkout and needs native build tools such as a C compiler and pkg-config. On a machine with limited disk or memory, build one engine at a time.

```sh
npm run source:build -- opencode
npm run source:build -- kilo
npm run source:build -- codex
npm run smoke:engines -- --source opencode kilo codex
```

The OpenCode build is CLI-only. Kilo runs its native CLI build, including the companion files it produces. For Codex, the build targets the CLI binary and does not create OpenAI’s full distribution bundle. The scripts leave artifacts in the engine checkouts and record paths under `.agentx-builds/`. To run the smoke check against installed releases instead, omit `--source`. The **Pinned engine builds** GitHub workflow checks each engine on Linux and uses a debug build without debug symbols for Codex. Local Codex builds default to release. Add `--debug` after `codex` to use the quicker profile.

## Local data

`agentx memory set project.style "prefer small modules"` stores a plaintext record in `~/.agentx-code` or in the directory set by `AGENTX_HOME`. AgentX does not give stored records to engines. Use `agentx memory forget project.style` to remove a record or `agentx memory clear --yes` to reset the store. Do not store credentials there.

## Releases

`npm pack --dry-run` previews the AgentX npm package. It contains the launcher, **not** the three engines. After the cross-platform checks pass, eligible new beta versions pushed to `main` are published under npm’s `beta` dist-tag. The `latest` dist-tag is left alone. Maintainers can use npm Trusted Publishing for `ci.yml` or a scoped `NPM_TOKEN` repository secret.

```sh
npm install -g @agent-qofeno/agentx-cli@beta
```

See [upstream sources and licenses](THIRD_PARTY.md), [security scope](SECURITY.md), and [future proposals](ROADMAP.md).
