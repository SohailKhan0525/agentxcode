## AgentXCode 5.2.0

This release pairs the existing Rust and OpenTUI terminal with a Rust backend. The terminal and service run on your machine. The npm installer and desktop launcher use Node.js. There is no bundled Bun service in this build.

```sh
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode --version
agentxcode --standalone
```

Use Node.js 22 or newer. In Android Termux, update the Termux packages together, then install `nodejs-lts` and `npm` first. Builds cover Android ARM64 and x86_64, glibc Linux x64 and ARM64, macOS 13+ Intel and Apple silicon, and Windows x64. Windows binaries are unsigned and macOS binaries are not notarized.

### Changes in 5.2

- The model picker checks the active key or ChatGPT account. Direct model selection and queued prompts also check access. Switching accounts separates cached listings. If a provider denies a model, the picker updates. Quotas and per-key restrictions can still apply after discovery.
- Without a selected or configured default, the backend prefers a connected ChatGPT plan. Check the billing label before submitting. Provider credentials stay separate when API destinations change.
- `/compact` builds a local digest. `/undo` and `/redo` use bounded snapshots of built-in file writes and edits. External changes block replay. Shell and MCP changes are outside the journal.
- Opt in to [local stdio MCP tools, command plugins, jobs and Unix terminal panes](https://github.com/SohailKhan0525/agentxcode/tree/v5.2.0#local-tools-and-controls). `/voice` drafts a prompt with a transcription program you supply.
- On Linux x64, the median standalone time to the banner was 76 ms with 49 MiB combined resident memory across 11 runs. The [benchmark](https://github.com/SohailKhan0525/agentxcode/blob/v5.2.0/FORK.md#linux-startup-measurements) uses an empty profile without model inference.

### First session

- Use `/connect` → **OpenAI → Continue with ChatGPT** to register **AGENTX CODE**. Select a model marked **Using ChatGPT plan** to use eligible plan access. [Manage usage](https://chatgpt.com/settings/usage). Provider API keys are separate.
- Open `/models` for connected models. The Rust service supports streaming Chat Completions, Responses, Anthropic Messages and Gemini GenerateContent. OpenCode Zen and Go remain excluded.
- Use `/context` during a conversation to check usage without making a model call. The remaining window is an estimate. Repeated context in a multi-request turn can inflate the count.
- Use `/subagent <task>` for two perspectives or `/swarm <task>` for planning, risk review and tests. Each worker makes a separately billable request. Workers get the task text without the project or prior transcript. Tools are disabled.
- Export readable conversations with `agentxcode session export SESSION_ID --markdown`. Add `--sanitize` to redact message text.

### Before switching from 5.0

1. Export important sessions as JSON with the old CLI, then run `agentxcode service stop`.
2. Install 5.2.0 and reconnect providers. Import each JSON file in its destination project with `agentxcode session import conversation.json`.
3. Check `agentxcode debug paths`. Use `agentxcode.json`, `agentxcode.jsonc` and `.agentxcode/` for project configuration. AgentXCode leaves existing OpenCode files and the old AgentXCode SQLite database in place. Keys and sign-in tokens are stored in private local files, unencrypted at rest.

If you already use 5.1.0, stop the running service before upgrading. Your native sessions remain usable. The `rust` tag points to the older preview. Use `latest` for 5.2.0.

Local programs and approved shell commands run with your OS permissions. Remote providers receive the context you send. Credentials remain local and unencrypted at rest. Remote MCP, third-party OAuth beyond ChatGPT, JavaScript server hooks and Windows terminal panes remain unsupported.

The [installation guide](https://github.com/SohailKhan0525/agentxcode/blob/v5.2.0/release/npm/README.md) covers offline setup and storage. The [fork report](https://github.com/SohailKhan0525/agentxcode/blob/v5.2.0/FORK.md) includes performance results and the detailed removal list. Release assets include the npm tarball, both executables for each platform, license archives and SHA-256 checksums.
