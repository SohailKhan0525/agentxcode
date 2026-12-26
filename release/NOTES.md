AgentXCode 5.0.0 brings the OpenCode terminal workflow to a native Rust client. It ships with a local service, so installing the CLI does not require compiling the project or separately installing Bun.

## Install

Use Node.js 22 or newer with npm.

```sh
npm install -g @agent-qofeno/agentx-cli@5.0.0
agentxcode --version
agentxcode
```

Open `/connect` to authenticate with a provider and `/models` to choose a model. If you have no provider connected, `/models` opens the connection picker. The default service runs locally and can stay running between sessions. Run `agentxcode service stop` to stop it.

## Changes from 4.x

- Rust terminal with an ASCII AGENTXCODE home screen, responsive layouts, commands, sessions, plugins and tool permissions from the OpenCode fork.
- Bundled model catalog with 334 provider entries. Zen and Go, their hosted credentials, subscriptions and quota prompts are excluded. Your selected remote provider can receive prompts and files included as context.
- A new configuration and session implementation. Back up your prior data before upgrading and reconnect your providers. The previous version is available as `@agent-qofeno/agentx-cli@4.2.0`.
- [Removal report, model IDs and performance measurements](https://github.com/SohailKhan0525/agentxcode/blob/v5.0.0/FORK.md).

## Supported builds

Linux glibc x64 and ARM64, macOS 13+ on Intel and Apple silicon, and Windows x64. The Windows executable is unsigned and the macOS executable is not notarized. No native Android, musl or Windows ARM64 binary is included. Use the previous release if you need a platform it supports.

npm downloads two platform-specific Brotli assets over HTTPS and checks them against hashes inside the package. For offline installs, download the `.tgz` and both matching `.br` files, set `AGENTXCODE_ASSET_DIR` to the absolute directory holding the two compressed files and run `npm install -g ./agent-qofeno-agentx-cli-5.0.0.tgz`. The license archives contain third-party notices for the native client.
