## AgentXCode 5.1.0 · Rust preview

This preview pairs the existing Rust and OpenTUI terminal with a Rust backend. The terminal and service run on your machine. The npm installer and desktop launcher use Node.js. There is no bundled Bun service in this build.

```sh
npm install -g @agent-qofeno/agentx-cli@rust
agentxcode --version
agentxcode --standalone
```

Use Node.js 22 or newer. In Android Termux, update the Termux packages together, then install `nodejs-lts` and `npm` first. Builds cover Android ARM64 and x86_64, glibc Linux x64 and ARM64, macOS 13+ Intel and Apple silicon, and Windows x64. Windows binaries are unsigned and macOS binaries are not notarized.

### First session

- Use `/connect` → **OpenAI → Continue with ChatGPT** to register **AGENTX CODE**. Select a model marked **Using ChatGPT plan** to use eligible plan access. [Manage usage](https://chatgpt.com/settings/usage). Provider API keys are separate.
- Open `/models` for connected models. The Rust service supports streaming Chat Completions, Responses, Anthropic Messages and Gemini GenerateContent. OpenCode Zen and Go remain excluded.
- Use `/context` during a conversation to check usage without making a model call. The remaining window is an estimate. Repeated context in a multi-request turn can inflate the count.
- Use `/subagent <task>` for two perspectives or `/swarm <task>` for planning, risk review and tests. Each worker makes a separately billable request. Workers get the task text without the project or prior transcript. Tools are disabled.
- Export readable conversations with `agentxcode session export SESSION_ID --markdown`. Add `--sanitize` to redact message text.

### Before switching from 5.0

1. Export important sessions as JSON with the old CLI, then run `agentxcode service stop`.
2. Install the preview and reconnect providers. Import each JSON file in its destination project with `agentxcode session import conversation.json`.
3. Check `agentxcode debug paths`. Use `agentxcode.json`, `agentxcode.jsonc` and `.agentxcode/` for project configuration. The preview leaves existing OpenCode files and the old AgentXCode SQLite database in place. Keys and sign-in tokens are stored in private local files, unencrypted at rest.

The preview keeps the existing TUI. MCP execution, third-party server plugins, persistent terminals, background jobs, voice and file rollback are still missing. The optional shell runs with your OS permissions after explicit opt-in and approval. Remote model providers receive the context you send. The stable npm tag remains on 5.0.0.

The [installation guide](https://github.com/SohailKhan0525/agentxcode/blob/v5.1.0/release/npm/README.md) covers offline setup and storage. The [fork report](https://github.com/SohailKhan0525/agentxcode/blob/v5.1.0/FORK.md) includes performance results and the detailed removal list. Release assets include the npm tarball, both executables for each platform, license archives and SHA-256 checksums.
