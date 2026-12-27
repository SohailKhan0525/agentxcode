## AgentXCode 5.6.0

This update fixes false errors after completed replies, improves token totals and restricts access to saved API keys. Finish active work before stopping the previous local service.

### Upgrade

```sh
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode --version
agentxcode service stop
agentxcode models --variants
agentxcode
```

If npm asks for installer permission, use `npm install -g --allow-scripts=@agent-qofeno/agentx-cli @agent-qofeno/agentx-cli@latest`. On Termux use a private app directory, Android 10 or newer and a supported 64-bit CPU.

### What changed

- A completed reply can tolerate an empty repeated stop choice, a late usage report or a transport close after a clean text completion. Genuine provider failures, length limits, partial tool calls and truncated turns still report an error.
- A queued prompt uses its own recorded outcome. Earlier failed prompts no longer make a successful command exit with an error.
- `/context`, `/stats`, the message footer and command-line statistics include additional provider-reported usage. A total without a full split is retained as **unclassified**. The service cannot recover counts a provider never sent.
- Known credentials echoed in generated text and reasoning are masked across chunks. The service checks additional provider and per-model settings, hardens credential-file access and keeps raw failure chains out of CLI logs.
- **Pair permissions have changed.** Temporary native clients can check server status, list active sessions, wait or interrupt. They cannot retrieve credentials, execute commands or start a model request. Browser links still show a read-only local status snapshot.

No models or saved sessions were removed in this release. Existing credentials remain in private local files, unencrypted at rest. See [token accounting](https://github.com/SohailKhan0525/agentxcode/blob/v5.6.0/release/npm/README.md#token-accounting) and [credential protection](https://github.com/SohailKhan0525/agentxcode/blob/v5.6.0/release/npm/README.md#credential-protection).

### Before switching from 5.0

1. Export important sessions as JSON with the old CLI, then run `agentxcode service stop`.
2. Install 5.6.0 and reconnect providers. Import each JSON file in its destination project with `agentxcode session import conversation.json`.
3. Check `agentxcode debug paths`. Use `agentxcode.json`, `agentxcode.jsonc` and `.agentxcode/` for project configuration. AgentXCode leaves existing OpenCode files and the old AgentXCode SQLite database in place. Keys and sign-in tokens are stored in private local files, unencrypted at rest.

If you use 5.1 through 5.5, stop any running service with the updated CLI before starting a new session. Your native sessions remain usable. The `rust` tag points to the older preview. Use `latest` for 5.6.0.

Local programs and approved shell commands run with your OS permissions. Remote providers receive the context you send. Credentials remain local and unencrypted at rest. Remote MCP, third-party OAuth beyond ChatGPT, JavaScript server hooks and Windows terminal panes remain unsupported.

The [installation guide](https://github.com/SohailKhan0525/agentxcode/blob/v5.6.0/release/npm/README.md) covers offline setup and storage. The [fork report](https://github.com/SohailKhan0525/agentxcode/blob/v5.6.0/FORK.md) includes performance results and the detailed removal list. Release assets include the npm tarball, both executables for each platform, license archives and SHA-256 checksums.
