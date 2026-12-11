# Upstream attribution and integration

This experimental rebuild currently **does not copy source code** from the three upstream projects. Instead, it invokes separately installed tools with explicit opt-in.

| Project | Repository | License | Integration today |
| --- | --- | --- | --- |
| OpenCode | https://github.com/anomalyco/opencode | MIT | subprocess integration |
| Kilo Code | https://github.com/Kilo-Org/kilocode | MIT | subprocess integration |
| OpenAI Codex | https://github.com/openai/codex | Apache-2.0 | subprocess integration |

Kilo Code itself incorporates earlier OpenCode work; do not blindly merge both source trees. Codex uses a different Rust implementation. Future source-level integration requires selecting compatible modules, preserving copyright and NOTICE/license files, and documenting provenance and modifications per file. No provider model weights or bundled proprietary models are included.
