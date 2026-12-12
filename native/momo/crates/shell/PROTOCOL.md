> Historical wire reference. The desktop now starts the core directly and dispatches shell services locally. The former Node socket and Electron shim have been removed. Request names and payloads below also document the origin of in-process calls. See the Tauri shell README for current launch and test controls.

# Host protocol: Node main ⇄ momo-shell

Author of the method table: NodeShim (`src/main/shell-host/`). Implementer of the Rust side: ShellCrate, who records
deviations in the last section. The shim (`src/main/shell-host/electron/`) is the only Node-side speaker; every
Electron call `src/main` makes (found statically, see the inventory in `src/main/shell-host/INVENTORY.md`) maps to
one entry below. Nothing here is a general Electron emulation: a method the app never calls is not listed, and a
`win.op`/`wc.op` name the shell does not know answers `{code: "unsupported"}` (never silently ignored).

## 0. Wire

The core's wire (`crates/base/src/wire.rs`), over the named pipe / unix socket the shell hands Node in
`MOMO_SHELL_SOCKET`:

- one JSON object per line, UTF-8, `\n` (a trailing `\r` is tolerated on read);
- request `{"id": n, "method": "...", "params": {...}}`, answer `{"id": n, "ok": true, "result": ...}` or
  `{"id": n, "ok": false, "error": {"code": "...", "message": "..."}}`, event `{"event": "...", "data": {...}}`;
- `"bin": n` on a request Node sends (`app.setDockIcon`/`updateAuth.save`) or on the shell's answer (`wc.frame`,
  `updateAuth.read`): exactly `n` raw bytes follow the newline and belong to that frame. The shell's events and Node's answers are JSON only
  (`wire::event`; `host::request`'s callback takes no tail, and a tail Node would send is read and dropped);
- `{"cancel": id}`: the sender no longer waits for request `id` (a request that timed out); the other side may
  stop work and need not answer;
- **both sides send requests**; ids are per direction (the shell's ids and Node's ids are independent counters). One
  writer per side, so frames never interleave. A malformed line is logged and skipped.
- Error `code`s: `unsupported`, `invalid`, `gone` (window/page/view destroyed), `denied`, `failed` (message says why),
  `cdp` (DevTools protocol error, `message` is the protocol's), `timeout`.
- Names: `winId` = Electron's `BrowserWindow.id`, `wcId` = `webContents.id`, `viewId` = a `WebContentsView`'s id.
  Node allocates all three from monotonic counters. Desktop windows reserve their window and page ids on the
  host stream before the core asks the shell to create them. Preview window/view constructors send their ids in
  `win.create` / `view.create` on that stream and return synchronously.
- Requests that need the host's UI (`win.*`, `wc.*`, `view.*`, `session.*`, `menu.*`, `dialog.*`, `clipboard.*`,
  `shell.*`, `notification.*`, `theme.*`, `power.*`, `net.*`, `system.*`) are sent by the shim only
  **after `app.init` is answered** (it holds earlier calls, in order); `hello` and `app.*` are never held. The shell therefore
  never has to queue work for a UI that is not up.
- Rects are `{x, y, width, height}` in DIP (device independent pixels, Electron's unit); colours are CSS strings
  (`#rrggbb`, `#rrggbbaa`, `rgb(…)`).

Node → shell **events** never get an answer. Shell → Node events are listed with their method name in the
`Event` column.

## 1. Handshake and facts

| Method | Asks | Params | Result |
|---|---|---|---|
| `hello` | Node | `{token, pid, protocol: 1}` | `{protocol: 1, facts}` — wrong token: the shell closes the connection |

`hello` is the first frame. Node's main reads many Electron values synchronously at module top level, before it
could `await` anything, so **the answer to `hello` carries every fact the shim serves synchronously**; the shim's
entry awaits it (ESM top-level `await`) before any main code runs. Everything not in `facts` is a request or a
pushed event.

`facts`:

```
{
  paths: { userData, appData, sessionData, home, temp, exe, module, desktop, documents, downloads, music,
           pictures, videos, logs, crashDumps },        // every name app.getPath serves; absolute
  exe: string,                  // the shell's executable (`app.getPath("exe")`, what a relaunch starts)
  resourcesPath: string,        // `process.resourcesPath`: packaged <install>/resources, unpackaged: <appDir>/resources
  appIcon: { path: string, notifications: "off" | "appIcon" | "systemIcon" }, // headless posts nothing; Windows toasts default to this PNG
  appPath: string,              // `app.getAppPath()`: the folder holding out/main/index.js (package.json beside it)
  isPackaged: boolean,
  rendererRoot?: string,        // the renderer folder served as app://momo/ (dirname(entry)/../renderer); absent: <appPath>/out/renderer
  argv: string[],               // the shell's own argv, exe first (what a second launch would send as `argv`)
  locale: { appLocale, systemLocale, preferredLanguages: string[] },
  displays: Display[], primaryDisplayId: number,
  system: { onBattery: boolean, online: boolean },
  versions: { shell: string, tauri: string, webview: string }, // the host's (tauri-shell main.rs), no Chromium version
  safeStorage: { kind: "win-v10", key: base64(32 bytes) }
             | { kind: "mac-v10-lazy" }                      // macOS: no key at launch, see §11
             | { unavailable: string }                      // why (logged by the shim, never silent)
  nativeIpc: { channel, dir: "invoke" | "send" }[],        // Tauri: the page channels the shell serves itself (§12)
}
Display = { id, label, bounds: Rect, workArea: Rect, scaleFactor, rotation: 0|90|180|270, internal: boolean,
            colorDepth, monitorFrequency? }
```

`versions.shell` is what `process.versions.shell` reports; `versions.chrome` becomes `process.versions.chrome`;
`process.versions.electron` stays undefined (callers print `?`).

`app.getPath` of a name not in `paths` throws `Failed to get 'name' path`, as Electron does.

## 2. `app.*`

| Method | Asks | Params | Result / notes |
|---|---|---|---|
| `app.init` | Node | `{name, switches: [[name, value\|null]], schemes: Scheme[], disableHardwareAcceleration: boolean, appUserModelId?: string, activationPolicy?: "regular"\|"accessory"\|"prohibited", aboutPanel?: {applicationName?, iconPath?}}` | `{}` — sent once, on the first macrotask after main's top-level code ran (everything Electron's main does before `whenReady`). The shell answers once it applied them; the answer is Node's `ready` (`app.whenReady()` resolves, held requests go). |
| `app.exit` | Node | `{code, setup?}` | `{}` after the shell accepts the exit and preceding `app.relaunch`. Node waits for this receipt before ending. The shell closes windows without asking, tears its web views down and exits with `code`; a pending relaunch starts after teardown. |
| `app.relaunch` (event) | Node | `{args: string[] \| null}` | After the shell exits, start `exe` again with `args`, or its own launch args when `null` (Electron's default). Last call wins. |
| `app.focus` | Node | `{steal?: boolean}` | `{}` |
| `app.hide` / `app.show` | Node | `{}` | macOS `NSApp hide/unhide`; no-op elsewhere. |
| `app.setBadge` | Node | `{text}` | macOS Dock badge (`app.dock.setBadge`); no-op elsewhere. |
| `app.language` (event) | Node→shell | `{language: "en"\|"ko"}` | Tauri: main's UI language, at start (before `session.ready`) and on every change. The shell installs its app menu in it (`app_menu.rs`); the tray's menu uses it until a page reported its own, and the tray notice speaks it. |
| `app.closeToTrayNoticeShown` (event) | shell (native) | `{}` | Tauri: the shell showed the one-time "keeps running in the tray" notice; answered in the shell (`native_sink.rs`), never sent to Node: the core's `prefs.update` stores `closeToTrayNoticeShown: true` and tells main's prefs copies `changed`. |
| `window.notice` | shell (native) | `{kind: "hang"\|"resources"\|"crash"}` | Tauri: answered in the shell (`native_sink.rs`), never sent to Node. `hang` shows the stuck-page notification (`null`); `resources` and `crash` answer the restart dialog's `{message, detail, buttons: [restart, other]}` in the app's language, the first with the running and total tabs (the core's `pool.quitRisk`). |
| `window.log` (event) | shell (native) | `{wcId, entry: {source, message, url?, details?, stack?}}` | Tauri: a `gui-runtime.jsonl` line about an app window's page (`preload`, `renderer-process`, `renderer-unresponsive`, `application-resources`); never reaches Node: `native_sink.rs` has the core write it (`logs.runtime`) with the window's id and the cwd in the desktop pool. |
| `app.setDockIcon` | Node | `{}` + `bin` PNG | macOS `app.dock.setIcon`. |
| `app.setAppUserModelId` | Node | `{id}` | Windows AppUserModelID (also in `app.init`). |
| `app.getGPUInfo` | Node | `{kind: "basic"\|"complete"}` | `{info: {gpuDevice: [{vendorId, deviceId, active, driverVendor?, driverVersion?, deviceString?}]}, features: Record<string,string>}`. `features` is Electron's `getGPUFeatureStatus()` (`gpu_compositing` is `"enabled"`, `"disabled_software"`, …); the shim serves the sync `getGPUFeatureStatus()` from the last answer. The Tauri host answers from `gpu.rs`: `gpuDevice` lists the Windows adapters (empty on macOS), `features` carries `gpu_compositing`, `webgl` and `rasterization`. |
| `app.startLaunchProtection` | Node | `{primary, enableGpu, disableGpu}` (booleans) | Tauri: `{guard, safeMode, software, stableAfterMs, logs}` after the selected profile's history/marker writes are attempted. Called once, before `app.init`. |
| `app.launchEvent` | Node | `{op: "identity"\|"healthy"\|"stable"}` | Tauri: `null` or `{log}` after recording the GPU or launch stability. |
| `app.previousRunEnd` | Node | `{ownPid: number}` | Tauri: the previous run's unclean-end report or `null`. Reads only this profile's runtime log. |
| `app.consumeHangReports` | Node | `{}` | Tauri: zero to two log records from the previous main-thread hang. The primary instance consumes the marker before starting its new heartbeat. |
| `runtime.startupMark` / `runtime.startupStep` | core → shell port | `{mark}` / `{phase, step, report}` | Tauri: a page's launch timing mark (`runtime:startup-mark`, B3-37; `crates/core/src/ipc/runtime.rs`), answered on a blocking worker (`tauri-shell/src/watchdog/startup.rs`). `startupMark` claims the mark for this launch of main and answers `{elapsed}`, milliseconds since the shell started Node, or `null` when this launch already wrote it; the claims outlive a core restart and start again with each Node. `startupStep` moves the hang watchdog's step as `markMainStep` did, then hands `report` to the core's `logs.runtime` with main's context, and answers `null`. A missing field → `invalid` |
| `app.diagnosticBundleFileName` | Node | `{title, localDate: [year, month, day], anonymized}` | Tauri returns the suggested `.zip` filename for the save dialog or Downloads. The month is 1-based. The title slug fits 40 UTF-16 code units without splitting a character. |
| `session.restoreWindowCwds` | shell→Node | `{windows: wcId[]}` | A recovery read when the core or its pool has gone away. Main starts the core and reads its restored pool for those desktop handles, in order. An approved quit returns null. |
| `session.spawnWindow` | shell→Node | `{cwd?}` | Tauri: `{win}` once Node made a window and its tab at `cwd` (with none, the saved layout, as a launch restores it), or `null` (a quit is approved, no tab could start). A Dock click with no window, the window shortcut, the tray or a menu item with none, an `momo://` link with none; New Window with the source page's cwd from the core pool; a folder (second launch, macOS open-file) no window's cwd is, resolved by the shell (`entry.rs` `resolve_absolute`, as `path.resolve`; a relative path is refused without asking). A folder some window's cwd is never reaches Node: the shell restores, shows and focuses that window. (`session.openPath` and `from` are gone, H final's twentieth unit.) |
| `session.ready` (event) | Node→shell | `{}` | Tauri: Node's startup windows exist and it answers `session.*`. Links, folders and second launches that reached the shell before wait for it and then run one at a time, in order; a spawn asked before it is dropped. The tray appears now (never under `MOMO_HEADLESS=1`). |
| `tray.update` | shell (native) | `{}` | Tauri: `{status: UpdateStatus, notAvailableAt: number\|null}` — asked each time the tray's menu opens (2 s; unanswered, the update item offers a check). `notAvailableAt`: epoch ms of the last check that found nothing (the item says "up to date" for 30 s after it). Answered in the shell (`native_sink.rs`), never sent to Node: the core's `appUpdate.tray` reads its updater owner (idle before main opened it). |
| `tray.runUpdate` (event) | shell (native) | `{action: "check"\|"download"\|"install"}` | Tauri: the tray's update item was clicked; answered in the shell (`native_sink.rs`), never sent to Node: the core's `appUpdate.run` runs the owner's `check` (manual), `download` or `apply` (this computer), as main's `checkForUpdate`, `downloadUpdate` and `applyUpdate` did. |
| `app.quit` | Node | `{intent: "ask"\|"approved"}` | Tauri orders the quit (`tauri-shell/src/quit_chain.rs`). Ask runs before, confirm, finalize, teardown, close, will, settle and exit. Approval skips confirm. |
| `app.restartWithSetup` | Node | `{file, silent, retryFailed}` | Windows. The shell admits one installer before ordinary teardown and starts it on a worker. Its PID or failure receipt releases update teardown. The worker replies after the start attempt, including elevation. An ordinary quit instead carries the downloaded setup in `app.exit` and starts it silently after successful shutdown. |
| `app.startUninstaller` | Node | none | Windows. Starts the bundled uninstaller beside the running shell, returning after its process starts. |
| `app.startUpdateSwap` | Node | `{app, version, relaunch, trigger, local}` | macOS. On the ordered reader the shell starts the swap helper, records the pending install before the following exit, and returns the helper log fields. |
| `app.updateReceipt` | Node | `{action}` or `{action:"record", mode:"nsis", trigger, version, local}` | `capture` remembers window presence before teardown. `record` writes the Windows install receipt and returns the helper log fields. `presence` reads a recent relaunch's presentation before restore. On the first loaded page `started` writes the start mark, consumes the prior receipt, and returns its log entries, local build outcome and held version. |
| `app.openUpdateImage` | Node | `{file}` | macOS. Reveals the downloaded manual DMG in Finder and opens it. |
| `app.quitHook` | shell→Node | `{step, update, code?, asked?: {approved}}` | `asked`: the shell asked for the quit itself since its last step (Tauri: Quit in the app menu `app-menu`, the tray `tray`, the last shown window's close `last-window`, a window's restart dialog answered "Restart now" `restart-prompt`/`crash-recovery`, a termination signal `signal`) and already wrote who asked to `gui-runtime.jsonl` (main's `app-quit` line, through the core's `logs.runtime`); Node takes it before the step's work: on `before` its `before-quit` writes no `shell` asker, and `approved: true` (no `confirm` follows) freezes main's state (`quitApproved`). One step at a time, each committing step (`finalize`, `teardown`) at most once; a stale answer is dropped. `before`/`confirm`/`close`/`will` answer a boolean (false vetoes; a later request resumes at `before`, never re-sending a committed step), `finalize`/`teardown`/`exit` `null`, `settle` 0 or 1 (the `exit` code). `forced` (Tauri, `quit_chain.rs`): a committed quit had not ended 30 s after its first `teardown`; Node runs main's forced-exit hooks and calls `app.exit(0)`, answering `null` (a Node that has not asked `app.exit` 5 s later is ended by the shell). Any other answer stops the quit and is logged (`quit.fault`). |
| `app.childProcessGone` (event) | shell (native) | `{type, reason, exitCode, name?, serviceName?, launchDecision?}` | Never reaches Node on the Tauri shell: `native_sink.rs` writes main's `child-process` line and the guard's `{log}` through the core's `logs.runtime`, and a `relaunch` relaunches the shell. A WebView2 GPU failure can carry `{log, relaunch?}` after the guard writes the marker/history. Renderer crashes use `wc.event render-process-gone`. |

`Scheme = {scheme, privileges: {standard?, secure?, bypassCSP?, allowServiceWorkers?, supportFetchAPI?, corsEnabled?, stream?, codeCache?}}`
(Electron's `CustomScheme`). `app://momo` is the shell's own and is not registered here.

Retired (Node no longer asks them or hears them; the Tauri shell does the work itself):
`app.setRunProgress` (the pages' `progress:set` reaches the shell, `tray.rs`, one waiting window outranking one working:
the macOS Dock badge ● working / ! waiting and Dock progress, Windows taskbar progress on every app window, 0.5 working,
0.75 waiting, none idle, `app_window.rs`), `app.setAsDefaultProtocolClient` (W2: `momo://` is registered once, by the
Windows installer, `electron-builder.win.yml` `protocols`, and the macOS bundle's `CFBundleURLTypes`),
`app.showAboutPanel` (the app menu's About items are AppKit's `about` role), the events `app.secondInstance`,
`app.openUrl` and `app.openFile` (a second launch, a `momo://` link, a macOS open-file: `entry.rs` opens it, a `file:` URL
as a folder or file, the window on it or else `session.spawnWindow {cwd}`), and `app.activate` (a Dock click is the shell's,
`RunEvent::Reopen`: no window → `session.spawnWindow`, none visible → the focused or first window comes back, else nothing;
nothing at all once a quit is approved).

Not Node's to ask: single-instance (the shell enforces it before Node starts; `requestSingleInstanceLock()`
answers `true` locally), the userData choice (`app.setPath("userData", dir)` only updates Node's table; the
shell's own resolution of the same switch/env is authoritative and equal in every case main handles).

## 3. `win.*` (BrowserWindow)

| Method | Asks | Params | Result / notes |
|---|---|---|---|
| `win.reserveCreate` / `win.abandonCreate` | Node | `{winId, wcId}` | Reserve both ids in host order. Abandon withdraws the reservation or destroys the window created from it if the core's answer was lost. |
| `win.create` | core → shell port | `{winId, wcId, options}` | Creates the reserved desktop window on the UI thread and answers true on success, false on approved quit, or an error. The Node shim waits for this acknowledgement before publishing the window. |
| `win.create` | Node | `{winId, wcId, options}` | `{state: WinState}` — see options below. For `webPreferences.offscreen: true` there is no OS window: a windowless page of the Preview's Chromium (`tauri-shell/src/preview/`; `wc.paint` events, `wc.frame`) and `state.visible` stays false. |
| `win.op` | Node | `{winId, op, args}` | `{}` unless noted; the ops below. |
| `win.state` (event) | shell→Node | `WinState` + `{winId}` | pushed after every change; the shim answers `getBounds()`, `isMaximized()`, … synchronously from it. |
| `win.event` (event) | shell→Node | `{winId, name, args?}` | `show`, `hide`, `focus`, `blur`, `minimize`, `maximize`, `unmaximize`, `restore`, `enter-full-screen`, `leave-full-screen`, `resize`, `move`, `ready-to-show`, `unresponsive`, `responsive`, `closed`. `focus`/`blur`/`closed` come *after* the `win.state` that shows their effect. |

`WinState = {bounds: Rect, normalBounds: Rect, contentBounds: Rect, visible, focused, minimized, maximized, fullscreen, title, opacity}`
(`bounds` is the outer rect, `contentBounds` the web area; `minimized` etc. as the native window reports them).

`win.create` `options` — the `BrowserWindowConstructorOptions` main uses:
`x, y, width, height, minWidth, minHeight, show, useContentSize, enableLargerThanScreen, autoHideMenuBar,
icon` (an absolute file path), `backgroundColor`, `transparent`,
`titleBarStyle: "hidden"|"hiddenInset"`, `trafficLightPosition {x, y}`,
`titleBarOverlay {color, symbolColor, height}`, `backgroundMaterial: "mica"`,
`webPreferences {offscreen, backgroundThrottling, spellcheck, session: <partition name>, sandbox, contextIsolation,
nodeIntegration, webSecurity, navigateOnDragDrop}` (the sandbox/isolation fields are information: no page has
Node). The shim drops `webPreferences.preload`; the shell injects `out/preload/tauri.js` itself into every app page
(never into a Preview page). The window loads nothing until `wc.op loadURL`.
Chrome as in the contract: frameless; Windows draws the caption buttons (138 × 48 px popup, `titleBarOverlay`
colours), macOS hidden-inset traffic lights at `trafficLightPosition`.
For a restored app window, `restoreBounds: true` tells the Tauri host to keep the requested rectangle if its
title bar is reachable, or fit it on the primary work area otherwise. `win.create` uses its cached display facts.
**Tauri app windows** (W1, `tauri-shell/src/app_window.rs`): the shell ignores the geometry and chrome options. It
opens the window at `<userData>/window-state.json`'s bounds (28 px further per open app window, `restoreBounds`),
maximized when saved so (and then without Mica), frameless with the Mica backdrop on Windows 11 22H2+, at least
800 × 600, hidden; it adds `slot` (the lowest free among open app windows) and `mica=1` to the page's `loadURL`, shows
the window on its first `ready-to-show` as `options.presence` says (`hidden`: not at all, `minimized`, `behind`:
`showInactive`; none: `show`, or `showInactive` under `MOMO_HEADLESS=1`), and saves its bounds when it closes
(the person's close, `win.op close`). **The last shown app window's close** (W4, `tauri-shell/src/last_close.rs`): a
person's close and `win.op close` alike, while no other app window is shown and no quit is approved, hide the window
on macOS, hide it on Windows when the tray exists and close-to-tray is on in the core's prefs (`prefs.watch`; then the one-time
notice), and otherwise ask the quit chain with asker `last-window`; the window then stays open (`win.op close` answers
`{}`). Node is not asked.

`win.op` ops (`args` object):
`show`, `showInactive`, `hide`, `close` (Electron's `close()`: the window closes as the person's close does, above),
`destroy`, `focus`, `blur`,
`minimize`, `maximize`, `unmaximize`, `restore`, `setFullScreen {on}`, `setBounds {bounds}`, `setSize {width,height}`,
`setContentSize {width,height}`, `setPosition {x,y}`, `center`, `setMinimumSize {width,height}`, `setMaximumSize`,
`setOpacity {value}`, `setIgnoreMouseEvents {ignore, forward?}`, `setSkipTaskbar {skip}`, `setFocusable {focusable}`,
`setProgressBar {value, mode?}` (-1 clears), `setTitleBarOverlay {color, symbolColor, height}`, `setTitle {title}`,
`setBackgroundColor {color}`, `setBackgroundMaterial {material}`, `setAlwaysOnTop {flag}`, `setMenuBarVisibility {visible}`,
`setAutoHideMenuBar {hide}`, `setIcon {path}`.

## 4. `wc.*` (webContents of a window, a view or an offscreen window)

| Method | Asks | Params | Result / notes |
|---|---|---|---|
| `wc.op` | Node | `{wcId, op, args}` | the ops below |
| `wc.send` (event) | Node | `{wcId, channel, args: unknown[]}` | main → page push (the hot path); delivered to the page's `window.omp` listeners in order. Pages that are not app pages (Preview partitions) ignore it. |
| `diskFull.state` (event) | Node | `{files: string[]}` | Basenames still waiting for space, or `[]` on recovery. Sent once; the shell pushes the snapshot only to live app documents. The web edge gets the same snapshot independently. |
| `page.push` (event) | shell | `{connId, channel, payload}` | To one authenticated paired connection, not its device's other pages. Emit before answering `ipc.call`; Node admits and shapes it using the web push policy before writing `web.reply`, which flushes that connection. Stale connection IDs are dropped. |
| `wc.state` (event) | shell→Node | `{wcId, url, title, loading, canGoBack, canGoForward, zoomFactor, nativeScaleFactor?, audioMuted, devtoolsOpened, crashed, userAgent, frameRate?}` | pushed on every change; `getURL()`, `isLoading()`, `getTitle()`, `navigationHistory.canGoBack()`, `getZoomFactor()`, `getUserAgent()` are answered from it. `nativeScaleFactor` is native pixels per window DIP before page zoom; Preview publishes the actual viewport value after creation and resize for wheel input conversion. |
| `wc.event` | shell→Node | `{wcId, name, args}` | Electron's webContents events, in Electron's argument shapes (below). Delivered after the `wc.state` that shows their effect. |
| `wc.windowOpen` | shell→Node | `{wcId, url, frameName, disposition, features, referrer?}` | `{action: "deny"}` — `setWindowOpenHandler`; the app only ever denies (it opens the Preview tab or the system browser itself), so the shell treats anything but `deny` as deny. The shell waits for the answer (2 s, then denies). |
| `wc.navigate` | shell→Node | `{wcId, kind: "will-navigate"\|"will-frame-navigate"\|"will-redirect", url, isMainFrame, isSameDocument, isRedirect}` | `{prevent: boolean}` — emitted only for pages whose Node side registered a listener for that kind (`wc.op watchEvents`, below), so a page nobody watches never blocks. The shell holds the navigation for the answer (an app page in Tauri's `on_navigation`, a Preview page's document request paused at `Fetch.requestPaused`): 2 s, then **prevents**. |
| `wc.cdp.attach` | Node | `{wcId}` | `{}` — Preview pages only (an app page is no CDP target). Electron `debugger.attach`: a DevTools session of the debugger's own on the page; `wc.cdp.message` carries its events. |
| `wc.cdp.detach` | Node | `{wcId}` | `{}` — its session ends, and with it what it set on the page (emulation, interception, scripts, auto-attach). |
| `wc.cdp.send` | Node | `{wcId, method, params?, sessionId?, debugger?: true}` | `{result}`; protocol error → `error.code "cdp"`. Without `debugger` it goes to the page's own session and works with or without `attach`; the shim builds `capturePage`, `printToPDF`, `insertText` and `executeJavaScriptInIsolatedWorld` on it. With `debugger` (the shim's `debugger.sendCommand`) it goes to the debugger's own session, or to `sessionId`, one under it. |
| `wc.cdp.message` (event) | shell→Node | `{wcId, method, params, sessionId?}` | the debugger's session's events (no `sessionId`) and those of the sessions under it; only while attached. The page's own session's events never come here. |
| `wc.cdp.detached` (event) | shell→Node | `{wcId, reason}` | the page went away or DevTools took the page. |
| `wc.input` | Node | `{wcId, event}` | `{result}` — Preview pages only. Electron `sendInputEvent`: the shell turns the mouse, wheel or key `event` into `Input.dispatchMouseEvent`/`Input.dispatchKeyEvent` on the page's own session (`preview/electron_input.rs`): positions divided by the page's zoom, wheel deltas negated and multiplied by its native scale, `char` keeps its text; a zoom or wheel scale that is not a finite number above 0 is `invalid`. |
| `wc.frame` | Node | `{wcId, format: "jpeg"\|"png", quality?: 0..100, width?: number}` | `{width, height}` + `bin` = the page's **latest painted frame** encoded (offscreen Preview pages only), scaled to `width` DIP-independent pixels when given, never larger than the source. Encode only what is sent. |
| `wc.paint` (event) | shell→Node | `{wcId, width, height, scale}` | an offscreen Preview page painted (dirty rect dropped; the full frame is `wc.frame`). Not sent for a page a viewer's stream (`streamOpen`) takes: the stream gets the paint in the shell. |
| `previewStream.poll` | core → shell port, Node | `{page, request: {ack: n\|null, wait?: 0..20000}}` | Tauri (B3-48): a paired viewer's poll of its streamed offscreen page `page` (`tauri-shell/src/preview/stream.rs`), held until the pacer lets the next frame go (never before `ack` acknowledged the last one, at most 12 fps, urgent after a refresh) or a dialog opens, or `wait` ms (default 20 000) passed: `{frame: {seq, tab, width, height, rect, jpeg} \| null, dialogs: [{id, kind, message, initial}]}`. A page with no stream → `gone`; a malformed request → `invalid`. The core asks it after main named the page (`pageTarget` `stream`); Node only from the stream e2e fixture, which has no core |
| `previewStream.input` | core → shell port, Node | `{page, batch}` | `null`. The viewer's gestures and keys (`PreviewStreamInput[]`, at most 64) mapped to input events and committed text in order behind the earlier ones (text after a round trip to the page); a pinch is the page's `preview-stream-pinch` event `[scale]` to Node, whose tab owns the zoom. A malformed batch or a page with no stream is dropped |
| `previewStream.dialog` | core → shell port, Node | `{page, answer: {id, accept, text?}}` | `null`. The viewer's answer to its page's `alert`/`confirm`/`prompt`; an unknown or answered id does nothing; `text` at most 2000 UTF-16 units |

The DevTools commands the shim itself sends through `wc.cdp.send` (so the shell must pass them to the page's DevTools agent
unchanged): `Page.getFrameTree`, `Page.createIsolatedWorld`, `Runtime.evaluate` (`contextId`, `awaitPromise`,
`returnByValue`, `userGesture`), `Page.getLayoutMetrics`, `Page.captureScreenshot` (`format: "png"`, `fromSurface`,
`clip {x, y, width, height, scale}` — a `scale` below 1 must shrink the picture: the app takes a smaller capture this way
instead of resizing a bitmap), `Page.printToPDF` (`transferMode: "ReturnAsBase64"`), `Input.dispatchMouseEvent`,
`Input.dispatchKeyEvent`, `Input.insertText`; the agent's browser relay sends any command the agent asks.

`wc.op` ops: `loadURL {url, userAgent?, httpReferrer?, extraHeaders?}` (the shim turns `loadFile` into a
`loadURL` of `app://momo/…` for files under `out/renderer`, `file://` otherwise), `reload`, `reloadIgnoringCache`,
`stop`, `goBack`, `goForward`, `executeJavaScript {code, userGesture?}` → `{result}` (JSON value; a throw is
`error.code "failed"` with the page's message), `setZoomFactor {factor}`, `setUserAgent {userAgent, acceptLanguages?}`,
`openDevTools {mode?}`, `closeDevTools`, `undo`, `redo`, `cut`, `copy`, `paste`, `pasteAndMatchStyle`, `selectAll`,
`delete`, `replaceMisspelling {text}`, `copyImageAt {x, y}`, `setWebRTCIPHandlingPolicy {policy}`,
`setFrameRate {fps}`, `invalidate`, `startPainting`, `stopPainting`, `focus`, `setAudioMuted {muted}`,
`setBackgroundThrottling {allowed}`, `ignoreBeforeUnload`, `close` (destroys the page), `watchEvents {names}`.
A paired viewer's offscreen page (Tauri, B3-48): `streamOpen {tab, viewer, rect, pixelWidth, maxFps, surface: {width,
height, scale}}` hands the page's paints to a stream in the shell (`previewStream.*`; `viewer` numbers the frames of all
its pages from one counter; the stream sets the frame rate and painting itself and ends with the page),
`streamConfigure {rect, pixelWidth, maxFps, surface}`, `streamVisible {visible}`, `streamRefresh` (a fresh frame now,
past the interval) and `streamRelease` (the waiting poll answers empty); a page with no stream → `gone`.
There is no `forcefullyCrashRenderer`: the host ends a stuck app page's content process itself (`app_window.rs`,
`page_watch::end_stuck`) and `render-process-gone` `{reason: "killed"}` follows.

`wc.event` names and `args` (all the page-level events the app listens to):

| name | args |
|---|---|
| `did-start-loading`, `did-stop-loading`, `did-finish-load`, `dom-ready`, `unresponsive`, `responsive` | `[]` |
| `did-start-navigation` | `[{url, isInPlace, isMainFrame, frameProcessId, frameRoutingId, isSameDocument}]` |
| `did-navigate` | `[url, httpResponseCode, httpStatusText]` |
| `did-navigate-in-page` | `[url, isMainFrame]` |
| `did-fail-load` | `[errorCode, errorDescription, validatedURL, isMainFrame, frameProcessId, frameRoutingId]` (a load that is cancelled by a new one is `-3`) |
| `page-title-updated` | `[title, explicitSet]` |
| `render-process-gone` | `[{reason, exitCode}]` (`crashed`, `killed`, `oom`, `launch-failed`, `integrity-failure`, `abnormal-exit`, `clean-exit`) |
| `console-message` | `[{level: "debug"\|"info"\|"warning"\|"error", message, lineNumber, sourceId}]` |
| `context-menu` | `[{x, y, isEditable, selectionText, misspelledWord, dictionarySuggestions: string[], mediaType: "none"\|"image"\|…, linkURL, srcURL, editFlags: {canUndo, canRedo, canCut, canCopy, canPaste, canSelectAll}}]` — optional (see below). |
| `input-event` | `[{type: "mouseUp"\|"keyUp"}]` — a trusted pointer or key release on the page: a person's, or browser-process input sent through the DevTools protocol (`sendInputEvent`), as Electron's; never a script's `dispatchEvent` |
| `will-prevent-unload` | `[]` — an offscreen page's beforeunload prompt; the Preview's listener always prevents it (the page unloads): the shim then sends `wc.op ignoreBeforeUnload`. Optional. |
| `preload-error` | `[preloadPath, {message, stack}]` — the shell's injected `tauri.js` threw (also: the profile import or the page's native session failed) |
| `destroyed` | `[]` — last event of a page |

Optional events are switched on per page with `wc.op watchEvents {names: string[]}` (Node → shell, sent when the
first listener of a name is added; `names` is the full set so far): `context-menu`, `input-event`,
`console-message`, `paint`, `will-prevent-unload`, `will-navigate`, `will-frame-navigate`, `will-redirect` (the last
three are what `wc.navigate` serves). The unconditional ones are the loading, navigation, title,
`render-process-gone`, `unresponsive`/`responsive`, `destroyed`, `did-fail-load`, `dom-ready` and `preload-error`
events. `console-message` and `did-start-navigation` carry their details as the event object in Electron 36 (the shim
spreads `args[0]` into the event).

## 5. `view.*` (WebContentsView: the Preview)

| Method | Asks | Params | Result |
|---|---|---|---|
| `view.create` | Node | `{viewId, wcId, webPreferences: {session: <partition name>, sandbox, contextIsolation, nodeIntegration, webSecurity, navigateOnDragDrop, inspect?: <wcId>}}` | `{}` — a page of the Preview's Chromium in the partition's BrowserContext (`tauri-shell/src/preview/`), painted by a native surface (`preview_surface/`) once attached; not attached anywhere yet; the `app` partition is refused. `inspect` (that live Preview page's id, same partition): the view shows Chromium's DevTools for that page (`Target.openDevTools`), one per page; when the frontend ends by itself the inspected page gets `wc.event` `devtools-closed` `[{devtools: <this wcId>}]` |
| `view.op` | Node | `{viewId, op, args}` | ops: `attach {winId}` (`win.contentView.addChildView`), `detach {winId}` (`removeChildView`), `setBounds {bounds}` (window-content DIP), `setVisible {visible}`, `setBackgroundColor {color}`. A destroyed window's views are destroyed with it. |

`wc.op`/`wc.cdp.*`/`wc.event` serve a view's page by its `wcId`. `view.op destroy` / `wc.op close` destroys it.

## 6. `session.*` and `protocol.*`

A partition's name picks its storage (`tauri-shell/src/sessions/policy.rs`): `app` = the app session
(`session.defaultSession`, the app WebView's store `<userData>/tauri-webview`); `persist:<name>` a system WebView store
of its own (`<userData>/tauri-webview/Partitions/<sha256(name)>`); `preview-profile-<id>` a persistent Preview profile
(§6a); any other name an in-memory BrowserContext of the Preview's Chromium (`<userData>/preview-browser`), disposed
with it.

| Method | Asks | Params | Result |
|---|---|---|---|
| `session.create` | Node | `{partition, cache?: boolean}` | `{userAgent, acceptLanguages, spellCheckerLanguages: string[], availableSpellCheckerLanguages: string[], cachePath: string \| null}` — idempotent; the shim mirrors these for `getUserAgent()`, `getSpellCheckerLanguages()`, `availableSpellCheckerLanguages` and `getCachePath()`. `cachePath` is the folder of the partition's HTTP cache on disk for disk care to measure; the Tauri host answers `null` for every partition (no system WebView names its cache folder), and `session.op clearCache` still empties the cache, for `app` too |
| `session.op` | Node | `{partition, op, args}` | `setProxy {mode: "direct"\|"system"\|"fixed_servers"\|"pac_script", proxyRules?, pacScript?, proxyBypassRules?}`, `clearCache`, `clearStorageData`, `setUserAgent {userAgent, acceptLanguages?}`, `setSpellCheckerLanguages {languages}`, `addWordToSpellCheckerDictionary {word}`, `setPermissions {mode: "deny-all"\|"default"}` (the Preview denies every permission request **and** check; no round trip), `setDownloads {mode: "deny"\|"default"}` (denied: the shell cancels, and tells Node with `session.download`), `registerPreload {id, source}` (below), `handleScheme {scheme}`, `unhandleScheme {scheme}` |
| `session.download` (event) | shell→Node | `{partition, wcId, url, filename, mimeType, totalBytes}` | a cancelled download (`setDownloads deny`): the shim emits the partition's `will-download` with the page's `webContents` |

`registerPreload {id, source}`: the shell runs `source` (a classic script) in every frame's main world of that Preview
partition before page scripts (`Page.addScriptToEvaluateOnNewDocument`, `sessions/preview.rs`); main registers none
today. A Preview page's alert/confirm/prompt are answered over CDP, not by a script (§14, `previewStream.dialog`).

The shell answers both custom schemes itself, from the core, and asks Node nothing (`sessions/protocol.rs`):
`momo-media` from `fs.media.open` (`protocol_media.rs`, the core's Range semantics, read in bounded chunks) and
`omp-visual` from `visual.file` (`protocol_visual.rs`). Main only opts partitions in: a scheme is served only on
partitions that called `handleScheme` for it (`momo-media` on the app session, `omp-visual` on a window's visual
partition); a request for it elsewhere fails with `net::ERR_UNKNOWN_URL_SCHEME`.

### 6a. `previewProfile.*`: opt-in persistent Preview profiles (Tauri)

`preview-profile-<id>` (`<id>`: 32 lowercase hex the shell made) is one persistent Preview profile: its own Preview
browser whose user-data directory is `<userData>/preview-profiles/<id>/browser` (`shell-preview` `profiles`), so its
cookies, storage, HTTP sign-ins, DevTools targets and extensions meet no other profile's and no in-memory partition's.
Its cookies never cross `net.*`, and `clearCache`/`clearStorageData`/`setProxy` are refused on it (deleting the profile
clears it). They are asked only for this computer's own app window's person, after the core checked the caller and the
request (`momo_services::browsing` `profiles_checked`): Node asks `list` and `delete` (its Preview pages close first),
the core asks every other change on the shell's port (`crates/core/src/ipc/preview.rs`, #414). Both wait their turn on
the same Preview queue. No answer carries a path, a cookie or a password.

| Method | Asks | Params | Result |
|---|---|---|---|
| `previewProfile.list` | Node | `{}` | `{profiles: [{id, name, created, deleting, extensions: [{key, name, version, permissions, dangerous}]}]}` |
| `previewProfile.create` | core → shell port | `{name}` | `{profile}` — its folder exists, no password or autofill is ever saved in it |
| `previewProfile.delete` | Node | `{id}` | `{deleted: id}` once its pages closed (each DevTools view first), its browser ended and its folder is gone; else an error and the profile stays listed (`deleting` when files remain; the next start removes them) |
| `previewProfile.pickExtension` | core → shell port | `{profile, wc}` | The review `stageExtension` answers (its `review` alone) for the folder the person picks in an open-folder dialog over the window of page `wc`; `null` when the dialog is cancelled |
| `previewProfile.stageExtension` | Node (today: the shell's own `pickExtension`) | `{profile, path}` | `{review: {token, profile, name, version, permissions, dangerous}}` — `path` is the folder the person picked: absolute, a real folder with a valid `manifest.json`, no link anywhere; its checked copy waits inside the profile |
| `previewProfile.commitExtension` | core → shell port | `{profile, token, consent}` | `{extension}` — refused (`consent`) when `dangerous` is not empty and `consent` is not true; a running browser of the profile loads it at once |
| `previewProfile.discardExtension` | core → shell port | `{profile, token}` | `{}` |
| `previewProfile.revokeExtension` | core → shell port | `{profile, key}` | `{}` — uninstalled from the running browser first, then its record and copy are removed |

## 7. `menu.*`, `tray.*`

`MenuItem = {id: string, label?, type?: "normal"\|"separator"\|"submenu"\|"checkbox"\|"radio", enabled?, visible?, checked?, accelerator?, sublabel?, toolTip?, role?, submenu?: MenuItem[]}`.
The shim assigns every `id`; the item chosen in a popup comes back as `menu.popup`'s `itemId`. Roles the shim implements by itself are expanded before sending (it sets the label default and
accelerator); `role` stays set only for those that need native handling: macOS `about`, `services`, `hide`,
`hideOthers`, `unhide`, `front`, `zoom`, `quit`, `minimize`, `close` (and `appMenu`/`windowMenu` containers if used).
On macOS, `undo`, `redo`, `cut`, `copy`, `paste` and `selectAll` without a custom click handler also keep their
role. AppKit sends the action to the first responder. A native edit does not produce a second Node click.

Tauri: the application menu and the tray are the shell's own (`tauri-shell/src/app_menu.rs`, `tray.rs`; W3), built in
main's UI language (`app.language`) and run by the shell. Node uses `menu.popup` only (an app page's context menu is the system WebView's own); the
host answers any other `menu.*` or `tray.*` (the retired `menu.setApplication`, `tray.create`, `tray.op`)
`unsupported` and sends no `menu.click` or `tray.event`. Under the test
inspector (`MOMO_TEST_NODE_INSPECT=1`) Node may ask `menu.testClick {menu: "app"\|"tray", label}`: the shell chooses
the item with that label as a person's click does (the tray's menu after its `tray.update`), `{}` once found, `gone`
when no item has that label; any other run answers `unsupported`.

| Method | Asks | Params | Result |
|---|---|---|---|
| `menu.popup` | Node | `{menuId, template, winId, x?, y?}` | `{itemId: string \| null}` — answered when the menu closes; `null` for a dismissal. Also emits `menu.event` `will-show`/`will-close` |
| `menu.event` (event) | shell→Node | `{menuId, name: "will-show"\|"will-close"}` | popup menus |
| `menu.testClick` | Node | `{menu: "app"\|"tray", label}` | Tauri, test inspector only (above) |

## 8. `dialog.*`, `clipboard.*`, `shell.*`, `notification.*`

| Method | Asks | Params | Result |
|---|---|---|---|
| `dialog.messageBox` | Node | `{winId?, options: {type, buttons, defaultId, cancelId, title, message, detail, scrollText?, checkboxLabel, checkboxChecked, noLink}}` | `{response, checkboxChecked}` — a sheet on macOS when `winId` is given. A `{cancel: id}` (Electron's `signal`) closes the box as the Esc key would and is still answered, with `cancelId`; the shim waits for that answer (`answerAfterCancel`). `scrollText` (Momo's, not Electron's) is text to read whole however long: macOS shows it in a fixed-size, scrolling, read-only box under the detail (with the detail itself when that passes 10 lines or 800 characters), so no text grows the alert past the screen; Windows shows it after the detail |
| `dialog.openDialog` | Node | `{winId?, options: {title, defaultPath, buttonLabel, filters: [{name, extensions}], properties: string[], message}}` | `{canceled, filePaths: string[]}` |
| `dialog.saveDialog` | Node | `{winId?, options: {title, defaultPath, buttonLabel, filters, message, nameFieldLabel, showsTagField, properties}}` | `{canceled, filePath?: string}` |
| `clipboard.readText` | Node | `{}` | `{text}` |
| `clipboard.writeText` | Node | `{text}` | `{}` |
| `clipboard.writePassword` | Node | `{text}` | `{}` after writing. The shell expires this copy after 60 s only if it still owns that revision. No text is read back. |
| `clipboard.writePassword` | core → shell port | `{text}` | Tauri: the core's way to the clipboard's password slot with no Node (`crates/core/src/ipc/aimemory_os.rs`, AI Memory's "Copy console password"): asked on the shell's port as `shell.openPath` below and answered on the UI thread (`tauri-shell/src/core_shell.rs`) with the same `native_services::clipboard::write_password` as the Node request: `{}`, expired after 60 s only while the shell still owns that revision; missing or empty `text` → `invalid`; a clipboard failure → `failed`. Not served as a core method |
| `shell.openExternal` | Node | `{url}` | `{}` once the system's handler took the URL (the default browser, the mail app, a settings pane); no `url` → `error.code "invalid"`; a URL the handler refuses, or one `shell_args::validate_external_url` refuses (no valid scheme, a double quote, a control character) → `error.code "failed"`, logged as `shell.open_external_failed`. Tauri: `tauri-shell/src/native_services/shellops.rs` hands it on the UI thread to `external_open::open`, the one opener every external URL goes through (also the page's `system:open-external`, answered in the shell, and the shell's own links); a `test-automation` build with `MOMO_TEST_OPEN_EXTERNAL` set appends the URL to that file as a JSON line instead of opening it |
| `shell.openPageExternal` | Node | `{url}` | Like `shell.openExternal` for a link a page supplied, through the same `external_open::open`, but only `http:`, `https:` and a non-empty `mailto:` draft with no whitespace, control character or BOM open (`shell_args::page_external_url`, the same rule as the page's `system:open-external`). Anything else, a missing `url` included, answers `{}` without opening anything |
| `shell.openPath` | Node | `{path}` | `{error: string}` ("" on success), as Electron |
| `shell.showItemInFolder` | Node | `{path}` | `{}` |
| `shell.openPath` / `shell.revealPath` / `shell.openExternal` | core → shell port | `{path}` / `{path}` / `{url}` | Tauri: the core's own way to the OS's shell, with no Node (`crates/core/src/ipc/shell.rs`, which also serves them as core methods of the same names and params to any client): the core asks on the shell's port (port 0, opened by `ipc.start {windowCreates: true}`, as `win.create`; an ask before the shell attached waits up to 30 s for it). The shell answers on the UI thread (`tauri-shell/src/core_shell.rs`) with the OS calls of the Node requests above: `openPath` answers `{error}` as `shell.openPath` does; `revealPath` is `shell.showItemInFolder` and answers `{}`; `openExternal` goes through `external_open::open` and answers `{}`. A refusal of `revealPath`/`openExternal` → `failed`; a missing argument → `invalid`; the shell's connection lost → `port_closed`. Any other port ask → `unknown_method` |
| `shell.trashItem` | Node | `{path}` | `{}`; failure → `error.code "failed"` |
| `shell.beep` | Node | `{}` | `{}` |
| `notification.show` | Node | `{id, title, body, icon?, silent?, urgency?, timeoutType?, tab?}` | `{}`. Tauri: a card in the shell's popup (`tauri-shell/src/notification_popup/`), or the OS banner (Windows toast keyed on the AppUserModelID; macOS `UNUserNotificationCenter`) when Windows refuses notifications, the popup's window cannot be made or its page is not up within 3 s; muted from the popup's gear → only a `close` event with `reason: "muted"`. `tab`: a banner about that tab, kept until clicked, closed or failed |
| `notification.close` | Node | `{id}` | `{}` |
| `notification.closeTab` | Node | `{tab}` | `{}`: closes every banner still up about `tab` (the person looked at it); each one's `close` event follows |
| `notification.event` (event) | shell→Node | `{id, name: "show"\|"click"\|"close"\|"failed", reason?}` | |

Tauri files: `dialog.*` is `tauri-shell/src/native_chrome/dialog.rs` (the boxes' and dialogs' options read by
`shell_core::dialog_spec`) over `shell_core`'s `sys/dialogs.rs` / `sys_mac/dialogs.rs`, the macOS alert's layout tested
by `crates/shell/tests/mac_alert.rs`. `clipboard.*` is `tauri-shell/src/native_services/clipboard.rs` over the shell's
own `tauri-shell/src/sys/clipboard.rs` / `sys_mac/clipboard.rs` (the password copy's expiry, `tauri-shell/src/clipboard_password.rs`).
`shell.*` is `native_services/shellops.rs` over `tauri-shell/src/sys{,_mac}/shellops.rs`, `notification.*`
`native_chrome/notification.rs` with the banners of `tauri-shell/src/sys{,_mac}/toast.rs`.

## 9. `screen.*`, `theme.*`, `power.*`

| Method | Asks | Params | Result |
|---|---|---|---|
| `screen.changed` (event) | shell→Node | `{displays: Display[], primaryDisplayId, reason: "added"\|"removed"\|"metrics"}` | mirrors `screen.*`; the first value is in `facts` |
| `screen.cursorPoint` | Node | `{}` | `{x, y}` |
| `theme.setSource` | Node | `{source: "system"\|"light"\|"dark"}` | what `theme.facts` answers under the new source |
| `theme.facts` | Node | `{}` | `{dark, highContrast, inverted, reducedMotion, system}`: the effective facts under the current source, `system` the OS's own `{dark, highContrast, inverted}` (a forced source hides it from the effective ones). Nothing pushes them (no `theme.changed` since H final's nineteenth unit): Node asks for `nativeTheme.shouldUseDarkColorsAsync()` and `systemPreferences.getAnimationSettingsAsync()` |
| `power.event` (event) | shell→Node | `{name: "suspend"\|"resume"\|"lock-screen"\|"unlock-screen"\|"on-ac"\|"on-battery"\|"shutdown", onBattery?: boolean}` | `on-ac`/`on-battery` update the mirrored `isOnBatteryPower()` |
| `power.idleTime` | Node | `{}` | `{seconds}` — idle input time (`GetLastInputInfo` / `CGEventSourceSecondsSinceLastEventType`) |
| `power.desktopAway` | Node | `{}` | `{away}`: `true` the screen locked or no input for 180 s, `false` input within that time, `null` when the idle time cannot be read |
| `power.desktopAway` (event) | shell→Node | `{away}` | each change, read every 3 s with `net.online`; the shim's `powerMonitor.desktopAway()` (`null` reads `undefined`) |
| `power.blockerStart` | Node | `{id, type: "prevent-app-suspension"\|"prevent-display-sleep"}` | `{}` — `id` is Node's (Electron's `start()` returns it at once) |
| `power.blockerStop` | Node | `{id}` | `{}` |
| `net.online` (event) | shell→Node | `{online}` | mirrors `net.isOnline()` |

No `shortcut.*`: the window shortcut (`CommandOrControl+Shift+O`, `window.toggle`) is the shell's own; `entry.rs`
registers it at start (`shell_core::hotkey`, the hidden window's or Carbon's hotkey) and toggles the windows. Node
registers no global shortcut.

Tauri files: `theme.*` is `tauri-shell/src/theme.rs`, `power.*` `tauri-shell/src/native_services/power.rs` (the
blockers' bookkeeping and the away rule; `shell_core::desk_state` keeps the blocker set), `screen.*`
`native_services/screen.rs` (`screen.changed` from `shell_core::desk_state::displays_change`). Power and screen are fed by `native_services/system.rs`: the hidden message window on
Windows, the system notification observers on macOS, over `shell_core`'s `sys/desk.rs` / `sys_mac/desk.rs` (displays,
idle time, battery, cursor point, the OS power assertions).

On macOS, `system.macPermission {permission, request}` queries or requests `microphone` or `notifications` in the signed host. Its reply is `{granted: true | false | null}`. Queries leave authorization unchanged. A null value requires checking System Settings.

The system-permission calls main makes on macOS (`systemPreferences.isTrustedAccessibilityClient(prompt)`,
`getMediaAccessStatus("screen")`) are `system.accessibilityTrusted {prompt}` → `{trusted}` and
`system.mediaAccessStatus {mediaType}` → `{status}`; both Node → shell, answered `{trusted: false}` /
`{status: "not-determined"}` off macOS.

The computer-use and device grants Settings shows are the shell's own (`tauri-shell/src/mac_permissions.rs`; it was
main's `mac-permissions.ts`): `macPermissions.status {agentDesktop}` → the `MacPermissionStatus` object,
`macPermissions.request {permission, paneOnly?, agentDesktop}` → the status after the ask and the System Settings pane,
`macPermissions.askMissing {agentDesktop}` → `{asked}`, the launch's and each window focus's automatic pass (one
missing, never-asked grant at a time; pref `macPermissionsRequested`, read from `<userData>/prefs.json` and written
through the core's `prefs.update`). `agentDesktop` is the executable sessions run, or null. Off macOS the status is
null and nothing is asked.

`system.watchFolderPrompts {}` → `{}` starts reading the system log for the folder dialogs macOS shows on Momo's
account (Tauri shell, macOS only: `folder_prompts.rs`); each is the event `system.folderPrompt {service, responsible}`,
which the shell handles itself (`native_sink.rs`, never sent to Node): the first shows the one Full Disk Access notice,
stores `folderAccessNoticeShown: true` through the core's `prefs.update` and stops the watch.
`system.unwatchFolderPrompts {}` → `{}` stops it sooner.

## 10. `net.*` (Electron's `net`)

What main still uses of Electron's `net`: `isOnline()` (the launch fact `system.online`, then the shell's `net.online`
events) and `resolveHost`. `net.fetch`, `net.chunk`/`net.end`, `net.cancel` and `net.login` (and the shim's
`net.fetch()`/`net.request`, with the shell's CFNetwork/WinHTTP transport behind them) are gone: nothing in main called
them once the core read the release and downloaded the installer (U1); H final's twenty-second unit deleted them.

| Method | Asks | Params | Result |
|---|---|---|---|
| `net.resolveHost` | Node | `{host, cacheUsage?}` | `{endpoints: [{address, family: "ipv4"\|"ipv6"}]}` |

## 11. safeStorage

No requests: the shell hands the key over in `facts.safeStorage` and the shim implements Electron's synchronous
API with `node:crypto`, byte-identical to Chromium's OSCrypt (Electron 36), so a value written by either app reads
in the other:

- Windows `{kind: "win-v10", key}`: `key` is the 32-byte AES key from `<userData>/Local State`
  `os_crypt.encrypted_key` (base64; after the ASCII prefix `DPAPI` the rest is DPAPI-protected; the shell
  unwraps it with `CryptUnprotectData`). Encrypt: `"v10" ‖ nonce(12 random) ‖ AES-256-GCM(plaintext) ‖ tag(16)`;
  decrypt reverses it, refusing another prefix.
- macOS: **never read at launch**: any keychain dialog at launch or in the move is a failure. `facts.safeStorage` is
  `{kind: "mac-v10-lazy"}` and the shim reads the key on the **first** `isEncryptionAvailable` / `encryptString` /
  `decryptString` / `getSelectedStorageBackend` call (Electron's own semantics; `update-auth.ts` and `mail-accounts.ts`
  touch safeStorage only when a stored secret exists or one is saved) by a synchronous one-shot of the shell binary
  itself, so the keychain ACL sees the app's own code identity: `execFileSync(facts.exe, ["--keychain-key", userData])`
  (stdin closed, stderr ignored, 120 s limit because the keychain may show its prompt). The process answers **one JSON
  line on stdout** and exits 0: `{"kind":"mac-v10","password":"<base64 of the keychain item's password bytes>"}` or
  `{"unavailable":"<reason>"}` (item missing and not creatable, access denied, …); any other output, a non-zero exit or
  a timeout is treated as unavailable with that reason. It must not start a web view, a window, or a second Node, and must
  not take the single-instance lock. The item is "momo Safe Storage" (account "momo"); key = PBKDF2-HMAC-SHA1(password,
  salt `"saltysalt"`, 1003 iterations, 16 bytes); encrypt: `"v10" ‖ AES-128-CBC(PKCS7, IV = 16 × 0x20)`.
  The one-shot reads with keychain user interaction disabled: a read that **would show a dialog** answers exactly
  `{"unavailable":"keychain-would-ask"}` (`src/shared/keychain.ts` `KEYCHAIN_WOULD_ASK`). The shim then keeps safeStorage
  unavailable for the rest of the run and never runs the one-shot again; `safeStorage.getUnavailableReason()` (shim-only)
  returns that string so main can tell it from other failures. A missing item is created (as Chromium does; creation never
  asks). Other `unavailable` texts: `access to the keychain item "momo Safe Storage" was denied`, or
  `reading the keychain item … failed: … (OSStatus n)`. On `keychain-would-ask` main drops the stored update token
  (`update-token.bin` removed, `update-token.dropped` left, Settings › Updates says why), marks each mail account whose
  password file exists as needing re-entry (`MailAccount.needsReentry`, one in-app notice names them), and refuses to store
  a new secret (`keychain_would_ask`).
- Windows `{kind: "win-v10", key}` stays in the `hello` facts (no prompt exists there).
- `{unavailable: reason}`: `isEncryptionAvailable()` is false, the reason is logged once; `encryptString` and
  `decryptString` throw.
- The shell creates the Windows `Local State` key itself when the file lacks one (first run of a clean profile),
  as Chromium would, so a later Electron install reads it.

## 12. Page ⇄ Node IPC

| Method | Asks | Params | Result |
|---|---|---|---|
| `ipc.invoke` | shell→Node | `{wcId, frameUrl, channel, args}` | `{value, after?}`; a handler's rejection is an error answer (`code "failed"`, `message` = the thrown message) and the page's promise rejects with `Error(message)`. The error body may carry the same `after` as a success. Tauri: `after: {generation, pushed}` (C5) is the highest `pushed` main read from that core generation before answering; the shell removes it and resolves the page's call only once it admitted that push of the core's stdout (12a) into its outbox, or that core's stdout ended |
| `ipc.send` (event) | shell→Node | `{wcId, frameUrl, channel, args}` | fire and forget |
| `ipc.routes` | Node | `{invoke: string[], send: string[]}` | `{}` — Tauri: the channels main serves, once, before its first window; refused (`invalid`) when a channel is also native or core-owned, on any other field, or on a second hand-over. The policy each `momo-core` generation gets in `ipc.start` is the shell's own (`ipc_router::route_core`, set at launch: `channels.json`'s channels by direction) |
| `ipc.call` | Node | `{channel, dir, args, caller: {key, window, connId, deviceId?}}` | `{value?}` — Tauri: a shell-native or core-owned channel's call by one of main's callers (a paired page's connection, an agent); `args` and `value` carry `$bin` (`value` omitted for JS `undefined`); refused (`invalid`) for a channel neither the shell nor the core serves |
| `wc.send` | Node | (section 4) | |

Bytes: JSON cannot carry a `Uint8Array`, so the page and the shell write one as `{"$bin": "<base64>"}` anywhere inside `args` of `ipc.invoke` / `ipc.send`, inside the `{value}` of an answer and inside `wc.send` `args`; the shell forwards the JSON untouched and the page-side reviver turns it back; the shim decodes incoming `args` to `Buffer` and encodes `Buffer`/`Uint8Array`/`ArrayBuffer` in answers and `wc.send`.

Tauri routes each app page call by `(dir, channel)` before it would become `ipc.invoke`/`ipc.send`
(`crates/tauri-shell/src/ipc_router.rs`): a channel in `ipc_router.json` runs in the shell and never reaches Node, even
when its handler fails; a channel in `crates/core/src/ipc/channels.json` goes directly `tauri-shell -> momo-core`
(`core_ipc.rs`, `client: "shell"`) and never reaches Node (failing `core_exited` if no core is running or the core ends
mid-call); a channel `ipc.routes` named goes to Node as above; any other call is refused (`invalid`,
`No handler registered for '<channel>' (<dir>)`; `denied` before `ipc.routes`).

`frameUrl` is the sending frame's URL (`event.senderFrame.url`); Node serves only `app://momo/` for app channels.

### 12a. `core.*`: the core's owner (Tauri)

Main decides when an `momo-core` starts; the shell (`crates/core/src/owner.rs`) spawns it, holds its stdio and
ends it. Main speaks to the core over its own connection (`MOMO_CLIENTS`), never over the shell.

Without Node (B4) the shell asks itself: `cores::start_own` (`tauri-shell/src/cores.rs`) builds the same `core.start`
from the shell's environment less the control and per-start variables main drops, with a new private clients endpoint
(`MOMO_CLIENTS`, `MOMO_CLIENTS_TOKEN`), `MOMO_LEFT_BEHIND` and `MOMO_USER_DATA` under the profile, and no hub. Its
generations count from 2^32, above main's. The clients socket's folder is removed when that core ends.

| Method | Asks | Params | Result |
|---|---|---|---|
| `core.start` | Node | `{generation, binary, cwd, env}` | `{pid}` once the core printed its first line (or ended before it); `env` is the core's whole environment, `cwd` main's working folder |
| `core.abandon` | Node | `{generation}` | `{}`: its process tree is killed now |
| `core.stop` | Node | `{generation}` | `{}`: its stdin closes; killed after 5 s |
| `core.stderr` (event) | shell→Node | `{generation, line}` | |
| `core.ended` (event) | shell→Node | `{generation, code, signal}` | the process exited |
| `core.gone` (event) | shell→Node | `{generation, empty}` | what is left of its process group was killed and is gone (`empty`), or 3 s passed |

The core's stdout carries its desktop page pushes after its first line (C4): `{"event":"page.push","data":{win, ch,
pushed},"bin":n}` then the push's argument as n bytes of JSON (the core's wire frame, `crates/base/src/wire.rs`).
`win` is the window's webContents id, `ch` the `IPC_EVENTS` channel, `pushed` the push's number: 1, 2, 3 … per core
generation, desktop pushes only (a paired page's push goes to the core's router and takes no number). The shell puts
each into that id's current app document's outbox exactly as `wc.send` (a push for no live document is dropped) and
counts it admitted either way; the end of the core's stdout ends its generation, which releases every `ipc.invoke`
answer waiting on it (12). `momo-core --own` writes each as its event `core.page {generation, win, ch, pushed,
data}` instead. Other stdout frames are skipped.

A push to every desktop window goes on the shell's `client: "shell"` connection instead (the one that sent
`ipc.start`): the event `pages.broadcast {channel, data}` (`momo_base::ipc::pages`), which the shell puts into every
live app document's outbox as `wc.send` would, `data` its one argument (`tauri-shell/src/page_push.rs`
`core_broadcast`; a channel outside `CORE_BROADCASTS`, today `vms:changed`, is dropped). It takes no push number: no
main answer waits on it.

The shell ends every core it holds before it exits.

## 13. Values the shim mirrors (sync getters)

| Electron | Source |
|---|---|
| `app.getPath(name)`, `getLocale`, `getSystemLocale`, `getPreferredSystemLanguages`, `getAppPath`, `isPackaged`, `process.resourcesPath` | `facts` |
| `app.getGPUFeatureStatus()` | last `app.getGPUInfo` answer (`{}` before) |
| `screen.getPrimaryDisplay/getAllDisplays/getDisplayMatching/getDisplayNearestPoint` | `facts.displays` + `screen.changed` |
| `nativeTheme.themeSource` | what Node last set (`nativeTheme.shouldUseDarkColors` and `systemPreferences.getAnimationSettings()` throw: their `…Async` forms ask `theme.facts`) |
| `powerMonitor.isOnBatteryPower()` | `facts.system.onBattery` + `power.event` |
| `net.isOnline()` | `facts.system.online` + `net.online` |
| `BrowserWindow#getBounds/isMaximized/isMinimized/isVisible/isFocused/isFullScreen/getContentSize/getTitle/getOpacity` | `win.state` |
| `webContents#getURL/isLoading/getTitle/getZoomFactor/getUserAgent/navigationHistory.canGoBack/canGoForward/isCrashed` | `wc.state` |
| `session#getUserAgent/getSpellCheckerLanguages/availableSpellCheckerLanguages` | `session.create` |
| `safeStorage.*` | `facts.safeStorage` |

Made asynchronous (cannot be mirrored; each call site changed, see `src/main/shell-host/INVENTORY.md`):
`clipboard.readText()` → `readClipboardText()` (`clipboard.readText` request), `powerMonitor.getSystemIdleTime()` →
`systemIdleSeconds()` (`power.idleTime`), `NativeImage#toJPEG/toPNG/resize` of a captured or painted page →
`capturePage`/`wc.frame` encode options.

## 14. Shell deviations (ShellCrate records here)

What the Rust shell does differently from this table or from Electron. `../tauri-shell/README.md` describes the runtime around them.

- **Startup**: `hello`'s answer carries `facts` (also `rendererRoot`, the folder served as `app://momo/`:
  `<appDir>/out/renderer`, or `<dirname(MOMO_APP_ENTRY)>/../renderer` for a pinned snapshot; the app folder is found by
  `out/preload/tauri.js`, never by the main bundle, `startup::layout`).
  `app.init` is answered `{}` once applied; that answer is Node's `ready` (there is no `app.ready` event). Node's argv after the
  executable is the shell's own argv after it. `MOMO_APP_ENTRY`, `MOMO_APP_DIR`, `MOMO_NODE`,
  `MOMO_TEST_USER_DATA_DIR`, `MOMO_TEST_NODE_INSPECT` are the shell's environment seams.
- **Ids**: Node's `winId`/`wcId`/`viewId` are used as sent; the shell's own counters only serve a create that omits them.
- **`app.exit`**: the shell records the exit before answering. Windows close without asking Node; browsers that have not closed after 4 s do not hold the quit. Node's stdin stays open while its accepted exit finishes, so stdin EOF cannot overtake the receipt.
  Node dying unexpectedly still makes the shell exit 1 after logging it on stderr.
- **Second launch** of the same user-data folder: it hands its argv and cwd to the running shell (`tauri-shell/src/conn.rs`:
  a named pipe, `sys/pipe.rs`, on Windows; a unix socket on macOS: `$TMPDIR/momo-<16 hex of SHA-256(userData)>-shell.sock`, `/tmp/…` when TMPDIR is long,
  0600; the host socket Node gets is `…-host-<pid>.sock` beside it) and the shell opens it itself (`entry.rs`); Node hears
  no event.
- **`wc.navigate`**: for navigations Node did not start itself. An app page asks from Tauri's `on_navigation`
  (`main.rs` `node_prevents_navigation`); the host's own loads (`loadURL`, reload, back, forward), a fragment-only move,
  `about:blank` and the plugin frame are not asked about: the main script prevents every navigation it is asked about
  that it did not start. A Preview page asks `will-navigate`/`will-frame-navigate` from its paused document request
  (`preview/mod.rs` `NavigationGate`). `isSameDocument` is always false.
- **`wc.event`**: `did-navigate` carries the URL alone (neither the system WebView nor the Preview's CDP gives a status
  there); an app page's `did-start-navigation` has no `frameProcessId`/`frameRoutingId` and a Preview page sends none;
  `will-prevent-unload` is not produced (a `beforeunload` dialog is let through).
- **`input-event`** comes from the host's own input, not from the page: a Preview page reports `mouseUp`/`keyUp` after
  the host dispatched a mouse release or key up to it (`wc.cdp.send` `Input.*`, `wc.input`, or the native surface's input,
  `preview/mod.rs`); a script's `dispatchEvent` never counts.
- **`wc.windowOpen`** is sent but not waited for: the popup is always cancelled.
- **`wc.op`**: `setBackgroundThrottling`, `ignoreBeforeUnload` and `copyImageAt` answer `unsupported`;
  `executeJavaScript` is the engine's own evaluation, outside the page's CSP (`evaluate.rs`: `callAsyncJavaScript` on
  macOS, DevTools `Runtime.evaluate` on Windows; a Preview page's is CDP `Runtime.evaluate`), by value, promises awaited.
- **`wc.cdp.send`**: every call times out after 30 s with `timeout` (`shell_preview` `COMMAND_TIMEOUT`; `Page.navigate`
  waits for its commit or failure instead). The debugger's session is a flat session the shell
  attaches to the page's own target (`Target.getTargetInfo`, `Target.attachToTarget {flatten: true}`) on the page's
  DevTools channel; commands sent before it exists wait for it, and `wc.cdp.detach` is `Target.detachFromTarget`.
  A detach, the session's end, or a session that could not be opened fails the debugger's waiting and in-flight
  commands at once (`gone`, "target closed while handling command", as Electron's debugger rejects them) and leaves
  the page unattached, so a new `wc.cdp.attach` makes a new session. When the page's target detaches
  (`Target.detachedFromTarget`), an attached debugger hears `wc.cdp.detached {reason: "target closed"}`.
- **Edit `wc.op`s** (`undo`, `redo`, `cut`, `copy`, `paste`, `pasteAndMatchStyle`, `selectAll`, `delete`) sent to a
  window's own page act on the Preview view that holds that window's native focus (`preview/surface.rs` `edit_owner`),
  as Electron's menu roles act on the focused webContents: a `rawKeyDown` with the edit command to its focused frame.
  With no such view the app page answers `unsupported`; the app menu's edit items are native menu roles.
- **`wc.frame`**: `width` scales by area averaging, never up.
- **`win.op`**: `setMenuBarVisibility`, `setAutoHideMenuBar`, `setBackgroundMaterial` (Mica is set at creation) are
  accepted and do nothing. `setProgressBar {value, mode?}`: Windows shows it through `ITaskbarList3` (`value` 0..1
  determinate, below 0 removes the bar, above 1 indeterminate; `mode` none, normal, indeterminate, error or paused
  overrides), retried for 2 s while the taskbar button does not exist yet; macOS draws it on the Dock tile with an
  `NSProgressIndicator` (UNVERIFIED); on a window that cannot take focus `show` and `showInactive` do not activate and
  `win.state.focused` stays false.
- **macOS focus**: `setFocusable(false)` has no window flag there; the shell keeps it per window (the window never reports
  `focused`, `show` does not activate it) and `showInactive` shows the window and hands key status back at once (never
  `NSApp activate`).
- **`view.*`**: an empty `setBounds` hides the view's native surface and stops its painting (`preview/view.rs`).
- **`session.*`**: `setProxy` applies to a Preview partition's BrowserContext only; an `app` or `persist:` store answers an
  error. The system proxy a spawn takes is not the shell's: the core reads it (`proxy.resolve`, `crates/sysproxy`).
  `setSpellCheckerLanguages {languages}` keeps the normalised codes (`spell::normalize`: `en_US` to `en-US`; a language
  without a dictionary falls back to its bare or first regional one, else is dropped) for `session.create` to report,
  but no system WebView has a per-view language setter, so the call answers an error; `addWordToSpellCheckerDictionary`
  is `NSSpellChecker learnWord` on macOS and an error on Windows; a Preview partition refuses both (CDP has no
  spellchecker API). `clearCache`/`clearStorageData` on `app` or `persist:` clear the WebView store's HTTP cache (and its
  cookies for `clearStorageData`), on a Preview partition `Network.clearBrowserCache` per context; a
  `preview-profile-` partition refuses them (§6a).
- **Custom schemes** (`sessions/protocol.rs`) wait up to 30 s for the core's answer; an app page reaches them through
  the WebView's scheme handler, a Preview page through the private HTTP gateway (`preview_protocol/`). Request headers
  are one `[name, value]` pair per value; a failed answer fails the request with `ERR_FAILED`.
- **`enableLargerThanScreen`** (window option) is ignored, as the app window's other geometry options are (§3).
- **A Preview page's own `alert`/`confirm`/`prompt`** (`preview/dialogs.rs`): `Page.javascriptDialogOpening` on the
  session that owns the dialog asks the viewer whose stream shows the page (`previewStream.poll` carries it,
  `previewStream.dialog` answers it) and the answer is `Page.handleJavaScriptDialog`; the page waits in the dialog
  meanwhile, not the UI thread. A page no viewer streams, and a 75 s unanswered dialog, are dismissed;
  `beforeunload` is accepted unasked. Nothing reaches Node.
- **Page transport**: `Uint8Array` crosses as `{"$bin": "<base64>"}` in `ipc.invoke`/`ipc.send` args, `wc.send` args and
  `{value}` of an invoke answer; the shim decodes and encodes it.
- **`dialog.*`**: Windows dialogs run on a thread of their own (their modal loop does not block the UI thread); a
  macOS `messageBox` is app-modal, not a sheet. A cancelled message box: Windows clicks the TaskDialog's IDCANCEL,
  macOS queues an `abortModal` on the main queue that acts only while that alert's own modal session is live, so a late
  cancel never ends the next alert. File dialogs are not cancelled.
- **`notification.*`**: WinRT toasts keyed on the AppUserModelID; without a Start-menu shortcut carrying it a toast may
  not show, though `show` is still reported.
- **`theme.setSource`** sets Tauri's theme on the app and on every app window (`theme.rs`: none under `system`, so a
  window follows the OS by itself; `light`/`dark` force it), and a window made later opens in it, painted in the page's
  own background for that scheme until its page paints.
- **`app.childProcessGone`**: Windows only, from WebView2's `ProcessFailed` for the GPU process of an app page
  (`tauri-shell/src/process_failed.rs`: WebView2's `COREWEBVIEW2_PROCESS_FAILED_REASON` as Electron's `reason`); the
  page's own renderer is `wc.event render-process-gone`. macOS (WKWebView) has no such event and reports nothing.
- **`win.event`** `unresponsive`/`responsive` is sent for a window's main page in addition to its `wc.event`; views and
  Preview pages produce only the `wc.event`.
- **`wc.event preload-error`** `[preloadPath, {message, stack}]` is produced for `tauri.js` throwing in an app page (its
  `preloadError` native call through `omp_ipc`), and for a failed profile import or native session; a throw in a
  Preview partition's preload is not reported.
- **`net.resolveHost`**: `cacheUsage: "disallowed"` (or `"disabled"`) resolves with the OS resolver (`getaddrinfo`) on a worker thread, bypassing any host cache (the OS resolver's cache still applies, and it answers `net::ERR_NAME_NOT_RESOLVED` after at most 15 s; `staleAllowed` behaves as `allowed`).
- **Application menu accelerators** (the shell's own menu, `app_menu.rs`): Windows matches typed keys with a message
  hook on the UI thread (`sys/menu.rs`), since the frameless windows show no menu bar; macOS uses the main menu's key
  equivalents.
- **`MOMO_TEST_SHELL_FAIL_START=1`** (test seam): the shell exits 1 right after its native start, before Node starts
  (`native-initialized-before-node`), so the installer's swap-back path can be exercised. The "app started" mark (`<userData>/app-started.json`) is
  written by the app's main script, not by the shell.
- **macOS launcher** (`momo-launcher`, `launcher.rs`, `launcher_main.rs`): the bundle's `CFBundleExecutable`
  (`Contents/MacOS/Momo`); the shell is `Contents/MacOS/momo-shell`, which the launcher `exec`s with the same argv (the
  app's pid stays the shell's). Armed only when `<userData>/update-install.json` has `to` == the bundle's
  `CFBundleShortVersionString` and `<userData>/app-started.json` does not hold that version: it then leaves a detached copy
  of itself (`--momo-launcher-watch`, stdio to `<userData>/updates/swap.log`) that waits up to 120 s (also: the shell's pid
  gone for 10 s) for the mark. Not seen: `<bundle>.previous` present → the old app's swap script owns the rollback
  (`start failed; the swap restores`); else the shell and every process under `<bundle>/Contents/` are ended and the last
  Electron release (`last-electron.json` → compile-time `MOMO_LAST_ELECTRON_TAG`) is fetched with `/usr/bin/curl`
  (`GET <api>/repos/seuput-inc/momo/releases/tags/<tag>`, its `<!-- momo-update … -->` comment, the `momo-mac-arm64.dmg`
  asset by its API `url` with `Accept: application/octet-stream`), SHA-512 and size checked, mounted read-only, copied out,
  `codesign --verify --deep --strict`, bundle id and version checked, swapped in (`<bundle>.failed` aside, the S bundle put
  back on any failure) and opened with `open -n`. swap.log lines: `swap <date>: start check <bundle> -> <bundle>`, then
  `started` | `start failed; the swap restores` | `rollback: ending <pids>`, `fetching <tag>`, `download ok <bytes>`,
  `sha512 ok`, `staged <path>`, `verified`, `swapped`, `opened`, and `start failed; previous app restored` or
  `start failed; restore failed: <why>`. Test seams (only beside `MOMO_TEST_USER_DATA_DIR`):
  `MOMO_LAUNCHER_RELEASE_URL` (the API base) and `MOMO_LAUNCHER_START_WAIT_S`. Compiled on macOS by CI only.
- **Diagnostics**: `MOMO_SHELL_TRACE=1` logs every host request (`host.request`); a Rust panic writes
  `%TEMP%/momo-shell-panic.log`.
- **`menu.popup`** answers `null` when another popup is open; popup choices never emit `menu.click`.
- **macOS**: `facts.safeStorage` is `{kind: "mac-v10-lazy"}` (the key is fetched with `--keychain-key <userData>`, never at
  launch); Cmd-Q is the app menu's Quit (`app.quitHook` `asked: app-menu`).
