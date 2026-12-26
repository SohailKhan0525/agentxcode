# agentxcode 4.2 security

## Choose a trusted destination

Local mode is the default. Startup, `agentxcode doctor`, `agentxcode providers`, local tools and bundled provider catalogs work offline. A provider key alone never selects a service.

- **Local models.** The HTTP client accepts `127.0.0.1`, `localhost` pinned to IPv4 loopback, and `[::1]`. Without a configured URL or local key, discovery checks ports 11434, 1234 and 8080 for model IDs. Another process can occupy a port. Start a trusted server, set `AGENTXCODE_BASE_URL` and `AGENTXCODE_MODEL`, and disable forwarding in the server if you require offline inference. Only the configured local base receives `AGENTXCODE_API_KEY`.
- **Remote models.** Select a provider through `/connect`, `/models`, `-m PROVIDER/ID` or `AGENTXCODE_PROVIDER`. The client verifies HTTPS certificates, bypasses environment proxies, rejects redirects and never retries a prompt with another provider. For a custom provider, verify the operator of `AGENTXCODE_REMOTE_URL` before supplying `AGENTXCODE_REMOTE_KEY`. A gateway can forward requests elsewhere.
- **Live listings.** Refresh or `--live` contacts the requested provider for IDs. OpenRouter, Hugging Face and NVIDIA public listings omit credentials. Other remote listings use that provider’s key. A listing cannot change the configured endpoint.

## Protect your keys and prompts

Enter a key only in the masked field opened by `/connect`, or supply its provider-specific environment variable before launch. A key entered there takes precedence for that provider and stays in process memory. agentxcode omits it from files, prompt recall and child environments. Switching providers, exiting or choosing **Forget session key** in `/settings` drops the session key. This leaves any environment key intact. Masking protects the on-screen field only. Clipboard history, compromised terminals and memory inspection can still expose a key. Rotate an exposed key.

The active model receives your prompt, retained turns and selected files. This includes files selected by the `ask`, `review` and `edit` CLI commands. Earlier turns may contain attachment text. `/btw` also sends context but leaves the side question and response out of subsequent turns. `/compact` sends context for summarization. Check provider pricing and retention rules. OpenAI requests set `store` to `false`, which cannot guarantee deletion of provider logs.

Check pasted prompts and stdin before using `agentxcode run -`. They can contain commands or `@file` references. Attachments are limited to six files or ranges and 64 KiB of selected text. Sensitive filename and token checks can miss secrets. Local Explore mode and `agentxcode agent` allow up to six automatic read-only lookups. Searches skip hidden paths and common build directories, scan up to 2,000 entries and return up to 100 hits. Keep secrets outside the project. Git ignore rules provide no access control.

## Review changes and external commands

Only Build can apply, undo or redo proposed file changes. Inspect the diff before saving. Whole-file mentions can become edit targets. Ranges such as `@main.rs#10-20` are read-only. Project file checks reject traversal, hidden paths, links, non-regular files and invalid UTF-8. Saves recheck originals and replace files individually. Rollback is best effort. Concurrent changes or a crash can interrupt a batch. Keep backups.

**Shell commands and editors run with your permissions, without a sandbox.** They can read credentials from files, use the network and modify files outside the project in any agent mode. Both start with a limited environment that omits provider keys. Trust the executable, search path, project and editor plugins before proceeding.

- `!command` requires interactive confirmation. The shell interprets the whole line, including pipes and redirections. Input is limited to 2,048 bytes, stdin is closed, and execution has a 30-second timeout and 64 KiB output cap. Cancellation cannot reverse side effects. The model has no shell tool. agentxcode keeps the command and output out of model context.
- `/editor` opens a private temporary draft with `VISUAL` or `EDITOR` without shell expansion. The editor may save backups or sync content. Inspect the returned draft before sending.

## Manage local data

Checkpoints, notes and Markdown exports are plaintext under `AGENTXCODE_HOME` (default `~/.agentxcode`). Use a private directory per user or account. Checkpoints are scoped by project and, for remote sessions, provider and endpoint. Accounts at the same endpoint share this scope.

`/new` clears active context but keeps recent sessions in memory. `/rename` saves a named checkpoint. Use **Ctrl+P → Delete saved session** to remove a checkpoint. Run `agentxcode memory forget KEY` to remove a note. `/export` creates a new local file under `exports/` without uploading it. Delete exports separately. `/copy` requests clipboard access through the terminal. Clipboard managers may retain the answer.

The npm preinstall script links or copies a bundled executable without downloading code. With `--ignore-scripts`, the package uses a Node launcher.

Report vulnerabilities privately to the repository owner. Redact sensitive paths, prompts, tokens and file contents.
