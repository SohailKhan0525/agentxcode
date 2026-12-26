# AgentXCode native terminal differences

The fork keeps upstream commands, shortcuts, plugin identifiers, theme keys and project configuration filenames. Global storage uses the agentxcode directory. The upstream cell fixtures remain a reference for unchanged behavior. These intentional presentation and service changes have separate assertions.

## Opening and leaving the terminal

The Rust home screen uses a two-tone ASCII AGENTXCODE wordmark. With 59 usable columns and 16 rows it fits on one line of letters. With 29 usable columns and 21 rows it stacks AGENT over XCODE. Otherwise a one-row name fits the remaining columns. Below ten rows the prompt gets the space. The notification width follows this layout. The exit summary reuses the same text. Mini keeps its compact splash and shows the AgentXCode command to continue.

Terminal titles, notices, approval text, setup instructions, help links, stats, restart and update messages use the fork's name. Theme labels use agentxcode and agentxcode-classic while preserving their stored keys. Spinner measurements cache the widest frame until the frames change. Reapplying an unchanged shimmer color preserves its animation clock.

## Model selection and connection

The hosted provider IDs are opencode and opencode-go. Neither appears in the connection dialog, even with stored credentials. The main and mini model pickers omit those providers. Model indexing, restored selections and fallback selection skip them, including when a previous server advertises them. Other providers, configured servers, free model tags, favorites and normal authentication flows remain available. With no connection and no eligible free models, /models opens the same integration picker as /connect.

## Usage and recovery

The native client no longer automatically loads hosted workspace limits on selection. It keeps the explicit /usage command and displays budgets that name a supported model. The former gateway-wide allowance, subscription meters, Console billing links, renewal actions, daily upgrade dialog and animated promotion were removed. A live free-limit failure still restores an empty prompt and offers /connect and /models. Legacy subscription failures show the ordinary provider error. No error metadata can produce a hosted billing action.

## Replaying the original terminal recordings

The original scenarios and screens stay in place. Changed screens have their own references under
`parity/fixtures/agentxcode`. These compare individual cells without the original deviation budget.
Masks still cover variable data, including the randomized example that moved with the taller banner.
The working directory click follows the link down one row. The native subagent popup preserves its
selection when filters change, so replay moves up to the parser child before opening the recorded session.

With the parser child selected correctly, the shell tab in E.13b opens the native X04 popup.
Like the other three tab views, it dims the underlying session and differs from the inline drawer in
2,712 cells. At most 239 can have different glyphs. Replay also checks the tabs, the highlighted
`bun run build --watch` command and the kill shortcut on their expected rows. Closing the directory
dialog in E.20 leaves the pointer over the link, so the reference includes its hover color.
