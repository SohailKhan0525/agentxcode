# agentxcode roadmap

## Available in 4.2

The Rust TUI includes searchable provider and model pickers, masked session keys, local project exploration, file and line attachments, diff review, undo and redo, and local session exports. The interactive shell requires a separate confirmation. External commands run with your user permissions.

## Priorities for future releases

| Current limit | Next step |
| --- | --- |
| Applying a proposal accepts the whole batch. | Let users select individual files and hunks, then recheck the selected originals. |
| A crash can interrupt a multi-file save. | Add recoverable transactions and test interrupted writes. |
| Provider keys entered in the TUI expire on exit. | Evaluate opt-in operating-system credential storage while preserving session-only entry. |
| Terminal behavior varies by platform and assistive technology. | Expand physical-device tests for Android and desktop terminals, including screen readers, input methods and reduced motion. |

These priorities have no scheduled release dates. Hosted workspaces, bundled provider accounts and autonomous shell execution remain outside the current scope. See [SECURITY.md](SECURITY.md) for the existing safeguards and [UPSTREAM.md](UPSTREAM.md) for the workflows reviewed.
