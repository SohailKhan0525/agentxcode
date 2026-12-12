# AgentX Code

One terminal workspace for planning, asking questions and reviewing changes. AgentX runs in a single Node.js process with no external CLI installs, no engine selection and no npm runtime dependencies.

## Start

Use Node 22 or newer in an interactive terminal.

```sh
npm install -g @agent-qofeno/agentx-cli@beta
agentx
```

Try **Ctrl+P**, type `fi`, then press Tab and Enter to list project files. Type a slash prefix to filter commands. Esc clears the draft. Use PgUp/PgDn for scrollback, Ctrl+C to stop a request and Ctrl+Q to exit. Both `agentx open` and `agentx tui` open this same screen. The former backend commands and flags have been removed.

### Connect a model

Set OPENAI_API_KEY in your environment for the default OpenAI endpoint. AGENTX_MODEL defaults to gpt-4.1-mini. For another streaming Chat Completions provider set AGENTX_BASE_URL (include the API version path), AGENTX_MODEL and AGENTX_API_KEY. Loopback HTTP can run without a key. Example for an already running local server in a POSIX shell:

```sh
AGENTX_BASE_URL=http://127.0.0.1:1234/v1 AGENTX_MODEL=local-model agentx
```

Replace local-model with the server's model ID. Run `agentx doctor --json` to check configuration offline or `agentx run "Explain atomic writes"` to stream a single answer. Local commands work without a provider.

## Review a change

1. Inspect a file with `/read src/main.mjs`.
2. Use `/plan` and `/ask src/main.mjs | How can we simplify the CLI?`.
3. Switch to `/code` and enter `/edit src/main.mjs | Improve the help text`.
4. Inspect `/diff`. Save with `/apply` or discard with `/drop`. Use `/revert` to reverse the last save in this session if the file still matches.

Edits replace a single existing UTF-8 file up to 16 KiB. The comparison shows the changed span between common leading and trailing lines. Starting another model request discards the preview. Run project tests yourself after edits.

## Command guide

| Workflow | Commands |
| --- | --- |
| Local navigation | /files [filter], /grep text, /outline path, /lines 3-12 path, /stats path, /hash path |
| Conversation | /timeline, /find text, /last, /context, /undo, /redo, /trim N (keep last N turns) |
| Explore an alternative | /fork N (keep first N turns), /back (restore one original branch) |
| Local checkpoints | /save name, /sessions, /resume name, /delete name |
| Tasks | /todo text, /tasks, /done N |
| Local notes | /memory set key value, /memory list, /memory search term, /memory get key, /memory forget key, /memory stats |
| Display | /theme reef, /theme iris, /theme ember, /motion off, /motion on, /clear, /status, /help |
| Reset | /new clears active context, tasks and undo state. /model ID resets context and switches model. |

The transcript holds 48,000 characters. Model context retains up to eight complete exchanges and 32,000 characters. /clear only clears the screen. Local search scans up to 500 entries and displays up to 80 matches, skipping hidden and common build folders. /outline uses simple declaration patterns. Commands run on demand. Only changed terminal rows redraw and the activity indicator sleeps when idle. Set NO_COLOR or AGENTX_REDUCED_MOTION=1 to customize rendering.

## Privacy and development

Ordinary prompts and retained context go to the selected model. Only /ask and /edit attach a file. /ask content can persist in subsequent turns and saved checkpoints. Save only trusted data. Checkpoints are plaintext, scoped by working directory, and overwrite the same name. Local notes are shared across projects. See [security](SECURITY.md).

Run `npm run check` and `npm pack --dry-run`. CI tests Node 22 and 24 on Ubuntu, Windows and macOS. This standalone beta implements selected workflows from the three projects. See [roadmap](ROADMAP.md) for gaps.
