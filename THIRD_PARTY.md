# Credits and licenses

agentxcode adapts the centered home layout, prompt placement and responsive spacing from [OpenCode v2.6.7](https://github.com/anomalyco/opencode/blob/v2.6.7/packages/tui/src/routes/home.tsx). The wordmark, widgets, input handling, animation, file editing and model clients are implemented here in Rust.

The terminal uses a subset of OpenCode command names. [UPSTREAM.md](https://github.com/SohailKhan0525/agentxcode/blob/main/UPSTREAM.md) identifies the source revisions and workflows reviewed, including Codex command handling and Kilo Code provider selection. The projects are independent. Their runtimes and hosted services are excluded.

[NOTICE.txt](NOTICE.txt) contains dependency notices. The following notice applies to the adapted home layout.

MIT License

Copyright (c) 2025 opencode

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Model catalog

The offline model IDs in [src/catalog.txt](src/catalog.txt) were selected from the [models.dev](https://github.com/anomalyco/models.dev) catalog. Each entry is a text-capable model ID paired with a provider. The application embeds this snapshot and reads no remote configuration at startup. Service endpoints and environment variable names are maintained separately in [src/providers.rs](src/providers.rs).

MIT License

Copyright (c) 2025 models.dev

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
