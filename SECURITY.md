# agentxcode security

## Choose a trusted destination

Local mode is the default. Startup, `doctor`, project browsing, local notes, `/providers` and bundled provider catalogs work offline. Merely setting a provider key does not select a provider.

For local models, the client accepts HTTP on `127.0.0.1`, `localhost` pinned to IPv4 loopback, or `[::1]`. Without an explicit URL or local key, discovery checks ports 11434, 1234 and 8080. It requests model IDs, then pins the first nonempty compatible server in the session. A local process can impersonate a server on an unused port. For sensitive work, start a server you control, set `AGENTXCODE_BASE_URL` and `AGENTXCODE_MODEL` explicitly and check the destination before chatting. If you require offline inference, use downloaded weights and disable remote routing in the model server itself. A loopback server can independently log or forward requests.

Opt into remote chat with `/connect NAME`, `/model NAME ID` or `AGENTXCODE_PROVIDER` plus a model ID. Remote requests use certificate-verified HTTPS. All model clients bypass environment proxies and reject redirects. If your network intercepts TLS, connections may fail. The client has no certificate-verification bypass. There is no automatic failover from one provider to another.

Each provider uses a dedicated environment key. `AGENTXCODE_API_KEY` is reserved for the configured local base. A custom service has a separate URL and key. Use only trusted HTTPS domains, never embed secrets in URLs, and check who runs a gateway before using it. Blocking known branded routes cannot identify every service behind a third-party proxy. The offline catalog supplies names only. It cannot alter the configured endpoints.

A live provider listing requires `--live` and sends a model-list request. OpenRouter, Hugging Face and NVIDIA public listings omit credentials. Other providers may require the corresponding key. Browsing a list never switches the active provider.

## Control what leaves your device

A prompt sends retained conversation context to the active model. `/ask`, `/review PATH` and `/edit` send the selected files. `/create` sends the requested names and instructions. `/compact` sends current context for summarization. Follow your provider’s terms, pricing and data retention rules. OpenAI requests set `store` to `false`. This option cannot guarantee deletion of provider logs.

Switching providers resets the active context, tasks and edit history. Resolve any pending proposal first. Local checkpoints keep their existing paths. Remote checkpoints are separated by working directory, provider and endpoint. Users of the same service and machine account share that scope. Prefer a private `AGENTXCODE_HOME` for each user or account.

Automatic read-only `/agent` investigation is local only. An explicit request permits up to six lookups, including text searches. The scan skips hidden paths and common build directories, examines up to 2,000 entries and returns at most 100 hits. Git ignore patterns provide no access control. Keep sensitive data outside any project you let a model inspect.

## Protect credentials and files

Checkpoints and notes are unencrypted. Keep credentials out of prompts, command history and attached files. Use private environment variables or a local secret manager. The TUI masks common credential patterns in provider commands and omits configuration commands from recall. This is a best-effort check. Never rely on it to recognize every token. If a key is exposed, revoke and rotate it.

Use `/new` to discard active context. Named checkpoints remain on disk. `/delete NAME` removes a checkpoint and `/memory forget KEY` removes a note. Only pipe trusted input to `run -` because it accepts slash commands.

Only code mode permits applying or reverting a project change. Review the full diff and test saved changes. File checks reject hidden paths, traversal, links, non-regular files and invalid UTF-8. Changes are checked against the original contents before writing. A save uses a temporary file and rename per path, with rollback on ordinary batch errors. A power failure or a second process changing files concurrently can interrupt a batch. These checks provide no operating-system sandbox. Keep backups or use version control.

The npm preinstall script links or copies the executable already inside the package. It performs no download. With `--ignore-scripts` the package uses a Node launcher. The application includes no shell execution tool.

Report security issues privately to the repository owner. Redact sensitive paths, prompts, tokens and file contents from reproduction steps.
