# Startup and memory comparison

On this Linux x64 host, the median time for agentxcode to display its opening screen fell from 39.65 ms in 4.0.0 to 2.89 ms in 4.1.0. Standard npm installs now start the Rust executable directly. The largest improvement comes from removing the resident Node launcher.

## Terminal opening test

| Installed build | Median first footer | p90 first footer | Median idle RSS |
| --- | ---: | ---: | ---: |
| agentxcode 4.1.0 | 2.89 ms | 3.41 ms | 2.79 MiB |
| agentxcode 4.0.0 | 39.65 ms | 58.93 ms | 30.33 MiB |

Each invocation opened a 95 × 27 pseudoterminal with `TERM=xterm-256color`, an empty working directory and no model credentials. The timer started immediately before creating the pseudoterminal and forking, and stopped when terminal output included the version in the first frame. After another 80 ms the test added the resident sizes of the launcher and descendants from Linux `/proc`, sent Ctrl+Q and checked the exit status. The two builds alternated for one warm-up and 11 timed rounds each. Shared memory pages can be counted twice in the process-tree sum. This measures startup through terminal output. Terminal painting, typing, network latency and inference are separate.

## Shared commands across ten installations

All tools accepted `--version` and `--help`. The table compares the installed entry points including their normal launchers. Each time column gives median / p90 in milliseconds. Peak RSS gives the largest single-process resident set observed for either command, in MiB.

| CLI | Version | `--version` ms | `--help` ms | Peak RSS MiB |
| --- | --- | ---: | ---: | ---: |
| agentxcode | 4.1.0 | 1.53 / 3.84 | 1.39 / 2.00 | 1.77 |
| agentxcode | 4.0.0 | 44.26 / 55.54 | 43.91 / 52.19 | 28.32 |
| Codex | 0.180.0 | 53.00 / 76.13 | 48.42 / 103.42 | 29.19 |
| OpenCode | 2.6.7 | 115.05 / 181.89 | 97.27 / 112.90 | 83.38 |
| Kilo CLI | 7.11.3 | 1,048.22 / 1,358.05 | 1,332.93 / 1,446.03 | 188.17 |
| Gemini CLI | 0.74.1 | 2,113.95 / 2,519.38 | 2,102.51 / 2,401.88 | 189.65 |
| Qwen Code | 0.32.0 | 52.01 / 85.43 | 114.92 / 163.53 | 42.57 |
| Cline | 3.0.77 | 1,095.70 / 1,281.74 | 927.98 / 1,160.73 | 211.65 |
| Continue | 1.5.47 | 1,468.76 / 1,632.60 | 1,374.65 / 1,751.58 | 273.57 |
| Pi | 1.12.0 | 292.35 / 357.53 | 324.57 / 603.84 | 92.14 |

These are warm process launches on one shared host. Each project loads a different set of features before printing help. The results do not measure time to first model token, coding quality, cold starts, full-session memory or performance on other devices. No benchmark prompt or project files went to a model.

## Feature spot checks

The installed versions' help output exposed the following workflows. This is a sample of documented commands. Only the startup flags were timed.

| CLI | Workflows found in command help | Related agentxcode workflow |
| --- | --- | --- |
| OpenCode | Model list, resume a session, MCP management | `/models`, `/resume NAME` |
| Codex | Code review, resume, queue a message | `/review PATH`, `/resume NAME` |
| Kilo CLI | Provider-specific model lists, agents, session export | `/models PROVIDER`, local `/agent`, `/save NAME` |
| Gemini CLI | Model management, local Gemma routing, skills | `/connect local`, `/model ID` |
| Qwen Code | Noninteractive review, memory import, multi-agent boards | `agentxcode review PATH`, local `/memory` |
| Cline | Plan mode, context compaction | `/plan`, `/compact` |
| Continue | Read-only plan mode, resume, hub models | `/plan`, `/resume NAME`, `/providers` |
| Pi | Provider and model search, continue, resume | `/models PROVIDER FILTER`, `/sessions`, `/resume NAME` |

agentxcode focuses on a single local workspace, explicit provider choices and reviewed edits. This release omits MCP execution, shell execution, multi-agent orchestration, remote workspace hosting and hosted session sharing.

## Reproduce the startup comparison

The [Rust harness](scripts/bench.rs) ran on Linux 6.18.64 x86-64 with an AMD EPYC 9V74 CPU and Node.js 24.24.0. The 4.1.0 candidate was packaged from a local optimized GNU/Linux x64 build and installed with its normal install hook. Published Linux builds use static musl linking. Version 4.0.0 was installed from its published package. Different linking and npm script policies may change measurements.

The other packages were `@openai/codex`, `@opencode/cli`, `@kilocode/cli`, `@google/gemini-cli`, `@qwen-code/qwen-code`, `cline`, `@continuedev/cli` and `@earendil-works/pi-coding-agent` at the listed versions. They were installed in isolated npm prefixes with install scripts disabled. OpenCode, Kilo and Cline had their matching platform binaries linked from their official npm dependencies for the launcher. The harness verified output and exit status, used fresh home directories and empty workspaces, cleared inherited credentials and set opt-out flags for telemetry and updates.

One warm-up per CLI and flag preceded 11 serial, interleaved timed rounds. Standard output and error went to the null device during measurement. The clock covered spawn through exit. The nearest-rank p90 is the tenth sorted sample. Linux `wait4` reported peak RSS including waited-for descendants by maximum, unlike the summed idle memory in the terminal test. All 220 timed invocations exited successfully. See [raw samples](benchmarks/startup-4.1.0.tsv).

Run the harness from this checkout on Linux x86-64. Supply absolute paths for any other installed commands you want to compare.

```sh
rustc --edition 2024 -O scripts/bench.rs -o /tmp/agentx-bench-cli
/tmp/agentx-bench-cli agentxcode="$(command -v agentxcode)" codex="$(command -v codex)" \
  opencode="$(command -v opencode)" kilo="$(command -v kilo)" 2>samples.tsv
```
