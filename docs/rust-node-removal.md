# Native desktop boot

**Status at v0.18.30.** The desktop migration is complete. Development and packaged Momo start a Tauri 2 host and a Rust core. The app uses WKWebView on macOS and WebView2 on Windows. Installed agent programs and Bun helpers run as separate processes. See the [crate map and remaining TypeScript boundaries](rust-remaining-units.md) for ownership.

## 1. The shell owns the core

1. The [Tauri entry point](../native/momo/crates/tauri-shell/src/main.rs) calls [`entry::start_desktop`](../native/momo/crates/tauri-shell/src/entry.rs). It establishes the launch and GPU recovery state, registers the page schemes and starts the initial windows off the UI thread. The core asks the UI thread to create each reserved WebView.
2. [`cores.rs`](../native/momo/crates/tauri-shell/src/cores.rs) uses the [shared process owner](../native/momo/crates/core/src/owner.rs) to start and supervise each generation of `momo-core`. It owns stdio, records diagnostics, forwards page pushes in order and retires the generation's connections when the core ends.
3. The shell injects the [browser preload](../src/preload/tauri.ts). The [shared page API](../src/shared/omp-api.ts) exposes `window.omp` through this transport. [The tab pool](../native/momo/crates/core/src/pool/) owns tab state and viewers. [Sidecar lanes](../native/momo/crates/agentctl/src/sidecar/) manage session processes. A tab using stock omp communicates through stock RPC and the [GUI bridge](../resources/gui-bridge/index.ts).
4. The [quit chain](../native/momo/crates/tauri-shell/src/quit_chain.rs) coordinates shutdown. The owner waits for the cores and their children to exit. The [core executable](../native/momo/crates/core/src/main.rs) also supports `--own` for the [tooling client](../scripts/tooling/core/process.ts) and `--mcp-hub` for the [memory endpoint](../native/momo/crates/core/src/mcp_hub/). Neither mode is a JavaScript desktop host.

## 2. Channel ownership

| Request | Where to trace it |
| --- | --- |
| A desktop page invokes or sends | The [shell router](../native/momo/crates/tauri-shell/src/ipc_router.rs) matches direction and channel against the [shell table](../native/momo/crates/tauri-shell/src/ipc_router.json) and the [core table](../native/momo/crates/core/src/ipc/channels.json). Each channel has one owner. Unknown channels and wrong directions fail. |
| A window or OS operation | The shell manages [windows](../native/momo/crates/tauri-shell/src/app_window.rs), [saved geometry](../native/momo/crates/tauri-shell/src/window_state.rs), [tray](../native/momo/crates/tauri-shell/src/tray.rs) and [last-window close](../native/momo/crates/tauri-shell/src/last_close.rs). Core handlers can request [shell services](../native/momo/crates/core/src/ipc/shell.rs). |
| A paired page connects | The [web router](../native/momo/crates/remote/src/web/) checks device grants before dispatch, including operations that require the desktop shell. A registered paired window carries device and connection identity. |
| Preview opens a page | The [browser resolver](../native/momo/crates/tauri-shell/src/runtime_inputs.rs) honors `MOMO_PREVIEW_BROWSER`. Automatic discovery tries installed Chrome, Edge, then Chromium. Brave requires an explicit override. [Preview](../native/momo/crates/shell-preview/src/) controls the selected browser through private CDP pipes, independently of the app WebView. |

## 3. Packaging and verification

[Native staging](../scripts/build-native.ts) builds the `momo` CLI and `momo-core` for the package's `momo-bin` directory. [Shell staging](../scripts/build-tauri.ts) builds `momo-tauri-shell` as `momo-shell` and also stages the macOS launcher. The [Mac packager](../scripts/package-mac.ts) and [Windows package definition](../electron-builder.win.yml) include the compiled renderer and Tauri preload, plain GUI bridge, bundled setup-draft YAML reader and native helpers. The Windows installer uses electron-builder for NSIS and the Mac packager uses it for the DMG. The installed app contains no Electron or Node runtime, JavaScript main bundle, tooling clients or bundled browser.

Run the checks that cover the boundary being changed. Commands below are relative to the checkout root. The package argument is a built Momo.app bundle or Windows app directory.

| Check | What a pass establishes |
| --- | --- |
| `bun scripts/rust-runtime-scope.ts --check-inventory` | [The source check](../scripts/rust-runtime-scope.ts) rejects the retired main tree and verifies the classified preload and Bun helper paths. [CI](../.github/workflows/ci.yml) runs it. |
| `bun scripts/e2e-native-inventory.ts --require-native` | [The E2E audit](../scripts/e2e-native-inventory.ts) type-checks the test sources and rejects hosted application evaluations. Page evaluations remain available. |
| `bun scripts/verify-no-node.ts artifact <package>` | The [release workflow](../.github/workflows/release.yml) uses this static scan on both platforms to check for Node, a main bundle and bundled browsers. |
| `bun scripts/verify-no-node.ts package <package>` | [The verifier](../scripts/verify-no-node.ts) runs the static scan and launches the packaged app in an isolated profile with Node directories removed from PATH. It checks the native page-load log, sampled descendants, orderly quit and surviving processes. Use `launch <executable>` for the launch check alone. |

Sampling can miss a short-lived process. Use an OS process trace if every start must be accounted for. The [native boot tests](../native/momo/crates/tauri-shell/src/cores_native_boot.rs) exercise a real core with built binaries. The [test driver](../native/momo/crates/tauri-shell/src/test_driver.rs) is feature-gated and [checked separately](../scripts/tauri-release-automation-check.ts) for release builds.

## 4. Direct shell-to-core IPC

The [shell client](../native/momo/crates/tauri-shell/src/core_ipc.rs) authenticates to the generation's [private listener](../native/momo/crates/core/src/clients.rs) and sends `ipc.start` with the profile and channel policy. The wire name `client: "main"` identifies the primary connection owned by the native shell. The client queues calls during startup. When the generation ends, pending calls fail with `core_exited` and are never replayed on its successor.

[Core IPC](../native/momo/crates/core/src/ipc/mod.rs) preserves per-caller order. A send completes before the next operation starts. Invokes start in order and can finish independently. The [page stream](../native/momo/crates/core/src/pool/page.rs) and [shell delivery](../native/momo/crates/tauri-shell/src/core_pages.rs) carry pushes to the intended windows.

## Historical migration ledger

The complete [phase F and Stage 2–3 ledger at v0.18.30][ledger] records proposals, intermediate implementations, measurements and test receipts. It spans multiple historical trees. References there to a Node launch option, former files, unfinished slices and open product decisions describe the individual landings. Use the sections above for the released runtime.

| Historical units | Present owner |
| --- | --- |
| [H and C4–C5, process ownership and ordered delivery][ipc] | Shell and core, sections 1 and 4 |
| [W1–W4 and B3 shell entry points][windows] | Native window services, section 2 |
| [R-D, R-H and remote transport][remote] | [Device links](../native/momo/crates/remote/src/remote/) and [byte relays](../native/momo/crates/remote/src/remotebytes/) |
| [Slice G and updater U1–U3][tools] | [Machine tools](../native/momo/crates/core/src/tools/), [app updater](../native/momo/crates/core/src/app_update/) and [shell installation](../native/momo/crates/tauri-shell/src/update_commands.rs) |
| [B3 service cutovers][services] and [B3-67 through B4 exit checks][boot] | [Desktop hub](../native/momo/crates/core/src/hub/desktop/), [IPC registry](../native/momo/crates/core/src/ipc/) and the package checks in section 3 |

[ledger]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-node-removal.md?plain=1
[ipc]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-node-removal.md?plain=1#L56-L247
[windows]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-node-removal.md?plain=1#L248-L308
[remote]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-node-removal.md?plain=1#L309-L354
[tools]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-node-removal.md?plain=1#L355-L445
[services]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-node-removal.md?plain=1#L446-L1030
[boot]: https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/rust-node-removal.md?plain=1#L1031-L1157
