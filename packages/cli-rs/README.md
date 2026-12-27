# AgentXCode 5.6.0

This workspace builds two executables. `agentxcode` runs the Rust terminal interface with OpenTUI for rendering, input and animation. [`agentxcode-server`](crates/backend/src) runs the local Rust backend for sessions, providers and tools. The two communicate over authenticated loopback HTTP. The default service runs without Bun. The npm installer and Windows launcher use Node.js. Linux, macOS and Termux start Rust directly.

Run `agentxcode doctor` or `agentxcode doctor --json` for a local security report. See [security checks and limits](../../release/npm/README.md#check-your-setup).

List supported effort IDs with `agentxcode models --variants`. Pick a level with `/variant` and check it locally with `/modelinfo`. See [model identity and request limits](../../release/npm/README.md#choose-a-model-and-variant) for the differences between selected effort and provider defaults, concurrency settings and service-local pauses.

## Native usage and key protection

The Rust [usage meter](crates/backend/src/inference/usage.rs) keeps provider-specific token accounting in the service. The UI and CLI carry unclassified amounts through session metadata. [Output filtering](crates/backend/src/inference/privacy.rs) runs before streamed text is displayed or saved. See [operating limits](../../release/npm/README.md#credential-protection).

## Local service features

[Automations, worktrees and pairing](../../release/npm/README.md#automations-worktrees-and-pairing) run in the Rust service. The terminal already had the dialogs. Version 5.5 adds the missing APIs, a text-only scheduler and private one-time links. Open a project with Git installed to create a detached worktree. Existing sessions, tool approvals and model selection still use the AgentXCode profile.

## Start a session

See the [installation guide](../../release/npm/README.md) for the npm package, desktop builds and Android Termux targets. From your project directory, run `agentxcode --standalone` to close the service when you exit. For repeated use, run `agentxcode` and stop the background service with `agentxcode service stop` when finished.

1. Open `/connect` and choose **OpenAI → Continue with ChatGPT**, enter your provider's API key, or set its supported environment variable before starting the service.
2. Choose a model with `/models`. The bundled catalog excludes OpenCode Zen and Go. The available list can be empty until you connect a provider or configure an endpoint.
3. Use **Plan** to inspect a project with read-only tools and **Build** to propose edits. Review each tool request before approving it.
4. Use `/init` to ask the model for an `AGENTS.md` project guide, `/review` to request a code review and `/sessions` to resume work. Open `/help` for shortcuts.

The backend supports OpenAI Chat Completions and Responses, Anthropic Messages and Gemini GenerateContent. Provider access and model capabilities vary. A remote endpoint receives your prompts, attachments and tool results.

### Try a local model

Start your OpenAI-compatible model server first. Put this example in `agentxcode.json` in the project root, replacing the port and `sample` with the values from your server.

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

```sh
agentxcode models
agentxcode run -m loopback/sample "Hello"
```

Listing an explicitly configured, keyless loopback model checks its configuration. Sending a prompt tests connectivity. If the server refuses the connection, check its listening address and port. The backend requires HTTPS for remote endpoints and allows HTTP on loopback. Model weights are separate.

## Configuration and isolation

AgentXCode keeps separate directories under the XDG roots. The table shows the default paths when the XDG variables are unset.

| Purpose | Default location |
| --- | --- |
| User configuration | `~/.config/agentxcode/agentxcode.json` or `agentxcode.jsonc` |
| Project configuration | `agentxcode.json` or `agentxcode.jsonc` in the project or its `.agentxcode/` directory |
| Credentials | `~/.local/share/agentxcode/native-credentials.json` |
| ChatGPT registration and credentials | `~/.local/share/agentxcode/chatgpt/account.json` |
| Session transcripts | `~/.local/share/agentxcode/rust-sessions/` |
| Service registration and terminal state | `~/.local/state/agentxcode/` |

The backend skips project `opencode.json`, `opencode.jsonc` and `.opencode/`. It can read legacy settings from `opencode.json` or `opencode.jsonc` inside AgentXCode's own user configuration directory. Copy any project settings you want to retain into the corresponding AgentXCode file. Review custom endpoints before sending prompts.

- `AGENTXCODE_CONFIG` selects an additional trusted configuration file. `AGENTXCODE_CONFIG_CONTENT` supplies inline JSON or JSONC.
- `AGENTXCODE_DISABLE_PROJECT_CONFIG=1` skips project provider settings, commands and skills. Restart a running service after changing environment variables.
- Project-defined endpoints cannot inherit saved credentials or expand environment secrets. Keep keys out of project files. Saved API keys are local JSON with restricted permissions on Unix. The file is unencrypted.
- Native file tools restrict paths to the project and block sensitive files, including OpenCode settings, AgentXCode credentials, service registrations and session files. The optional Build shell requires `AGENTXCODE_ALLOW_SHELL=1`. Approved shell commands run with your OS permissions and can access files outside the project.

## Session commands

Use `/context` for local token counts and estimated remaining space. `/subagent` sends your task text to two independent workers and `/swarm` to three. Each request may be charged separately. Workers cannot use tools or read the transcript. Choose models marked **Using ChatGPT plan** for eligible plan usage. [Manage usage](https://chatgpt.com/settings/usage). API-key models are billed separately.

Use `agentxcode session export SESSION_ID --markdown` for a readable transcript. Keep the default JSON format for reimport.

## Markdown commands and skills

Create `.agentxcode/commands/explain.md` containing `Explain $ARGUMENTS and cite the relevant files.` Then run `/explain the startup sequence`. Templates support `$ARGUMENTS` and numbered arguments such as `$1`. Shell substitutions stay literal.

Place a skill in `.agentxcode/skills/<name>/SKILL.md`. Shared `.agents/skills/` directories in the project and home directory are also supported. User-wide commands and skills go under `commands/` and `skills/` in the AgentXCode configuration directory. The backend adds skill content to a prompt only when you select that skill.

## Moving from 5.0

Back up your profile and export important conversations with the old CLI before switching. The Rust backend leaves the previous SQLite database untouched. Reconnect providers and import each conversation from its destination project. Replace `SESSION_ID` with an ID from the list.

```sh
agentxcode session list
agentxcode session export SESSION_ID > conversation.json
```

After installing the new version, run `agentxcode session import conversation.json`. Import preserves completed history, rejects duplicate session IDs and discards pending work and approvals. Keep exports private. The `--sanitize` export option removes message content and identifying metadata for diagnostics.

## Model access and local tools

The service checks authenticated listings for connected keys against supported chat models. ChatGPT has a separate, account-bound listing. Successful results are cached for up to two minutes. Changing keys uses a different cache. An unavailable configured default does not switch providers. With no selection, a connected plan takes precedence over API keys. Quotas, per-model restrictions and billing can still change after discovery. For a nonstandard gateway without discovery, set `settings.discovery` to `false` only in a trusted user provider with an explicit model list. Those entries are manual and unverified. Built-in OpenAI, Anthropic, Google and OpenRouter endpoints require discovery.

- Use `/compact` for a local digest of older turns, or opt in with `AGENTXCODE_AUTO_COMPACT_BYTES=65536`. Original messages remain in local history.
- `/undo` and `/redo` cover approved built-in writes and edits while snapshots are retained. Keep backups for external changes, including shell and MCP operations.
- To use a local MCP server, set `mcp.servers.example` in user settings to `{"type":"local","enabled":true,"command":["/absolute/path/to/server"]}`. Discovery runs the program. Tool calls require approval.
- `AGENTXCODE_ALLOW_JOBS=1` enables user commands. `AGENTXCODE_TERMINAL=1` enables persistent session terminals on Unix. Start a fresh service after changing these settings.
- `/voice` drafts text from a trusted executable at `AGENTXCODE_VOICE_COMMAND`. Set an absolute path. Review the text before sending.

The [user guide](../../README.md) describes the native plugin protocol and limits. The broader [upstream plugin guide](docs/plugins.md) also covers features outside this backend, such as JavaScript server hooks. General third-party OAuth, remote MCP and Windows terminal panes remain unavailable.

## Build and test

Follow the [source setup](../../README.md) and run these commands from the repository root. The Bun wrapper prepares the native OpenTUI library and loads the workspace Cargo settings.

```sh
bun run dev --standalone
bun run build:agentxcode
bun run --cwd packages/cli-rs cargo test --locked -p agentxcode-server
bun run --cwd packages/cli-rs cargo test --locked -p agentxcode-server --features wire-tests
```

Keep the release executables together in `packages/cli-rs/target/release/` or your configured Cargo target directory. The client looks for the sibling service before searching `PATH`. Set `AGENTXCODE_SERVER_BIN` to an absolute path to test another trusted service executable.

For rust-analyzer, open `packages/cli-rs` or add `"rust-analyzer.linkedProjects": ["packages/cli-rs/Cargo.toml"]` to your editor settings. See [testing](docs/testing.md) for the client suites.
