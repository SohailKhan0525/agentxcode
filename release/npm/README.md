# AgentXCode 5.1.0 · Rust preview

AgentXCode runs a Rust terminal interface and a Rust service on your machine. The OpenTUI terminal keeps the ASCII AGENTXCODE home screen, model picker, shortcuts and approval prompts. You can use a local model, a provider API key, or a separate ChatGPT plan connection.

## Install the preview

Use Node.js 22 or newer. Before upgrading a 5.0 installation, export any conversations you want to carry over and run `agentxcode service stop`.

```sh
npm install -g @agent-qofeno/agentx-cli@rust
agentxcode --version
agentxcode --standalone
```

Check that the version is **5.1.0**. The `rust` tag selects the preview. The `latest` tag stays on 5.0.0 for users who still need the Bun service. Both versions install the same command. Reinstalling one replaces the command from the other.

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
npm install -g @agent-qofeno/agentx-cli@rust
agentxcode --standalone
```

Upgrade the Termux packages together before installing Node.js. Older bootstraps can lack the OpenSSL library required by new Node.js releases. If npm blocks the installer, use `npm install -g --allow-scripts=@agent-qofeno/agentx-cli @agent-qofeno/agentx-cli@rust` with npm 12.

The installer links the command directly to the native client on Android. You can check your Node target with `node -p 'process.platform + "-" + process.arch'`. Android builds require `android-arm64` or `android-x64`. No 32-bit, Windows ARM64 or general-purpose musl Linux package is included. Windows builds are unsigned and macOS builds are not notarized.

## Connect and work

- Open `/connect`, choose OpenAI and **Continue with ChatGPT** for a new **AGENTX CODE** registration. Review the requested permissions in your browser. For a separate API account, choose **API key**. From a shell, the browser flow is `agentxcode auth login openai --method chatgpt`.
- Choose a model with `/models`. Models labeled **Using ChatGPT plan** use the signed-in plan or credits. [Manage ChatGPT usage](https://chatgpt.com/settings/usage). Other providers and OpenAI API keys have their own billing. The preview supports one active ChatGPT sign-in per profile. Sign out before switching accounts.
- Use `/context` inside a conversation to check the last reported turn, approximate space left where the model publishes a limit, and session input/output totals. This command runs locally. Repeated context in a multi-request turn can inflate the estimate.
- Try `/subagent Review this caching strategy…` for two independent perspectives, or `/swarm Design a safe database migration…` for three. **Each request may be billed separately.** Workers receive the text you type with the command. They have no tools, previous conversation or file attachments. The service runs up to three at once.
- Use `/sessions` to resume, `/help` for shortcuts and `agentxcode models` for model IDs. With no connected provider, the list can be empty. For an OpenAI-compatible server, use the [local endpoint example](https://github.com/SohailKhan0525/agentxcode/tree/dev#use-a-local-endpoint). Install and start the model separately.

Run `agentxcode` to reuse a local service between sessions. Use `agentxcode service stop` to release it. With `--standalone`, the service stops on exit. The service runs locally and connects to the model provider you choose. A remote model receives prompts, selected attachments and tool results.

## Separate storage and upgrades

Run `agentxcode debug paths` to see the resolved directories. AgentXCode appends `agentxcode` to each XDG root. With default roots, it saves settings in `~/.config/agentxcode/`, data in `~/.local/share/agentxcode/`, state in `~/.local/state/agentxcode/` and cache in `~/.cache/agentxcode/`. Sessions use `rust-sessions/` in the data directory. API keys use `native-credentials.json`. ChatGPT uses `chatgpt/account.json`. Keep these files private. Local credentials are unencrypted.

Use `agentxcode.json` or `agentxcode.jsonc` in the repository root or `.agentxcode/`. Use `AGENTXCODE_CONFIG_DIR` for a separate custom profile. The preview ignores inherited OpenCode configuration and binary overrides. It skips project `opencode.json`, `opencode.jsonc` and `.opencode/`. Older global configuration names are read only inside AgentXCode's own settings folder. Review and copy desired settings manually. The old CLI could edit OpenCode project configuration with `mcp add`. This update leaves those existing files as it finds them.

Before switching from 5.0, run `agentxcode session export SESSION_ID > conversation.json` using the old version. Then install the preview, reconnect and run `agentxcode session import conversation.json` in the desired project. The new backend leaves the old SQLite store in place. Keep transcripts private. To export readable text in the preview, use `agentxcode session export SESSION_ID --markdown > conversation.md`. Add `--sanitize` for a redacted diagnostic export. Only JSON can be imported.

## Limits and installation help

The preview includes four streaming protocols, file tools with per-call approval, Markdown skills and project commands. OpenCode Zen and Go remain excluded. Some existing menu entries depend on older service features. Third-party server plugins, MCP execution, persistent terminals, background jobs, file rollback and voice are among the remaining gaps. Use Git to restore edits. The optional shell requires `AGENTXCODE_ALLOW_SHELL=1` and approval. Approved shell commands run with your operating-system permissions, including access outside the project.

The [installer](https://github.com/SohailKhan0525/agentxcode/blob/dev/release/npm/bin/install.js) downloads both executables from the [GitHub release](https://github.com/SohailKhan0525/agentxcode/releases/tag/v5.1.0) and verifies the SHA-256 hashes shipped in the npm tarball. It needs lifecycle scripts and GitHub access. If npm requires approval, allow this package's install script and reinstall. For offline installation, download the matching tarball and both platform `.br` files. Set `AGENTXCODE_ASSET_DIR` to their absolute directory and install the tarball with npm. No Rust toolchain or separate Bun installation is needed.

[Source](https://github.com/SohailKhan0525/agentxcode) · [Removal report and measurements](https://github.com/SohailKhan0525/agentxcode/blob/dev/FORK.md) · [Report a problem](https://github.com/SohailKhan0525/agentxcode/issues)
