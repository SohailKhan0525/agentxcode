# AGENTX CODE

**An open-source, local-first, multi-engine coding CLI.** No mandatory AgentX cloud, hosted database, proprietary models, telemetry service, or paid infrastructure.

> **Status: experimental clean-room rebuild.** This branch is NOT a completed source merge of OpenCode, Kilo Code, and Codex. It is an independently implemented zero-dependency integration launcher. External engines must be installed separately. Do not publish over the current stable npm package yet.

## Requirements

Node.js 22+, and at least one separately installed engine if you want AI coding: [OpenCode](https://github.com/anomalyco/opencode), [Kilo Code](https://github.com/Kilo-Org/kilocode), or [Codex](https://github.com/openai/codex). Provider access and costs are managed by the chosen engine; this project does not redistribute models.

## Development

```sh
npm test
node bin/agentx.mjs doctor
node bin/agentx.mjs backend list
node bin/agentx.mjs backend use codex
node bin/agentx.mjs run "Explain the project structure"
node bin/agentx.mjs memory set project.style "prefer small modules"
node bin/agentx.mjs memory search modules
node bin/agentx.mjs memory forget project.style
```

The planned package name is `@agent-qofeno/agentx-cli`. This rebuild uses the npm prerelease version `4.0.0-beta.0`, which has **not** been published.

## Security boundaries

- No shell expansion when starting third-party engines.
- No remote network activity in AGENTX diagnostics or memory.
- Local memory defaults to `~/.agentx-code`, uses private file permissions on supported Unix systems, has a 500-record/1-MiB cap, and is opt-in.
- No autonomous model training, auto-upload, or secret collection. Do not store credentials in plaintext memory.
- **Not a sandbox:** once an external engine starts, its tools and configured permissions govern what it can do. Don't run it on untrusted code without a separate OS/container sandbox.
- Dependencies are intentionally zero for the integration launcher. The separately installed engines have their own supply chains.

See [THIRD_PARTY.md](THIRD_PARTY.md), [ROADMAP.md](ROADMAP.md), and [SECURITY.md](SECURITY.md).

## Contributors

Please open issues or pull requests and include tests. Licensing is MIT for this newly written code. Any later imported code must retain its original notices and license obligations.
