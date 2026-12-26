# agentxcode

A Rust terminal coding assistant. Choose a model, attach a file or a few lines, and review proposed edits before writing to disk. The interface, project tools and session storage run on your device.

## Install or upgrade

Use Node.js 22 or newer with npm. From a project directory, run

```sh
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode --version
agentxcode
```

Version **4.2.0** opens with the **AGENTXCODE** ASCII banner. Type `/` to see the slash menu. Use the arrow keys and Enter to choose an item, or type to filter. Esc closes a dialog.

**Try it without a model.** In a project without an `AGENTS.md`, run `/init` and choose **View diff**. To save or discard the proposal, press Ctrl+P and choose **Review changes**. Ctrl+P also lets you browse files, search project text and track tasks offline.

## Connect a model

1. Enter `/connect`. Choose **Local models**, **Local server URL** or a provider by name.
2. For a remote provider, enter your own API key in the masked field or use a key already in the environment. Pick a model. Read the prompt and choose **Use** to approve a new remote connection. Cancel is selected by default.
3. Send a short prompt. Use `/models` to switch models, filter the list by typing, or choose **Enter model ID** if your model is missing. F2 cycles recent choices within the same connection.

No account, inference credits or model weights are bundled. **Local is the default.** A remote service you select receives your prompts, retained context and attached files, and may charge for use. A key typed in the dialog stays in memory for that connection. Use **Ctrl+P → Forget session key** to return to local mode. This leaves environment variables unchanged. Never paste keys into chat, shell commands or project files.

### If your local server is offline

A connection refusal means there was no reachable server at the selected address. `/models` still offers setup and the built-in provider catalog. If your first prompt cannot find a local model, choose a provider, then press Enter to send the preserved draft.

For fully local chat, start a trusted server with downloaded weights and an OpenAI-compatible Chat Completions API. For example, load a model in Ollama, LM Studio or llama.cpp. Without a configured URL or local key, agentxcode tries loopback ports 11434, 1234 and 8080 in order. Use `/connect http://127.0.0.1:1234/v1` to select a specific server.

```sh
agentxcode doctor --json
agentxcode models local --live
agentxcode run "Explain how to write a regression test"
```

For a server without model discovery, set `AGENTXCODE_BASE_URL` and `AGENTXCODE_MODEL` before launching. Use an actual loaded model ID. The default base for a fixed ID is `http://127.0.0.1:11434/v1`. The optional `AGENTXCODE_API_KEY` is for the configured local base.

### Other providers

The offline catalog contains 1,060 provider and model combinations across 26 services, including Xiaomi MiMo. Some entries refer to the same underlying model. Check availability, pricing and chat support with the provider. `agentxcode providers` lists key variable names offline.

| Provider | API and credentials |
| --- | --- |
| `openai` | Responses with `OPENAI_API_KEY` and `store: false` |
| `anthropic` | Messages with `ANTHROPIC_API_KEY` |
| `gemini`, `mimo`, `openrouter`, `deepseek` | Chat Completions with `GEMINI_API_KEY`, `MIMO_API_KEY`, `OPENROUTER_API_KEY` or `DEEPSEEK_API_KEY` |
| `groq`, `xai`, `mistral`, `fireworks`, `together`, `cerebras`, `deepinfra`, `huggingface`, `qwen`, `zai`, `moonshot`, `perplexity`, `nvidia`, `sambanova`, `minimax`, `ollama-cloud`, `venice`, `chutes`, `nebius`, `scaleway` | Chat Completions with a provider-specific key |
| `custom` | Set `AGENTXCODE_REMOTE_URL` to a trusted HTTPS Chat Completions API base. Use the masked field or `AGENTXCODE_REMOTE_KEY`. |

Try `/models anthropic sonnet` to search the bundled list. **Refresh from provider** and `--live` request a current list over the network. Public listings for OpenRouter, Hugging Face and NVIDIA omit credentials. Other services can require a key or lack a listing endpoint. The client never retries a failed chat with a different provider.

For scripting, provision your key privately and use a supported ID. The following uses an example MiMo model.

```sh
agentxcode models mimo
agentxcode -m mimo/mimo-v2.6-flash run "Explain what a unit test checks"
```

You can also set `AGENTXCODE_PROVIDER` and `AGENTXCODE_MODEL` before starting. Passing a provider explicitly through flags or the environment opts in to that provider.

## Review a change

1. Choose **Plan** in `/agents`. Try `Explain @src/main.rs#3-20`. Type `@` at a word boundary to browse files. You can also paste a whole prompt with references like `@"file name.rs"`.
2. Switch to **Build** with Tab. Try `Update @README.md to explain how to run the tests` or `Create @NOTES.md with a testing checklist`. Whole-file references can be edit targets. Line ranges are read-only.
3. If the model returns a valid edit proposal, inspect the diff and choose **Apply changes** or **Discard changes**. Ctrl+P reopens **Review changes**. Check your tests after applying.
4. `/undo` reverses the latest eligible change or removes the latest conversation turn. `/redo` restores it. File reversals check that the contents still match. The session tracks up to six applied changes.

Each proposal accepts up to six paths and 64 KiB of UTF-8 file contents in each direction. Use existing parent directories. The model must return complete files in the requested format. Ordinary replies leave files unchanged. One-shot `run` previews disappear on exit.

## Commands and shortcuts

The slash menu uses 28 OpenCode command names. AgentXCode-specific project tools are in Ctrl+P and the shell CLI.

| Goal | Commands |
| --- | --- |
| Connect and choose a model | `/connect`, `/models` |
| Choose Build, Plan, Explore, Review or Debug | `/agents` |
| Prepare local project instructions | `/init` |
| Review a file or ask a temporary side question | `/review @file`, `/btw QUESTION` |
| Open a project or session | `/open`, `/cd DIRECTORY` |
| Start fresh or switch sessions | `/new`, `/clear`, `/sessions` |
| Save a named session or branch from a turn | `/rename NAME`, `/fork [N]` |
| Inspect context or ask the selected model to summarize it | `/timeline`, `/find TEXT`, `/usage`, `/compact` |
| Reverse or restore the last eligible operation | `/undo`, `/redo` |
| Edit the prompt, copy the latest retained answer or export Markdown | `/editor`, `/copy`, `/export` |
| Inspect or customize | `/status`, `/themes`, `/settings`, `/highlights`, `/help` |
| Quit | `/exit` |

- **Ctrl+P** searches all actions. **Ctrl+X** followed by **M**, **A**, **L**, **N**, **U**, **R**, **E** or **T** opens models, agents, sessions, new, undo, redo, editor or themes.
- **Tab** completes a slash command. In a normal prompt, Tab or Shift+Tab cycles Build and Plan. **Ctrl+J** inserts a newline. **PgUp/PgDn** scroll. **Esc** interrupts a request. **Ctrl+Q** exits.
- **Explore** allows a local model to make up to six project lookups. For other agents, attach the files you want to share.
- **!command** asks for permission to run your command once. **Run once** uses your own local permissions, without a sandbox. The model cannot invoke the shell. Shell output stays outside chat context. **/editor** launches your configured `VISUAL` or `EDITOR`. **/copy** needs a terminal with OSC 52 support.
- Set `NO_COLOR` for monochrome or `AGENTXCODE_REDUCED_MOTION=1` to disable the busy animation. Rendering sleeps when idle and updates changed cells during streaming.

Shell commands include `agentxcode [DIRECTORY]`, `agentxcode --agent plan`, `agentxcode run -` for trusted stdin, `agentxcode files`, `agentxcode grep TODO`, `agentxcode read PATH`, `agentxcode review PATH` and `agentxcode memory list`. One-shot input beginning with `!` is rejected.

## Data and scope

A conversation retains up to 16 turns and 128 KiB. Up to eight recent sessions stay in memory. Changing provider, server or key resets active context. A model switch within the same connection keeps it. Switching directories opens a clean draft and conversation. Use `/sessions` after returning to the original project to recover an earlier session. `/rename` explicitly saves the current conversation, including attached content and tasks, under a name. Reusing a name overwrites it. Checkpoints are scoped by project, and for remote use by provider and endpoint. Pending edits and undo history are temporary. `/export` writes Markdown in the exports directory. Notes are shared across projects. These files are plaintext under `AGENTXCODE_HOME` or `~/.agentxcode`. See [SECURITY.md](SECURITY.md).

**Changes from 4.1.** Replaced text-only provider setup and model lists with searchable dialogs. Moved custom slash actions to Ctrl+P and direct CLI commands. Added file mentions, side questions, local instructions, session switching and reviewed changes. Retained independent model providers. OpenCode Zen, Go, Kilo Gateway and their branded routes stay excluded. There is no hosted agentxcode backend or telemetry.

This is a Rust adaptation of selected workflows. See the [source comparison and omissions](https://github.com/SohailKhan0525/agentxcode/blob/main/UPSTREAM.md), [startup measurements](https://github.com/SohailKhan0525/agentxcode/blob/main/BENCHMARKS.md) and [credits](THIRD_PARTY.md).

## Platforms and builds

The npm package includes Linux, macOS and Windows binaries for x64 and ARM64, plus Android binaries for ARM64, ARMv7, x86-64 and x86. Use current Termux on Android, with projects in its private home directory.

```sh
pkg update
pkg install nodejs-lts npm
npm install -g @agent-qofeno/agentx-cli@latest
agentxcode
```

The application and animation run in Rust. The npm installer links or copies a packaged binary without downloading a runtime. The Node launcher is a fallback when install scripts are disabled. Tests and packaging also use JavaScript and shell. For a Node-free install, use a [native release](https://github.com/SohailKhan0525/agentxcode/releases) or build from source with stable Rust.

```sh
cargo install --locked --path .
cargo test --locked
npm run check
```

`npm run build` stages this machine's executable. `npm pack` then makes a single-platform development package. Release checks combine ten native builds and verify the tarball. Desktop jobs exercise both architectures. The Android NDK builds target API 24 with 16 KiB alignment. The x86 and x86-64 emulator jobs run Rust tests and CLI smoke checks. ARM Android builds are cross-compiled.
