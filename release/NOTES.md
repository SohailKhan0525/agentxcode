## AgentXCode 5.4.0

Pick a model variant, check it locally and launch the Rust terminal directly on Linux, macOS and Termux. Existing AgentXCode settings and native sessions stay in place.

### Upgrade

```sh
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode --version
agentxcode service stop
agentxcode models --variants
agentxcode
```

If npm asks for installer permission, use `npm install -g --allow-scripts=@agent-qofeno/agentx-cli @agent-qofeno/agentx-cli@latest`. On Termux use a private app directory, Android 10 or newer and a supported 64-bit CPU.

### Changes

- A new AGENTXCODE wordmark fits phones and desktop terminals. The color sweep stops after 720 ms and respects disabled animations.
- `/variant` opens the picker. An explicit choice such as `/variant high` must be available for the active model. `/variant default` clears the override.
- `/modelinfo` displays the local selection without a model call. Requests include the model ID and requested effort. Internal routing and the concrete effort behind a provider default remain unknown.
- Set `AGENTXCODE_MAX_PARALLEL_REQUESTS` to 1, 2 or 3. The service pauses requests after rate limits and does not automatically resubmit them. Always follow your provider's terms. No tool can guarantee protection from suspension.
- Windows keeps its npm launcher. The installed Linux, macOS and Termux commands start the Rust client without launching Node.js.

### Measured on Linux x64

Median time to the home banner fell from 71.57 ms to 29.98 ms across 22 measured launches of each version in a standalone terminal. Combined resident memory at startup rose slightly from 48.91 to 49.15 MiB. [See methodology, samples and CLI comparisons](https://github.com/SohailKhan0525/agentxcode/blob/v5.4.0/FORK.md#linux-startup-measurements). These checks use local test providers without paid inference.

### Before switching from 5.0

1. Export important sessions as JSON with the old CLI, then run `agentxcode service stop`.
2. Install 5.4.0 and reconnect providers. Import each JSON file in its destination project with `agentxcode session import conversation.json`.
3. Check `agentxcode debug paths`. Use `agentxcode.json`, `agentxcode.jsonc` and `.agentxcode/` for project configuration. AgentXCode leaves existing OpenCode files and the old AgentXCode SQLite database in place. Keys and sign-in tokens are stored in private local files, unencrypted at rest.

If you use 5.1 through 5.3, stop any running service with the updated CLI before starting a new session. Your native sessions remain usable. The `rust` tag points to the older preview. Use `latest` for 5.4.0.

Local programs and approved shell commands run with your OS permissions. Remote providers receive the context you send. Credentials remain local and unencrypted at rest. Remote MCP, third-party OAuth beyond ChatGPT, JavaScript server hooks and Windows terminal panes remain unsupported.

The [installation guide](https://github.com/SohailKhan0525/agentxcode/blob/v5.4.0/release/npm/README.md) covers offline setup and storage. The [fork report](https://github.com/SohailKhan0525/agentxcode/blob/v5.4.0/FORK.md) includes performance results and the detailed removal list. Release assets include the npm tarball, both executables for each platform, license archives and SHA-256 checksums.
