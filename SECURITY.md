# agentxcode security

Use a trusted working directory, a private state directory and a model server you control. The client accepts HTTP on 127.0.0.1, localhost (pinned to IPv4 loopback) or [::1]. It bypasses HTTP proxies and refuses redirects. An independent server may still log or forward requests. Use a downloaded model and disable any remote routing in that server.

Local browsing and notes never contact a model. Prompts, requested attachments and retained context reach the selected local server. An explicit `/agent` request allows up to six file lookups, including text searches. The scan skips hidden paths and common build directories, examines up to 2,000 entries and returns at most 100 hits. Git ignore patterns are not access controls. Keep sensitive data outside any project you let the model inspect.

Checkpoints and notes are unencrypted. Keep secrets out of prompts, notes, command history and files you attach. Use `/new` to discard current context. This leaves named checkpoints on disk. Use `/delete NAME` to remove a checkpoint and `/memory forget KEY` to remove a note. Only pipe trusted input to `run -` because it accepts slash commands.

Only code mode permits applying or reverting a project change. Review the full diff and test saved changes. File checks reject hidden paths, traversal, links, non-regular files and invalid UTF-8. Changes are checked against the original contents before writing. A save uses a temporary file and rename per path, with rollback on ordinary batch errors. A power failure or a second process changing files concurrently can interrupt a batch. These checks provide no operating-system sandbox. Keep backups or use version control.

Report security issues privately to the repository owner. Redact sensitive paths, prompts, tokens and file contents from reproduction steps.
