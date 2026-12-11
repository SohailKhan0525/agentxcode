# Upstream sources and licenses

The Git links in `upstreams/` and [source manifest](src/engines.json) pin unmodified upstream projects. They are source dependencies, not a merge of their implementations or copies of their full Git histories into AgentX.

| Engine | Canonical project | Source in this checkout | Root license and notices |
| --- | --- | --- | --- |
| OpenCode | [anomalyco/opencode](https://github.com/anomalyco/opencode) | `upstreams/opencode` | MIT, upstream `LICENSE` |
| Kilo Code | [Kilo-Org/kilocode](https://github.com/Kilo-Org/kilocode) | `upstreams/kilo` | MIT, upstream `LICENSE` with Kilo Code and OpenCode notices |
| Codex | [openai/codex](https://github.com/openai/codex) | `upstreams/codex` | Apache 2.0, upstream `LICENSE` and `NOTICE` |

The checkout retains nested third-party notices under each engine. Locally built artifacts stay outside the AgentX npm package. If redistributing native engines separately, preserve the notices and comply with each engine’s and dependency’s distribution terms. AgentX’s orchestration code is MIT licensed.
