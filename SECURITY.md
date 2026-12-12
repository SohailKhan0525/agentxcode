# Security

Use a trusted working directory and model provider. AgentX sends prompts and retained turns to the configured endpoint. /ask and /edit send a file you specify. Review code before saving and running it. There is no automatic shell execution. File checks reject hidden paths, links and paths outside the workspace. They do not provide an OS sandbox or protection from concurrent malicious filesystem changes.

Memory and saved sessions are plaintext under AGENTX_HOME or ~/.agentx-code. Protect the directory using your OS permissions. Do not paste secrets into the terminal. Avoid putting sensitive prompts in shell history. Report issues privately to the repository owner with redacted reproduction steps.
