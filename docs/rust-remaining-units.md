# Rust migration status and runtime ownership

**v0.18.30.** The packaged desktop starts natively. The original inventory of a JavaScript main process is closed. The remaining mixed files are shared with stock omp or its Bun helpers. For startup, IPC and package checks see [Native desktop boot](rust-node-removal.md).

## 1. Where to look

The [Cargo workspace](../native/momo/Cargo.toml) includes the following ten packages. The core re-exports modules from other crates, so a Rust reference through `crate::` in the core does not necessarily identify the module's source folder.

| Package | Responsibility |
| --- | --- |
| [`momo-base`](../native/momo/crates/base/src/) | Files, Git, disk saves, process primitives, IPC and wire types |
| [`momo-services`](../native/momo/crates/services/src/) | Stock worker supervision, terminals, SSH, memory services, logs, archives and browser integration |
| [`momo-agent`](../native/momo/crates/agent/src/) | Agent adapters, accounts, usage, processes, preferences, turn resume and tab memory |
| [`momo-agentctl`](../native/momo/crates/agentctl/src/) | Tab sidecars, agent control, control socket, bot journals, session catalog and schedules |
| [`momo-remote`](../native/momo/crates/remote/src/) | Paired devices, byte relays, web server, routing and page pushes |
| [`momo-core`](../native/momo/crates/core/src/) | Binary and library that compose the services, own the pool and hubs, and dispatch desktop and paired requests |
| [`momo-cli`](../native/momo/crates/cli/src/) | The `momo` executable and its control protocol client |
| [`momo-checks`](../native/momo/crates/checks/src/) | Check inputs, persistence, execution, result reuse and resource monitoring |
| [`momo-shellenv`](../native/momo/crates/shellenv/src/) | Login environment and installed browser locations shared by the core and shell |
| [`momo-sysproxy`](../native/momo/crates/sysproxy/src/) | System proxy resolution on macOS and Windows |

Three sibling packages are explicitly excluded from this workspace. [`momo-tauri-shell`](../native/momo/crates/tauri-shell/Cargo.toml) hosts the app and depends on [`momo-shell`](../native/momo/crates/shell/Cargo.toml) for shared shell and launcher code and [`momo-shell-preview`](../native/momo/crates/shell-preview/Cargo.toml) for the Preview browser connection. The [Tauri build](../scripts/build-tauri.ts) stages the desktop separately from the [native CLI and core build](../scripts/build-native.ts).

### 1.3 How to classify a change

The inventory uses four criteria from the migration. Move an operation with its callers when (a) callers can await it, (b) it owns host I/O, (c) no caller depends on synchronously observing its state and (d) the change preserves one implementation of the stock, page or shared rule. Keep the live agent's APIs in their runtime. When a boundary changes, check cancellation, ordering and error parity along with successful results.

For example, [native stock supervision](../native/momo/crates/services/src/stock/) owns process lifetime and timeouts. [Worker dispatch](../resources/gui-bridge/stock-helper/dispatch.ts) serializes stock mutations and can withdraw queued requests. Moving that queue across the process boundary would change when a request can be cancelled.

## 2. Reading the inventory

Run [`scripts/rust-runtime-scope.ts`](../scripts/rust-runtime-scope.ts) with Bun from the checkout root.

| Command | Scope |
| --- | --- |
| `bun scripts/rust-runtime-scope.ts` | Static reachability from page, stock extension, worker, stats and catalog entry points. A shared file may appear in several graphs. Dynamic imports, tools and unexecuted branches limit what the results establish. |
| `bun scripts/rust-runtime-scope.ts --check-inventory` | Rejects any tracked file in the retired desktop main tree. Checks that preload files, stock-helper files and paths reached from worker, stats or catalog are classified once, with an allowed status and a reason. This check skips the page and live extension graphs. |
| `bun scripts/rust-runtime-scope.ts --remaining` | Runs the same validation and prints the paths marked `port` or `mixed`, including their reasons. Review them with their callers. |

At v0.18.30 the [helper](rust-inventory/helpers.tsv), [host import](rust-inventory/host-imports.tsv) and [shell](rust-inventory/shell.tsv) inventories contain 48 paths in total. Of these, 26 are `mixed`, 22 are `exception` and none are `port`. The preload and its test are exceptions. All mixed rows belong to the GUI bridge. Some reason fields still describe a former Node caller. The checker validates classification and coverage, while the source links here identify the current callers.

### 2.4 Hub and session cutovers

| Historical unit | Where it landed |
| --- | --- |
| 9a, page dispatch | [Shell router](../native/momo/crates/tauri-shell/src/ipc_router.rs), [core IPC](../native/momo/crates/core/src/ipc/) and [web router](../native/momo/crates/remote/src/web/router.rs) |
| 9b–9c, agent processes and pipes | [Sidecar lanes](../native/momo/crates/agentctl/src/sidecar/) and [desktop pool](../native/momo/crates/core/src/pool/) |
| 9d–9f, ownership, viewers and resuming turns | [Hub](../native/momo/crates/core/src/hub/), [page delivery](../native/momo/crates/core/src/pool/page.rs) and [resume logic](../native/momo/crates/agent/src/resume/) |
| 9g–9l, journals, orchestration and app control | [Agent-control service](../native/momo/crates/agentctl/src/agentctl/), [item store](store-migrations.md) and [desktop bot coordination](../native/momo/crates/core/src/hub/desktop/bots.rs) |

### 2.5 Remote, web and service cutovers

Device links and the paired web server live in `momo-remote`. The core connects them to [desktop services](../native/momo/crates/core/src/hub/desktop/). [Setup](../native/momo/crates/core/src/setup/) and [tool updates](../native/momo/crates/core/src/tools/) run in the core. The [setup draft parser](../resources/gui-bridge/stock-helper/setup-draft.ts) uses the bundled YAML library in the worker.

[MCP settings](../native/momo/crates/core/src/pool/desktop_gui/mcp.rs) and the [skills service](../native/momo/crates/agentctl/src/agentctl/service/work/skills/) have native owners. Use Momo's tools and CLI to manage them. The live bridge [projects MCP definitions](../resources/gui-bridge/extensions/mcp-projection.ts) and [enforces bot scope](../resources/gui-bridge/extensions/mcp-bot-scope.ts). The [stock extensions worker](../resources/gui-bridge/stock-helper/extensions.ts) uses the installed plugin manager for plugins. See the [runtime architecture](architecture/multi-agent-runtime.md) for adapter boundaries.

## 3. Historical inventory

The full [pre-cutover inventory][archive] records the earlier desktop, including the v0.137.1 measurements and file-by-file appendix. Its proposed units and estimates describe past work. The links below preserve the original section numbers used in older source comments.

- [§1.3 and the original dependency analysis][criteria]
- [§2.1–2.3, leaf services, memory and schedules][leaf]
- [§2.4–2.7, hubs, paired transport, web and setup][hubs]
- [§3.2, implementation waves and sequencing][waves]
- [§4–6, blockers and open questions at the time][gaps]
- [Appendix A, original file list][files]

[archive]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-remaining-units.md?plain=1
[criteria]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-remaining-units.md?plain=1#L76-L132
[leaf]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-remaining-units.md?plain=1#L137-L199
[hubs]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-remaining-units.md?plain=1#L200-L271
[waves]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-remaining-units.md?plain=1#L272-L341
[gaps]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-remaining-units.md?plain=1#L342-L403
[files]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-remaining-units.md?plain=1#L404-L582
