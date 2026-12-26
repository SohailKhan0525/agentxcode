# Startup and memory comparison

The 4.2.0 candidate displayed the opening screen in a median **2.92 ms** with **2.88 MiB** of idle process memory on one Linux x64 host. The published 4.1.0 package used less memory and started faster in this run. The builds used different Linux linkers. See the methodology below before drawing conclusions about the cost of the new features.

## Terminal opening test

| Installed build | Median first footer | p90 first footer | Median idle RSS |
| --- | ---: | ---: | ---: |
| agentxcode 4.2.0 candidate | 2.92 ms | 8.40 ms | 2.88 MiB |
| agentxcode 4.1.0 published | 2.22 ms | 4.25 ms | 2.14 MiB |

Each invocation opened a 95 × 27 pseudoterminal with `TERM=xterm-256color`, an empty working directory and no model credentials. The timer started immediately before creating the pseudoterminal and forking, and stopped when terminal output included the version in the first frame. After another 80 ms the test added the resident sizes of the launcher and descendants from Linux `/proc`, sent Ctrl+Q and checked the exit status. The two builds alternated for one warm-up and 11 timed rounds each. Shared memory pages can be counted twice in the process-tree sum. This measures startup through terminal output. Terminal painting, typing, network latency and inference are separate.

## Shared commands across ten installations

All tools accepted `--version` and `--help`. The table compares the installed entry points including their normal launchers. Each time column gives median / p90 in milliseconds. Peak RSS gives the largest single-process resident set observed for either command, in MiB.

| CLI | Version | `--version` ms | `--help` ms | Peak RSS MiB |
| --- | --- | ---: | ---: | ---: |
| agentxcode | 4.2.0 | 2.19 / 5.30 | 1.36 / 1.51 | 1.84 |
| agentxcode | 4.1.0 | 0.80 / 4.47 | 0.50 / 0.68 | 1.25 |
| Codex | 0.180.0 | 53.56 / 73.12 | 51.07 / 63.92 | 29.44 |
| OpenCode | 2.6.7 | 112.50 / 139.31 | 113.46 / 128.86 | 85.38 |
| Kilo CLI | 7.11.3 | 1,302.87 / 1,902.37 | 1,367.13 / 1,538.20 | 189.07 |
| Gemini CLI | 0.74.1 | 2,138.95 / 2,539.74 | 2,223.79 / 2,415.76 | 189.91 |
| Qwen Code | 0.32.0 | 55.60 / 64.66 | 98.73 / 120.05 | 42.57 |
| Cline | 3.0.77 | 1,127.44 / 1,431.80 | 1,128.06 / 1,444.04 | 221.97 |
| Continue | 1.5.47 | 1,696.02 / 1,836.05 | 1,639.72 / 1,903.18 | 273.73 |
| Pi | 1.12.0 | 304.37 / 462.06 | 375.90 / 602.83 | 92.25 |

These are warm process launches on one shared host. Each project loads a different set of features before printing help. The results do not measure time to first model token, coding quality, cold starts, full-session memory or performance on other devices. No benchmark prompt or project files went to a model.

## Feature spot checks

The installed versions' help output exposed the following workflows. This is a sample of documented commands. Only the startup flags were timed.

| CLI | Workflows found in command help | Related agentxcode workflow |
| --- | --- | --- |
| OpenCode | Model list, resume a session, MCP management | `/models`, `/resume NAME` |
| Codex | Code review, resume, queue a message | `/review PATH`, `/resume NAME` |
| Kilo CLI | Provider-specific model lists, agents, session export | `/models PROVIDER`, `/agents explore`, `/export` |
| Gemini CLI | Model management, local Gemma routing, skills | `/connect local`, `/models` |
| Qwen Code | Noninteractive review, memory import, multi-agent boards | `agentxcode review PATH`, `agentxcode memory list` |
| Cline | Plan mode, context compaction | `/agents plan`, `/compact` |
| Continue | Read-only plan mode, resume, hub models | `/agents plan`, `/resume NAME`, `agentxcode providers` |
| Pi | Provider and model search, continue, resume | `/models PROVIDER FILTER`, `/sessions`, `/resume NAME` |

agentxcode focuses on a single local workspace, explicit provider choices and reviewed edits. This release omits MCP execution, model-initiated shell commands, multi-agent orchestration, remote workspace hosting and hosted session sharing.

## Reproduce the startup comparison

The [Rust harness](scripts/bench.rs) ran on Linux 6.18.64 x86-64 with an AMD EPYC 9V74 CPU and Node.js 24.24.0. The 4.2.0 candidate was packaged from a local optimized GNU/Linux x64 build and installed with its normal install hook. Published Linux builds use static musl linking. Version 4.1.0 was installed from its published package. The candidate was measured before the final project navigation and highlights commands were added. Different linking and npm script policies may change measurements.

The other packages were `@openai/codex`, `@opencode/cli`, `@kilocode/cli`, `@google/gemini-cli`, `@qwen-code/qwen-code`, `cline`, `@continuedev/cli` and `@earendil-works/pi-coding-agent` at the listed versions. They were installed in isolated npm prefixes with install scripts disabled. OpenCode, Kilo and Cline had their matching platform binaries linked from their official npm dependencies for the launcher. The harness verified output and exit status, used fresh home directories and empty workspaces, cleared inherited credentials and set opt-out flags for telemetry and updates.

One warm-up per CLI and flag preceded 11 serial, interleaved timed rounds. Standard output and error went to the null device during measurement. The clock covered spawn through exit. The nearest-rank p90 is the tenth sorted sample. Linux `wait4` reported peak RSS including waited-for descendants by maximum, unlike the summed idle memory in the terminal test. All 220 timed invocations exited successfully. See [raw samples](benchmarks/startup-4.2.0.tsv) and the [previous comparison](benchmarks/startup-4.1.0.tsv).

Run the harness from this checkout on Linux x86-64. Supply absolute paths for any other installed commands you want to compare.

```sh
rustc --edition 2024 -O scripts/bench.rs -o /tmp/agentx-bench-cli
/tmp/agentx-bench-cli agentxcode="$(command -v agentxcode)" codex="$(command -v codex)" \
  opencode="$(command -v opencode)" kilo="$(command -v kilo)" 2>samples.tsv
```
