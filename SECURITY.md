# Security

Report potential vulnerabilities privately through GitHub Security Advisories if available. Please do not include credentials, private prompts, or sensitive logs in public issues.

AgentX launches an engine as a subprocess without a shell. It does not override the engine’s sandbox, approval, network, or model-provider settings. Any action taken by the chosen engine remains subject to that engine’s configuration. AgentX supplies no additional sandbox.

Diagnostics inspect paths locally and do not run installed engines. The plaintext AgentX memory store is explicit and does not feed engine prompts. It is unsuitable for passwords, tokens, or private keys.

The source build fetches normal dependencies through the upstream build tools when invoked explicitly. The AgentX npm package does not build or download engines in an install hook.
