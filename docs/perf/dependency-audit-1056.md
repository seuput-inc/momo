# Dependency audit for #1056

The baseline is `810496d7f` on macOS arm64 with Bun 1.4.5. Both builds used the same toolchains. Sharing the ZIP reader saved 84,108 bytes. The updated A2UI surface chunk grew by 28,419 bytes. Across all 417 JavaScript assets the net saving was 61,275 bytes, with no change on the phone's first screen. These measurements cover emitted JavaScript. Installer size and startup time were outside the comparison.

| Measure | Before | After |
| --- | ---: | ---: |
| Direct npm production / development | 42 / 26 | 41 / 26 |
| Production paths in `bun.lock`, including optional dependencies and required peers | 328 | 327 |
| All Bun lock paths / distinct name and version pairs | 876 / 852 | 875 / 851 |
| npm entries in the generated notices | 315 | 314 |
| Cargo member dependency declarations | 540 | 521 |
| Package records across six Cargo locks / distinct name and version pairs | 1,611 / 1,018 | 1,599 / 1,015 |
| Multi-version crate names, summed across the six locks | 119 | 115 |
| Crate entries across five binary notices / distinct entries | 951 / 597 | 932 / 585 |
| Phone first screen, raw bytes in 15 scripts | 2,102,200 | 2,102,200 |
| Renderer JavaScript, raw bytes across all assets | 16,884,932 | 16,823,657 |
| JSZip chunk, raw bytes | 186,257 | 102,149 |
| Chart.js vendor chunk, raw bytes | 211,717 | 209,918 |
| Chart.js vendor and shared chart code combined, raw bytes | 215,342 | 214,289 |
| A2UI `SurfaceView` chunk, raw bytes | 424,029 | 452,448 |

`bun run build` measures the phone's static import graph, including the classic scripts in `web.html`. The limit remains 2,110,000 bytes. The new checks cover both Zod generations, the A2UI engine, Chart.js, JSZip and the Markdown writer. The ZIP reader must appear once. The [Markdown parser equivalence tests](../../src/renderer/lib/remark-parse-syntax.test.ts) still compare GFM and math against the stock plugins.

The production chunks from both builds produced identical results in the browser on a Korean-named ZIP entry and [Word, Excel and PowerPoint fixtures](../../e2e/file-viewer-fixtures.ts), including spreadsheet formats, notes and embedded image sizes. Separate browser checks covered the chart at a 390-pixel viewport in light and dark themes and live formatting of numeric input.

## JavaScript review

All 68 original direct entries had a consumer, including CSS, CLI entry points, build configuration and tests. The table groups them by the code that would need a replacement.

| Area | Original direct entries | Decision |
| --- | --- | --- |
| A2UI and validation | `@a2ui/web_core`, `zod` | Pin the engine to 0.19.1. Keep Momo's own schemas on Zod 4. |
| Charts | `chart.js`, `react-chartjs-2` | Remove the React wrapper. One [ChartCanvas](../../src/renderer/components/common/ChartCanvas.tsx) handles the four chart types, legend state, updates and unmount for Insights and A2UI. |
| Documents | `jszip`, `docx-preview`, `pdfjs-dist` | Resolve bare JSZip imports to its source entry. The archive viewer already imports its internal reader. Both paths now share the reader and compression code. Keep the Word and PDF renderers. |
| Editing | `@codemirror/commands`, `@codemirror/lang-json`, `@codemirror/lang-markdown`, `@codemirror/view`, `diff`, `yaml` | Keep language support, key bindings, patch creation, word diffs and round-trip YAML editing. The stock setup helper also reads YAML. |
| Markdown | `react-markdown`, `rehype-raw`, `rehype-sanitize`, `rehype-katex`, `katex`, `highlight.js` | Keep parsing, sanitization, highlighting and the lazy formula renderer. |
| Parse-only extensions | `mdast-util-gfm`, `mdast-util-math`, `micromark-extension-gfm`, `micromark-extension-math`, `micromark-factory-space`, `micromark-util-character` | Keep #1047's parser split and the custom math tokenizers. |
| Terminal | `@xterm/xterm`, `@xterm/addon-fit`, `@xterm/addon-search`, `@xterm/addon-web-links`, `@xterm/addon-webgl` | Keep sizing, search, link detection and the optional GPU renderer. A local fit implementation would depend on private cell metrics. |
| Interface | `react`, `react-dom`, `zustand`, `@tanstack/react-virtual`, `@dnd-kit/core`, `@dnd-kit/sortable` | Keep rendering, stores, scroll measurement and drag interactions. |
| Visuals | `lucide-react`, `@fontsource-variable/geist`, `@fontsource/jetbrains-mono`, `mermaid`, `three`, `qrcode-generator` | Keep the icon and font assets, diagram and model viewers, and offline QR rendering. |
| Build and packaging | `electron`, `electron-builder`, `electron-vite`, `vite`, `@tailwindcss/vite`, `tailwindcss`, `postcss`, `sharp` | Keep build, asset generation, packaging and compatibility checks. Electron is a development dependency. |
| Types and lint | `@biomejs/biome`, `typescript`, `@typescript/typescript6`, `@types/bun`, `@types/react`, `@types/react-dom`, `@types/three`, `@types/ws`, `micromark-util-types` | Keep the TypeScript 7 checker and the TypeScript 6 compiler API used by the repository's syntax-tree checks. |
| Test and tooling | `vitest`, `linkedom`, `@playwright/test`, `axe-core`, `ws` | Keep the component, browser and accessibility harnesses and the WebSocket clients that need custom headers. |
| Markdown development entries | `remark-gfm`, `remark-math`, `remark-parse`, `unified` | Keep the comparison parsers. The rich editor also imports the last two at runtime, already in the production graph through `react-markdown`. |

The nine multi-version names on production paths all span major versions. They are `@types/unist`, `commander`, `cose-base`, `layout-base`, `d3-array`, `d3-path`, `d3-shape`, `internmap` and `zod`. The full lock has 36 multi-version names. The patch-level duplication of `@napi-rs/wasm-runtime` includes a copy bundled with Tailwind's WebAssembly package.

### Why the A2UI engine stays

The [Rust validator](../../native/momo/crates/agentctl/src/agentctl/service/a2ui.rs) and stock bridge check tool messages. Replacing the engine would also require a compatible interactive runtime. Momo already supplies [all 34 React views](../../src/renderer/lib/a2ui/views/NodeView.tsx), so upstream Lit control styling does not ship.

| Consumer | What it uses from `@a2ui/web_core` |
| --- | --- |
| [Transcript session](../../src/renderer/lib/a2ui/session.ts) | `MessageProcessor`, `DataModel` and relaxed validation for streaming, answer replay, errors and action delivery. |
| [Surface](../../src/renderer/lib/a2ui/views/SurfaceView.tsx), [properties](../../src/renderer/lib/a2ui/views/props.ts) and [signals](../../src/renderer/lib/a2ui/use-signal.ts) | `NodeResolver`, `ResolvedBinding`, writable bindings and signal subscriptions for expressions, repeated children and live updates. |
| [Local prompts](../../src/renderer/lib/a2ui/prompt-surfaces.ts) | `ComponentModel` and `SurfaceModel` for local choices and text input. |
| [Catalog](../../src/renderer/lib/a2ui/catalog.ts) | `required`, `regex`, `length`, `numeric`, `email`, `formatString`, `formatNumber`, `formatCurrency`, `formatDate`, `pluralize`, `and`, `or` and `not`. Momo supplies its own HTTP(S) handler for `openUrl`. |
| [Schema generator](../../scripts/gen-a2ui-schema.ts) | The upstream v1.0 message and common type schemas, merged with Momo's catalog for both tool validators. |

The [0.18 and 0.19 release notes](https://github.com/a2ui-project/a2ui/blob/npm/web_core/v0.19.1/typescript/core/web_core/CHANGELOG.md) cover numeric text input, strict validation results, primitive text bindings, array lengths, atomic data writes, identifier checks, regex checks and a 10,000-node expansion limit. Momo reattaches the engine's numeric text adapter when binding functions to its own catalog. The generator now resolves the host catalog in v1.0 wire schemas, preserving checks on nested calls and the system `@index` branch. The bridge checks Unicode identifiers and references directly for [compatibility with older OMP validators](../../scripts/tooling/bridge-a2ui.test.ts).

## Rust review

The count covers 26 packages in 28 manifests. A package in two locks counts twice in the totals and once in the distinct count. A multi-version name is counted once per lock with multiple versions. Binary notices cover the union of macOS and Windows release dependencies for each binary, excluding build and test dependencies. Each member dependency counts once per table, including target, build and test declarations. The shared workspace version table is excluded.

Before and after the changes, `cargo metadata --locked --offline --all-features` matched every locked name, version and source, including optional and target-specific dependencies. All dependency edges resolved. Local compilation and tests covered macOS.

For each lock, `cargo tree --locked -d` identifies duplicate versions. Each graph below counts distinct package names and versions reachable from the specified root with `-e normal,build`. The last column counts names resolved at more than one version in that same graph.

| Root | Lock records | macOS packages | Multi-version names |
| --- | ---: | ---: | ---: |
| `ai-memory-cli` | 543 → 536 | 331 → 312 | 15 → 11 |
| `momo-core` | 327 → 327 | 252 → 252 | 11 → 11 |
| `momo-shell` | 91 → 89 | 61 → 59 | 2 → 1 |
| `momo-tauri-shell` | 504 → 503 | 266 → 265 | 8 → 7 |
| `shell-policy-fixture` | 91 → 89 | 84 → 82 | 0 → 0 |
| `momo-shell-preview` | 55 → 55 | 49 → 49 | 0 → 0 |

- Core drops direct `momo-checks` and test-only `time`, and keeps `yaml-edit` only in its test table. Other consumers still use the checks library.
- The shell and policy fixture keep `aes-gcm`'s AES and allocation features. The existing nonce source remains `getrandom`. SHA-1 and SHA-2 use just the required digest functionality. The shell and fixture locks lose `const-oid 0.10.3` and `rand_core 0.10.1`. The Tauri lock loses the latter and keeps the former for build tooling.
- Memory drops unused direct `anyhow` in LLM, store and wiki, `tower-http` in CLI, `uuid` in hooks, `thiserror` in web and test-only `tower` in wiki. CLI keeps `tower` for tests and MCP moves `rusqlite` to tests. Redundant test declarations disappear for CLI `tempfile`, consolidate `uuid`, web `tower` and MCP `ai-memory-core`, `ai-memory-store`, `ai-memory-wiki`, `flate2`, `tar` and `tempfile`.
- Memory uses Askama without unused filters, Refinery with SQLite, Crossterm with Windows, events and bracketed paste, and Sysinfo with `system`. The memory lock loses `convert_case`, `derive_more`, `derive_more-impl`, `humansize`, `serde_spanned 1.1.3`, `toml 1.2.1` and `toml_writer 1.2.0`. Optional tools retain some packages, including Rayon, outside the shipped memory CLI.

## Remaining risk and follow-up

On 2026-12-26, before and after the change, `bun audit --production` reported one high finding and `bun audit` reported 32 total (24 high, 8 moderate). Both commands exited with code 1. `bun audit fix --dry-run` found no compatible update. The [Zod advisory](https://github.com/advisories/GHSA-mrhx-c7xc-m3w5) still applies to 3.25.76. The direct dependency is 4.6.7. Version 0.19.1 restores Zod 3 after [a binding regression on Zod 4](https://github.com/a2ui-project/a2ui/issues/4941). A shared 256 KiB cap now bounds each new renderer envelope before validation as well as the full tool call on the host. This reduces exposure while the advisory remains open. Development findings concern `domutils`, `minimatch`, `semver` and `tar`.

`cargo audit` reported zero vulnerabilities in each set of six locks against the same 1,691-entry [RustSec snapshot](https://github.com/RustSec/advisory-db/tree/bc59f0e1a3b483937cc168f612e1fee83e0216ec). The six existing warnings are unchanged. Memory has maintenance warnings for `chrono` and `paste` and an unsoundness warning for `git2`. Tauri has maintenance warnings for `chrono` and `proc-macro-error` and an unsoundness warning for `glib`.

| Candidate | Evidence needed before another change |
| --- | --- |
| `@a2ui/web_core` and Zod | Recheck [dynamic list binding](https://github.com/a2ui-project/a2ui/issues/4941), numeric fields, answers and replay when upstream supports a patched Zod. |
| `git2` and `glib` | Test the memory store with `git2` 0.22 or newer and vendored libgit2. Track `glib` 0.20 or newer through Tauri's platform dependencies. |
| ZIP and OOXML previews | Compare the [bounded Rust reader](../../native/momo/crates/base/src/fs/preview.rs) with archive and Office fixtures, including remote files. Word preview still consumes JSZip. |
| `diff` | Compare Rust patch and word boundaries, Unicode, missing final newlines and paired-device transfer cost. |
| YAML editing | Compare comment and layout preservation in the editor and setup helper before consolidating on Rust. |
| `reqwest` 0.12 / 0.13 | Align MCP and memory clients while retaining certificate stores, proxy behavior, streaming and the TLS provider. |
| `tokenizers` 0.22 / 0.23 | Verify the optional model and evaluation paths together. Keep platform-specific dependency versions selected by upstreams until their requirements overlap. |
