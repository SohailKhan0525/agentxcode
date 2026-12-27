# Model variants in AgentXCode

The Rust model picker opens the variant list whenever a model advertises choices, including after a previous choice was saved. The footer shows the default when the model supports variants and no explicit variant is set.

`/variants`, `/variant`, `/thinking` and `/effort` accept an optional variant ID. Without an ID they immediately open the picker. `/modelinfo` shows the current choice locally. A rejected ID leaves the selection unchanged.

The root `--model` flag accepts the same `provider/model#variant` syntax as `run`. A mismatched model or variant keeps an automatic startup prompt as a draft. `models --variants` includes explicit choices alongside the standard model list. The plain `models` output stays compatible with existing scripts.
