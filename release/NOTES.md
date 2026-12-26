## AgentXCode 5.3.0

This version fixes the Termux startup error `unexpected e_type: 2`. The previous Android client could fail before opening the terminal. Both executables now use Android's system linker. The npm installer checks their hashes, CPU and ELF format before installing them.

### Install or recover

Use Node.js 22 or newer. If 5.2.0 fails to start, upgrade directly. You can leave your settings and sessions in place.

```sh
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode --version
agentxcode doctor
agentxcode --standalone
```

On Android 10 or newer, install inside Termux on ARM64 or x86_64. If npm asks for script permission, run `npm install -g --allow-scripts=@agent-qofeno/agentx-cli @agent-qofeno/agentx-cli@latest`. Run `hash -r` if your shell still uses an old command path.

The [Android test run](https://github.com/SohailKhan0525/agentxcode/actions/runs/52006086151) exercised direct and system-linker launches on an Android 14 x86_64 emulator, a 40-column terminal, model selection, streaming and installation in Termux. ARM64 passed binary and installation checks. We have no physical phone test results for this release.

### Security and automation

- Run `agentxcode doctor --json` to check storage and configuration without contacting providers. Inspect `warnings` for findings. The command makes no changes.
- Known provider credentials detected in a prompt, attachment or outbound model request block that operation. The check covers exact matches of at least eight bytes. It cannot detect arbitrary secrets, transformed values or image pixels.
- CLI startup and failure logs omit free-form argument values. Account-based model filtering and the separate AgentXCode profile remain in place.

### Before switching from 5.0

1. Export important sessions as JSON with the old CLI, then run `agentxcode service stop`.
2. Install 5.3.0 and reconnect providers. Import each JSON file in its destination project with `agentxcode session import conversation.json`.
3. Check `agentxcode debug paths`. Use `agentxcode.json`, `agentxcode.jsonc` and `.agentxcode/` for project configuration. AgentXCode leaves existing OpenCode files and the old AgentXCode SQLite database in place. Keys and sign-in tokens are stored in private local files, unencrypted at rest.

If you use 5.1 or 5.2, stop any running service with the updated CLI before starting a new session. Your native sessions remain usable. The `rust` tag points to the older preview. Use `latest` for 5.3.0.

Local programs and approved shell commands run with your OS permissions. Remote providers receive the context you send. Credentials remain local and unencrypted at rest. Remote MCP, third-party OAuth beyond ChatGPT, JavaScript server hooks and Windows terminal panes remain unsupported.

The [installation guide](https://github.com/SohailKhan0525/agentxcode/blob/v5.3.0/release/npm/README.md) covers offline setup and storage. The [fork report](https://github.com/SohailKhan0525/agentxcode/blob/v5.3.0/FORK.md) includes performance results and the detailed removal list. Release assets include the npm tarball, both executables for each platform, license archives and SHA-256 checksums.
