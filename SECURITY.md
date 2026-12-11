# Security policy

This is an experimental build, not a security-hardened sandbox. Please report vulnerabilities privately using GitHub's security advisory flow if available; otherwise open a minimal issue without disclosing an exploit or secret.

## Scope and limits

AGENTX launches third-party coding engines but does not constrain their own filesystem, network, plugin, or shell capabilities. Always review engine permissions and untrusted project instructions.

The local memory database stores **plaintext** and can contain whatever the user explicitly adds. Avoid credentials or private keys. Future work must add opt-in encryption, redaction, and audited policy enforcement before claiming comprehensive CLI protection.

Do not add mandatory telemetry, hosted storage, postinstall code execution, or hidden background learning. GitHub Actions publication must use npm trusted publishing/OIDC after npm ownership is configured.
