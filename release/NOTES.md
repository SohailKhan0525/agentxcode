## AgentXCode 5.5.0

The Rust service now handles Automations, Worktrees and Pair. If you still see “Unknown endpoint” or a 404 after installing, close old terminals, stop the previous service and reopen AgentXCode.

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

- **Automations** — Create a paused draft with `/automation in 30m | Summarize this conversation`. Review it in `/automations` and press Space to enable. Timers run while the service is open. Each dispatch can incur a model charge. Scheduled turns have no tool access.
- **Worktrees** — Use `/worktrees` in a local Git project to create and refresh detached checkouts, switch directories, move eligible sessions and review changes. Removal is restricted to managed checkouts. Save detached commits on a branch first.
- **Pair** — Open `/pair` for a private, single-use link valid for five minutes. On this device, a browser shows read-only status or a compatible API client can redeem temporary service access. Stop the service to revoke access.
- **Termux** — The 40-column release test now opens all three dialogs and excludes pairing links from error logs.

No provider, model or saved session was removed in this update. Existing settings, model variants and request limits carry forward.

### Before switching from 5.0

1. Export important sessions as JSON with the old CLI, then run `agentxcode service stop`.
2. Install 5.5.0 and reconnect providers. Import each JSON file in its destination project with `agentxcode session import conversation.json`.
3. Check `agentxcode debug paths`. Use `agentxcode.json`, `agentxcode.jsonc` and `.agentxcode/` for project configuration. AgentXCode leaves existing OpenCode files and the old AgentXCode SQLite database in place. Keys and sign-in tokens are stored in private local files, unencrypted at rest.

If you use 5.1 through 5.4, stop any running service with the updated CLI before starting a new session. Your native sessions remain usable. The `rust` tag points to the older preview. Use `latest` for 5.5.0.

Local programs and approved shell commands run with your OS permissions. Remote providers receive the context you send. Credentials remain local and unencrypted at rest. Remote MCP, third-party OAuth beyond ChatGPT, JavaScript server hooks and Windows terminal panes remain unsupported.

The [installation guide](https://github.com/SohailKhan0525/agentxcode/blob/v5.5.0/release/npm/README.md) covers offline setup and storage. The [fork report](https://github.com/SohailKhan0525/agentxcode/blob/v5.5.0/FORK.md) includes performance results and the detailed removal list. Release assets include the npm tarball, both executables for each platform, license archives and SHA-256 checksums.
