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
- `"bin": n` on a request either way (Node's `app.setDockIcon`/`updateAuth.save`, the shell's `protocol.request`
  body), on the shell's answer (`wc.frame`, `updateAuth.read`) or on an event Node sends (`protocol.chunk`): exactly
  `n` raw bytes follow the newline and belong to that frame. The shell's events and Node's answers are JSON only
  (`wire::event`; `host::request`'s callback takes no tail, and a tail Node would send is read and dropped);
- `{"cancel": id}`: the sender no longer waits for request `id` (a `protocol.request` the page
  dropped); the other side may stop work and need not answer;
- **both sides send requests**; ids are per direction (the shell's ids and Node's ids are independent counters). One
  writer per side, so frames never interleave. A malformed line is logged and skipped.
- Error `code`s: `unsupported`, `invalid`, `gone` (window/page/view destroyed), `denied`, `failed` (message says why),
  `cdp` (DevTools protocol error, `message` is the protocol's), `timeout`.
- Names: `winId` = Electron's `BrowserWindow.id`, `wcId` = `webContents.id`, `viewId` = a `WebContentsView`'s id.
  **Node assigns all three** (one counter each, from 1, never reused in a run) and sends them in `win.create` /
  `view.create`: Electron's constructors return at once with `win.id` and `win.webContents.id` readable, so they
  cannot wait for an answer. The shell processes requests in arrival order, so an op sent right after a `create`
  finds its target; a request about an id the shell does not know answers `gone`.
- Requests that need CEF (`win.*`, `wc.*`, `view.*`, `session.*`, `menu.*`, `tray.*`, `dialog.*`, `clipboard.*`,
  `shell.*`, `notification.*`, `theme.*`, `power.*`, `shortcut.*`, `net.*`, `system.*`) are sent by the shim only
  **after `app.init` is answered** (it holds earlier calls, in order); `hello` and `app.*` are never held. The shell therefore
  never has to queue work for a CEF that is not up.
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
  versions: { chrome: string, cef: string, shell: string },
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
| `app.init` | Node | `{name, switches: [[name, value\|null]], schemes: Scheme[], disableHardwareAcceleration: boolean, appUserModelId?: string, activationPolicy?: "regular"\|"accessory"\|"prohibited", aboutPanel?: {applicationName?, iconPath?}}` | `{}` — sent once, on the first macrotask after main's top-level code ran (everything Electron's main does before `whenReady`). The shell answers once it applied them (CEF: initialised with these switches and schemes); the answer is Node's `ready` (`app.whenReady()` resolves, held requests go). |
| `app.exit` | Node | `{code, setup?}` | `{}` after the shell accepts the exit and preceding `app.relaunch`. Node waits for this receipt before ending. The shell closes windows without asking, tears CEF down and exits with `code`; a pending relaunch starts after teardown. |
| `app.relaunch` (event) | Node | `{args: string[] \| null}` | After the shell exits, start `exe` again with `args`, or its own launch args when `null` (Electron's default). Last call wins. |
| `app.focus` | Node | `{steal?: boolean}` | `{}` |
| `app.hide` / `app.show` | Node | `{}` | macOS `NSApp hide/unhide`; no-op elsewhere. |
| `app.setBadge` | Node | `{text}` | macOS Dock badge (`app.dock.setBadge`); no-op elsewhere. |
| `app.setRunProgress` | Node | `{state: "working"\|"waiting"\|"idle"}` | CEF only. Tauri: the pages' `progress:set` reaches the shell itself (`tauri-shell/src/tray.rs`, one waiting window outranks one working), which sets the macOS Dock badge (● working, ! waiting) and Dock progress, Windows taskbar progress on every app window (0.5 working, 0.75 waiting, none idle; `app_window.rs`). |
| `app.language` (event) | Node→shell | `{language: "en"\|"ko"}` | Tauri: main's UI language, at start (before `session.ready`) and on every change. The shell installs its app menu in it (`app_menu.rs`); the tray's menu uses it until a page reported its own, and the tray notice speaks it. |
| `app.closeToTrayNoticeShown` (event) | shell (native) | `{}` | Tauri: the shell showed the one-time "keeps running in the tray" notice; answered in the shell (`native_sink.rs`), never sent to Node: the core's `prefs.update` stores `closeToTrayNoticeShown: true` and tells main's prefs copies `changed`. |
| `window.notice` | shell (native) | `{kind: "hang"\|"resources"\|"crash"}` | Tauri: answered in the shell (`native_sink.rs`), never sent to Node. `hang` shows the stuck-page notification (`null`); `resources` and `crash` answer the restart dialog's `{message, detail, buttons: [restart, other]}` in the app's language, the first with the running and total tabs (the core's `pool.quitRisk`). |
| `window.log` (event) | shell (native) | `{wcId, entry: {source, message, url?, details?, stack?}}` | Tauri: a `gui-runtime.jsonl` line about an app window's page (`preload`, `renderer-process`, `renderer-unresponsive`, `application-resources`); never reaches Node: `native_sink.rs` has the core write it (`logs.runtime`) with the window's id and the cwd of `window.cwd`. |
| `window.cwd` (event) | Node→shell | `{wcId, cwd}` | Tauri: the folder an app window works in (main's window record), when the window is made and on each change; the shell's `window.log` lines carry it. |
| `app.setDockIcon` | Node | `{}` + `bin` PNG | macOS `app.dock.setIcon`. |
| `app.setAppUserModelId` | Node | `{id}` | Windows AppUserModelID (also in `app.init`). |
| `app.setAsDefaultProtocolClient` | Node | `{protocol}` | `{ok: boolean}` — CEF only; Node no longer asks (W2): `momo://` is registered once, by the Windows installer (`electron-builder.win.yml` `protocols`) and the macOS bundle's `CFBundleURLTypes`. The CEF shell registers its own exe: Windows `HKCU\Software\Classes\<protocol>` (`shell\open\command` = `"exe" "%1"`), macOS LaunchServices (`LSSetDefaultHandlerForURLScheme`). |
| `app.showAboutPanel` | Node | `{}` | CEF only: macOS standard about panel using the init `aboutPanel` options; Windows: no-op. Tauri: the app menu's About items are AppKit's `about` role. |
| `app.getGPUInfo` | Node | `{kind: "basic"\|"complete"}` | `{info: {gpuDevice: [{vendorId, deviceId, active, driverVendor?, driverVersion?, deviceString?}]}, features: Record<string,string>}`. `features` is Electron's `getGPUFeatureStatus()` (`gpu_compositing` is `"enabled"`, `"disabled_software"`, …); the shim serves the sync `getGPUFeatureStatus()` from the last answer. Resolves once the GPU process reported (CEF `GetGPUInfo`/the `chrome://gpu` feature status), never earlier. |
| `app.startLaunchProtection` | Node | `{primary, enableGpu, disableGpu}` (booleans) | Tauri: `{guard, safeMode, software, stableAfterMs, logs}` after the selected profile's history/marker writes are attempted. Called once, before `app.init`. |
| `app.launchEvent` | Node | `{op: "identity"\|"healthy"\|"stable"}` | Tauri: `null` or `{log}` after recording the GPU or launch stability. |
| `app.previousRunEnd` | Node | `{ownPid: number}` | Tauri: the previous run's unclean-end report or `null`. Reads only this profile's runtime log. |
| `app.consumeHangReports` | Node | `{}` | Tauri: zero to two log records from the previous main-thread hang. The primary instance consumes the marker before starting its new heartbeat. |
| `app.diagnosticBundleFileName` | Node | `{title, localDate: [year, month, day], anonymized}` | Tauri returns the suggested `.zip` filename for the save dialog or Downloads. The month is 1-based. The title slug fits 40 UTF-16 code units without splitting a character. |
| `app.secondInstance` (event) | shell→Node | `{kind:"url", url}` / `{kind:"path", path}` / `{kind:"focus"}` | CEF only. After skipping the executable, the first `momo://` URL wins; otherwise the first non-switch directory in the running shell’s cwd, else focus. A relative path is passed unchanged and ignored by main, not resolved in the second launch’s cwd. Tauri: the shell opens the same request itself (`tauri-shell/src/entry.rs`) and sends no event. |
| `app.openUrl` (event) | shell→Node | `{url}` | CEF only: macOS `kAEGetURL` (and Windows protocol launches arrive as `secondInstance`). Tauri: the shell opens it itself; a `file:` URL is a folder or file (the window on it, else `session.spawnWindow {cwd}`). |
| `app.openFile` (event) | shell→Node | `{path}` | CEF only: macOS `kAEOpenDocuments`. |
| `session.spawnWindow` | shell→Node | `{cwd?}` | Tauri: `{win}` once Node made a window and its tab at `cwd` (with none, the saved layout, as a launch restores it), or `null` (a quit is approved, no tab could start). A Dock click with no window, the window shortcut, the tray or a menu item with none, an `momo://` link with none; New Window with the cwd `window.cwd` last told for the window it was chosen over; a folder (second launch, macOS open-file) no window's cwd is, resolved by the shell (`entry.rs` `resolve_absolute`, as `path.resolve`; a relative path is refused without asking). A folder some window's cwd is never reaches Node: the shell restores, shows and focuses that window. (`session.openPath` and `from` are gone, H final's twentieth unit.) |
| `session.ready` (event) | Node→shell | `{}` | Tauri: Node's startup windows exist and it answers `session.*`. Links, folders and second launches that reached the shell before wait for it and then run one at a time, in order; a spawn asked before it is dropped. The tray appears now (never under `MOMO_HEADLESS=1`). |
| `tray.update` | shell (native) | `{}` | Tauri: `{status: UpdateStatus, notAvailableAt: number\|null}` — asked each time the tray's menu opens (2 s; unanswered, the update item offers a check). `notAvailableAt`: epoch ms of the last check that found nothing (the item says "up to date" for 30 s after it). Answered in the shell (`native_sink.rs`), never sent to Node: the core's `appUpdate.tray` reads its updater owner (idle before main opened it). |
| `tray.runUpdate` (event) | shell (native) | `{action: "check"\|"download"\|"install"}` | Tauri: the tray's update item was clicked; answered in the shell (`native_sink.rs`), never sent to Node: the core's `appUpdate.run` runs the owner's `check` (manual), `download` or `apply` (this computer), as main's `checkForUpdate`, `downloadUpdate` and `applyUpdate` did. |
| `app.quit` | Node | `{intent: "ask"\|"approved"}` | Tauri orders the quit (`tauri-shell/src/quit_chain.rs`). Ask runs before, confirm, finalize, teardown, close, will, settle and exit. Approval skips confirm. |
| `app.restartWithSetup` | Node | `{file, silent, retryFailed}` | Windows. The shell admits one installer before ordinary teardown and starts it on a worker. Its PID or failure receipt releases update teardown. The worker replies after the start attempt, including elevation. An ordinary quit instead carries the downloaded setup in `app.exit` and starts it silently after successful shutdown. |
| `app.startUninstaller` | Node | none | Windows. Starts the bundled uninstaller beside the running shell, returning after its process starts. |
| `app.startUpdateSwap` | Node | `{app, version, relaunch, trigger, local}` | macOS. On the ordered reader the shell starts the swap helper, records the pending install before the following exit, and returns the helper log fields. |
| `app.updateReceipt` | Node | `{action}` or `{action:"record", mode:"nsis", trigger, version, local}` | `capture` remembers window presence before teardown. `record` writes the Windows install receipt and returns the helper log fields. `presence` reads a recent relaunch's presentation before restore. On the first loaded page `started` writes the start mark, consumes the prior receipt, and returns its log entries, local build outcome and held version. |
| `app.openUpdateImage` | Node | `{file}` | macOS. Reveals the downloaded manual DMG in Finder and opens it. |
| `app.quitHook` | shell→Node | `{step, update, code?, asked?: {approved}}` | `asked`: the shell asked for the quit itself since its last step (Tauri: Quit in the app menu `app-menu`, the tray `tray`, the last shown window's close `last-window`, a window's restart dialog answered "Restart now" `restart-prompt`/`crash-recovery`, a termination signal `signal`) and already wrote who asked to `gui-runtime.jsonl` (main's `app-quit` line, through the core's `logs.runtime`); Node takes it before the step's work: on `before` its `before-quit` writes no `shell` asker, and `approved: true` (no `confirm` follows) freezes main's state (`quitApproved`). One step at a time, each committing step (`finalize`, `teardown`) at most once; a stale answer is dropped. `before`/`confirm`/`close`/`will` answer a boolean (false vetoes; a later request resumes at `before`, never re-sending a committed step), `finalize`/`teardown`/`exit` `null`, `settle` 0 or 1 (the `exit` code). Any other answer stops the quit and is logged (`quit.fault`). |
| `app.activate` (event) | shell→Node | `{hasVisibleWindows: boolean}` | CEF only: macOS Dock click. Tauri: the shell decides (`RunEvent::Reopen`): no window → `session.spawnWindow`, none visible → the focused or first window comes back, else nothing; nothing at all once a quit is approved. |
| `app.childProcessGone` (event) | shell (native) | `{type, reason, exitCode, name?, serviceName?, launchDecision?}` | Never reaches Node on the Tauri shell: `native_sink.rs` writes main's `child-process` line and the guard's `{log}` through the core's `logs.runtime`, and a `relaunch` relaunches the shell. A WebView2 GPU failure can carry `{log, relaunch?}` after the guard writes the marker/history. Renderer crashes use `wc.event render-process-gone`. |

`Scheme = {scheme, privileges: {standard?, secure?, bypassCSP?, allowServiceWorkers?, supportFetchAPI?, corsEnabled?, stream?, codeCache?}}`
(Electron's `CustomScheme`). `app://momo` is the shell's own and is not registered here.

Not Node's to ask: single-instance (the shell enforces it before Node starts; `requestSingleInstanceLock()`
answers `true` locally), the userData choice (`app.setPath("userData", dir)` only updates Node's table; the
shell's own resolution of the same switch/env is authoritative and equal in every case main handles).

## 3. `win.*` (BrowserWindow)

| Method | Asks | Params | Result / notes |
|---|---|---|---|
| `win.create` | Node | `{winId, wcId, options}` | `{state: WinState}` — see options below. For `webPreferences.offscreen: true` there is no OS window: a windowless CEF browser (`wc.paint` events, `wc.frame`) and `state.visible` stays false. |
| `win.op` | Node | `{winId, op, args}` | `{}` unless noted; the ops below. |
| `win.closeRequested` | shell→Node | `{winId}` | CEF only (Tauri decides the close itself, `last_close.rs`; Node no longer answers this since W4, so the CEF shell closes the window). `{prevent: boolean}` — the person closed the window (caption button, Alt+F4, taskbar, ⌘W, `win.op close` is **not** this). The shim ran `close` listeners with `preventDefault`; the shell closes only when `prevent` is false, then emits `win.event closed`. No answer within 5 s counts as not prevented. |
| `win.state` (event) | shell→Node | `WinState` + `{winId}` | pushed after every change; the shim answers `getBounds()`, `isMaximized()`, … synchronously from it. |
| `win.event` (event) | shell→Node | `{winId, name, args?}` | `show`, `hide`, `focus`, `blur`, `minimize`, `maximize`, `unmaximize`, `restore`, `enter-full-screen`, `leave-full-screen`, `resize`, `move`, `ready-to-show`, `unresponsive`, `responsive`, `closed`. `focus`/`blur`/`closed` come *after* the `win.state` that shows their effect. |

`WinState = {bounds: Rect, normalBounds: Rect, contentBounds: Rect, visible, focused, minimized, maximized, fullscreen, title, opacity}`
(`bounds` is the outer rect, `contentBounds` the web area; `minimized` etc. as Chromium reports them).

`win.create` `options` — the `BrowserWindowConstructorOptions` main uses:
`x, y, width, height, minWidth, minHeight, show, useContentSize, enableLargerThanScreen, autoHideMenuBar,
icon` (an absolute file path), `backgroundColor`, `transparent`,
`titleBarStyle: "hidden"|"hiddenInset"`, `trafficLightPosition {x, y}`,
`titleBarOverlay {color, symbolColor, height}`, `backgroundMaterial: "mica"`,
`webPreferences {offscreen, backgroundThrottling, spellcheck, session: <partition name>, sandbox, contextIsolation,
nodeIntegration, webSecurity, navigateOnDragDrop}` (the sandbox/isolation fields are information: a CEF page never
has Node). The shim drops `webPreferences.preload`; the shell injects `out/preload/shell.js` itself into every
page of the **app session** (never into a Preview partition). The window loads nothing until `wc.op loadURL`.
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
`show`, `showInactive`, `hide`, `close` (Electron's `close()`: Tauri closes it as the person's close does, above; CEF:
`{force: true}`, Node already ran the `close` listeners and the window closes without `win.closeRequested`; the shell
then emits `win.event closed`), `destroy`, `focus`, `blur`,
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
| `wc.navigate` | shell→Node | `{wcId, kind: "will-navigate"\|"will-frame-navigate"\|"will-redirect", url, isMainFrame, isSameDocument, isRedirect}` | `{prevent: boolean}` — emitted only for pages whose Node side registered a listener for that kind (`wc.op watchEvents`, below), so a page nobody watches never blocks. The shell holds the navigation (CEF `OnBeforeBrowse`) for the answer (2 s, then **prevents**). |
| `wc.cdp.attach` | Node | `{wcId}` | `{}` — Electron `debugger.attach`: a DevTools session of the debugger's own on the page; `wc.cdp.message` carries its events. |
| `wc.cdp.detach` | Node | `{wcId}` | `{}` — its session ends, and with it what it set on the page (emulation, interception, scripts, auto-attach). |
| `wc.cdp.send` | Node | `{wcId, method, params?, sessionId?, debugger?: true}` | `{result}`; protocol error → `error.code "cdp"`. Without `debugger` it goes to the page's own session and works with or without `attach` (the shell registers its DevTools observer on first use); the shim builds `capturePage`, `printToPDF`, `sendInputEvent`, `insertText` and `executeJavaScriptInIsolatedWorld` on it. With `debugger` (the shim's `debugger.sendCommand`) it goes to the debugger's own session, or to `sessionId`, one under it. |
| `wc.cdp.message` (event) | shell→Node | `{wcId, method, params, sessionId?}` | the debugger's session's events (no `sessionId`) and those of the sessions under it; only while attached. The page's own session's events never come here. |
| `wc.cdp.detached` (event) | shell→Node | `{wcId, reason}` | the page went away or DevTools took the page. |
| `wc.frame` | Node | `{wcId, format: "jpeg"\|"png", quality?: 0..100, width?: number}` | `{width, height}` + `bin` = the page's **latest painted frame** encoded (offscreen browsers only), scaled to `width` DIP-independent pixels when given, never larger than the source. Encode only what is sent. |
| `wc.paint` (event) | shell→Node | `{wcId, width, height, scale}` | an offscreen browser painted (dirty rect dropped; the full frame is `wc.frame`). |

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
`setBackgroundThrottling {allowed}`, `ignoreBeforeUnload`, `close` (destroys the page), `watchEvents {names}`,
`forcefullyCrashRenderer` (CEF shell: ends the page's content process; `render-process-gone` `{reason: "killed"}`
follows). The Tauri host has no such op: it ends a stuck app page itself (`app_window.rs`, `page_watch`).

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
| `preload-error` | `[preloadPath, {message, stack}]` — the shell's injected `shell.js` threw |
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
| `view.create` | Node | `{viewId, wcId, webPreferences: {session: <partition name>, sandbox, contextIsolation, nodeIntegration, webSecurity, navigateOnDragDrop, inspect?: <wcId>}}` | `{}` — a CEF browser in a Views `BrowserView` with the partition's request context; not attached anywhere yet. The Tauri host's Preview reads `inspect` (that live Preview page's id, same partition): the view shows Chromium's DevTools for that page (`Target.openDevTools`), one per page; when the frontend ends by itself the inspected page gets `wc.event` `devtools-closed` `[{devtools: <this wcId>}]` |
| `view.op` | Node | `{viewId, op, args}` | ops: `attach {winId}` (`win.contentView.addChildView`), `detach {winId}` (`removeChildView`), `setBounds {bounds}` (window-content DIP), `setVisible {visible}`, `setBackgroundColor {color}`. A destroyed window's views are destroyed with it. |

`wc.op`/`wc.cdp.*`/`wc.event` serve a view's page by its `wcId`. `view.op destroy` / `wc.op close` destroys it.

## 6. `session.*` and `protocol.*`

A partition is CEF request context: `app` = the app session (`session.defaultSession`; shares `<userData>/shell-webview`
with the page), a name without `persist:` is in memory only, `persist:<name>` is `<userData>/shell-webview/Partitions/<name>`.

| Method | Asks | Params | Result |
|---|---|---|---|
| `session.create` | Node | `{partition, cache?: boolean}` | `{userAgent, acceptLanguages, spellCheckerLanguages: string[], availableSpellCheckerLanguages: string[], cachePath: string \| null}` — idempotent; the shim mirrors these for `getUserAgent()`, `getSpellCheckerLanguages()`, `availableSpellCheckerLanguages` and `getCachePath()`. `cachePath` is the folder of the partition's HTTP cache on disk (`app`: the shell's own `<userData>/shell-webview/Default/Cache`; `persist:<n>`: that partition's cache folder; an in-memory partition: `null`); disk care measures it and `session.op clearCache` must empty it, for `app` too |
| `session.op` | Node | `{partition, op, args}` | `setProxy {mode: "direct"\|"system"\|"fixed_servers"\|"pac_script", proxyRules?, pacScript?, proxyBypassRules?}`, `clearCache`, `clearStorageData`, `setUserAgent {userAgent, acceptLanguages?}`, `setSpellCheckerLanguages {languages}`, `addWordToSpellCheckerDictionary {word}`, `setPermissions {mode: "deny-all"\|"default"}` (the Preview denies every permission request **and** check; no round trip), `setDownloads {mode: "deny"\|"default"}` (denied: the shell cancels, and tells Node with `session.download`), `registerPreload {id, source}` (below), `handleScheme {scheme}`, `unhandleScheme {scheme}` |
| `session.download` (event) | shell→Node | `{partition, wcId, url, filename, mimeType, totalBytes}` | a cancelled download (`setDownloads deny`): the shim emits the partition's `will-download` with the page's `webContents` |

`registerPreload {id, source}`: the shell runs `source` (a classic script) in every frame's main world of that
partition before page scripts. It runs with one extra global function, `__momoSendSync(channel, payload)`, a
synchronous page → Node call answered by `ipc.sendSync` below (the Preview's alert/confirm/prompt shim,
`src/main/web/preview-dialog.ts`, uses it instead of Electron's `ipcRenderer.sendSync`). No other global exists in
such a script.

| Method | Asks | Params | Result |
|---|---|---|---|
| `protocol.request` | shell→Node | `{scheme, partition, url, method, headers: [[k, v]], hasBody}` + `bin` = the request body when `hasBody` | `{status, statusText, headers: [[k, v]], streamId}` — the answer is the head; the body follows as events `protocol.chunk {streamId}` (`bin`) and a final `protocol.end {streamId, error?}`, Node → shell. A `{cancel: id}` frame or `protocol.cancel {streamId}` (shell→Node event) means the page dropped the request. Range semantics are Node's (`momo-media://` answers 206 itself). A scheme registered with `stream` is read incrementally. |
| `protocol.chunk` / `protocol.end` (events) | Node | as above | |
| `protocol.cancel` (event) | shell→Node | `{streamId}` | |

A scheme is served by Node only on partitions that called `handleScheme` for it (`momo-media` on the app session,
`omp-visual` on a window's visual partition); a request for it elsewhere fails with `net::ERR_UNKNOWN_URL_SCHEME`.

### 6a. `previewProfile.*`: opt-in persistent Preview profiles (Tauri)

`preview-profile-<id>` (`<id>`: 32 lowercase hex the shell made) is one persistent Preview profile: its own Preview
browser whose user-data directory is `<userData>/preview-profiles/<id>/browser` (`shell-preview` `profiles`), so its
cookies, storage, HTTP sign-ins, DevTools targets and extensions meet no other profile's and no in-memory partition's.
Its cookies never cross `net.*`, and `clearCache`/`clearStorageData`/`setProxy` are refused on it (deleting the profile
clears it). Node calls these only for its own app window's person (`preview/host.ts` host policy); no answer carries a
path, a cookie or a password.

| Method | Asks | Params | Result |
|---|---|---|---|
| `previewProfile.list` | Node | `{}` | `{profiles: [{id, name, created, deleting, extensions: [{key, name, version, permissions, dangerous}]}]}` |
| `previewProfile.create` | Node | `{name}` | `{profile}` — its folder exists, no password or autofill is ever saved in it |
| `previewProfile.delete` | Node | `{id}` | `{deleted: id}` once its pages closed (each DevTools view first), its browser ended and its folder is gone; else an error and the profile stays listed (`deleting` when files remain; the next start removes them) |
| `previewProfile.stageExtension` | Node | `{profile, path}` | `{review: {token, profile, name, version, permissions, dangerous}}` — `path` is the folder the person picked: absolute, a real folder with a valid `manifest.json`, no link anywhere; its checked copy waits inside the profile |
| `previewProfile.commitExtension` | Node | `{profile, token, consent}` | `{extension}` — refused (`consent`) when `dangerous` is not empty and `consent` is not true; a running browser of the profile loads it at once |
| `previewProfile.discardExtension` | Node | `{profile, token}` | `{}` |
| `previewProfile.revokeExtension` | Node | `{profile, key}` | `{}` — uninstalled from the running browser first, then its record and copy are removed |

## 7. `menu.*`, `tray.*`

`MenuItem = {id: string, label?, type?: "normal"\|"separator"\|"submenu"\|"checkbox"\|"radio", enabled?, visible?, checked?, accelerator?, sublabel?, toolTip?, role?, submenu?: MenuItem[]}`.
The shim assigns every `id`; a click on an item with a JS `click` handler or a role it implements itself comes
back as `menu.click`. Roles the shim implements by itself are expanded before sending (it sets the label default and
accelerator); `role` stays set only for those that need native handling: macOS `about`, `services`, `hide`,
`hideOthers`, `unhide`, `front`, `zoom`, `quit`, `minimize`, `close` (and `appMenu`/`windowMenu` containers if used).
On macOS, `undo`, `redo`, `cut`, `copy`, `paste` and `selectAll` without a custom click handler also keep their
role. AppKit sends the action to the first responder. A native edit does not produce a second Node click.

Tauri: the application menu and the tray are the shell's own (`tauri-shell/src/app_menu.rs`, `tray.rs`; W3), built in
main's UI language (`app.language`) and run by the shell. Node uses `menu.popup` only (the text-field context menu); the
host answers `menu.setApplication` and `tray.*` `unsupported` and sends no `menu.click` or `tray.event`. Under the test
inspector (`MOMO_TEST_NODE_INSPECT=1`) Node may ask `menu.testClick {menu: "app"\|"tray", label}`: the shell chooses
the item with that label as a person's click does (the tray's menu after its `tray.update`), `{}` once found, `gone`
when no item has that label; any other run answers `unsupported`.

| Method | Asks | Params | Result |
|---|---|---|---|
| `menu.setApplication` | Node | `{menuId, template: MenuItem[] \| null}` | CEF only. `{}` — macOS menu bar; Windows: the window's menu bar is not shown (frameless), but accelerators of the items work while an app window has focus |
| `menu.popup` | Node | `{menuId, template, winId, x?, y?}` | `{itemId: string \| null}` — answered when the menu closes; `null` for a dismissal. Also emits `menu.event` `will-show`/`will-close` |
| `menu.click` (event) | shell→Node | `{menuId, itemId, checked?}` | CEF only: an item was chosen (application menu, accelerator, tray menu) |
| `menu.event` (event) | shell→Node | `{menuId, name: "will-show"\|"will-close"}` | tray/popup menus |
| `menu.testClick` | Node | `{menu: "app"\|"tray", label}` | Tauri, test inspector only (above) |
| `tray.create` | Node | `{trayId, images: [{scaleFactor, dataURL}], template: boolean, tooltip}` | CEF only. `{}` — the shell picks the closest representation to the display scale |
| `tray.op` | Node | `{trayId, op, args}` | CEF only. `setToolTip {text}`, `setImage {images, template}`, `setContextMenu {menuId, template}` (right/left click shows it per platform convention), `destroy` |
| `tray.event` (event) | shell→Node | `{trayId, name: "click"\|"right-click"\|"double-click"}` | CEF only. `click`: Windows left click and macOS click without a menu |

## 8. `dialog.*`, `clipboard.*`, `shell.*`, `notification.*`

| Method | Asks | Params | Result |
|---|---|---|---|
| `dialog.messageBox` | Node | `{winId?, options: {type, buttons, defaultId, cancelId, title, message, detail, scrollText?, checkboxLabel, checkboxChecked, noLink}}` | `{response, checkboxChecked}` — a sheet on macOS when `winId` is given. A `{cancel: id}` (Electron's `signal`) closes the box as the Esc key would and is still answered, with `cancelId`; the shim waits for that answer (`answerAfterCancel`). `scrollText` (Momo's, not Electron's) is text to read whole however long: macOS shows it in a fixed-size, scrolling, read-only box under the detail (with the detail itself when that passes 10 lines or 800 characters), so no text grows the alert past the screen; Windows shows it after the detail |
| `dialog.openDialog` | Node | `{winId?, options: {title, defaultPath, buttonLabel, filters: [{name, extensions}], properties: string[], message}}` | `{canceled, filePaths: string[]}` |
| `dialog.saveDialog` | Node | `{winId?, options: {title, defaultPath, buttonLabel, filters, message, nameFieldLabel, showsTagField, properties}}` | `{canceled, filePath?: string}` |
| `clipboard.readText` | Node | `{}` | `{text}` |
| `clipboard.writeText` | Node | `{text}` | `{}` |
| `clipboard.writePassword` | Node | `{text}` | `{}` after writing. The shell expires this copy after 60 s only if it still owns that revision. No text is read back. |
| `shell.openExternal` | Node | `{url}` | `{}` once the system's handler took the URL (the default browser, the mail app, a settings pane); no `url` → `error.code "invalid"`; a URL the handler refuses, or one `shell_args::validate_external_url` refuses (no valid scheme, a double quote, a control character) → `error.code "failed"`, logged as `shell.open_external_failed`. Tauri: `tauri-shell/src/native_services/shellops.rs` hands it on the UI thread to `external_open::open`, the one opener every external URL goes through (also the page's `system:open-external`, answered in the shell, and the shell's own links); a `test-automation` build with `MOMO_TEST_OPEN_EXTERNAL` set appends the URL to that file as a JSON line instead of opening it |
| `shell.openPageExternal` | Node | `{url}` | Like `shell.openExternal` for a link a page supplied, through the same `external_open::open`, but only `http:`, `https:` and a non-empty `mailto:` draft with no whitespace, control character or BOM open (`shell_args::page_external_url`, the same rule as the page's `system:open-external`). Anything else, a missing `url` included, answers `{}` without opening anything |
| `shell.openPath` | Node | `{path}` | `{error: string}` ("" on success), as Electron |
| `shell.showItemInFolder` | Node | `{path}` | `{}` |
| `shell.trashItem` | Node | `{path}` | `{}`; failure → `error.code "failed"` |
| `shell.beep` | Node | `{}` | `{}` |
| `notification.show` | Node | `{id, title, body, icon?, silent?, urgency?, timeoutType?, tab?}` | `{}`. Tauri: a card in the shell's popup (`tauri-shell/src/notification_popup/`), or the OS banner (Windows toast keyed on the AppUserModelID; macOS `UNUserNotificationCenter`) when Windows refuses notifications, the popup's window cannot be made or its page is not up within 3 s; muted from the popup's gear → only a `close` event with `reason: "muted"`. `tab`: a banner about that tab, kept until clicked, closed or failed |
| `notification.close` | Node | `{id}` | `{}` |
| `notification.closeTab` | Node | `{tab}` | `{}`: closes every banner still up about `tab` (the person looked at it); each one's `close` event follows |
| `notification.event` (event) | shell→Node | `{id, name: "show"\|"click"\|"close"\|"failed", reason?}` | |

Tauri files: `dialog.*` is `tauri-shell/src/native_chrome/dialog.rs` (the boxes' and dialogs' options read by
`shell_core::dialog_spec`) over `shell_core`'s `sys/dialogs.rs` / `sys_mac/dialogs.rs`, the macOS alert's layout tested
by `crates/shell/tests/mac_alert.rs`. `clipboard.*` is `tauri-shell/src/native_services/clipboard.rs` over the shell's
own `tauri-shell/src/sys/clipboard.rs` / `sys_mac/clipboard.rs` (the password copy's expiry, `shell_core::clipboard_password`).
`shell.*` is `native_services/shellops.rs` over `tauri-shell/src/sys{,_mac}/shellops.rs`, `notification.*`
`native_chrome/notification.rs` with the banners of `tauri-shell/src/sys{,_mac}/toast.rs`.

## 9. `screen.*`, `theme.*`, `power.*`, `shortcut.*`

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
| `shortcut.register` | Node | `{accelerator}` | `{registered: boolean}` — CEF only; Node no longer asks. Tauri registers the window shortcut (`CommandOrControl+Shift+O`, `window.toggle`) itself at start and toggles the windows (`entry.rs`). |
| `shortcut.unregister` | Node | `{accelerator}` | `{}` — CEF only |
| `shortcut.fired` (event) | shell→Node | `{accelerator}` | CEF only |
| `net.online` (event) | shell→Node | `{online}` | mirrors `net.isOnline()` |

Tauri files: `power.*` is `tauri-shell/src/native_services/power.rs` (the blockers' bookkeeping and the away rule;
`shell_core::desk_state` keeps the blocker set), `screen.*` `native_services/screen.rs` (`screen.changed` from
`shell_core::desk_state::displays_change`). Both are fed by `native_services/system.rs`: the hidden message window on
Windows, the system notification observers on macOS, over `shell_core`'s `sys/desk.rs` / `sys_mac/desk.rs` (displays,
idle time, battery, cursor point, the OS power assertions).

On macOS, `system.macPermission {permission, request}` queries or requests `microphone` or `notifications` in the signed host. Its reply is `{granted: true | false | null}`. Queries leave authorization unchanged. A null value requires checking System Settings.

The system-permission calls main makes on macOS (`systemPreferences.isTrustedAccessibilityClient(prompt)`,
`getMediaAccessStatus("screen")`) are `system.accessibilityTrusted {prompt}` → `{trusted}` and
`system.mediaAccessStatus {mediaType}` → `{status}`; both Node → shell, answered `{trusted: false}` /
`{status: "not-determined"}` off macOS.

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
  a timeout is treated as unavailable with that reason. It must not start CEF, a window, or a second Node, and must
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
| `ipc.routes` | Node | `{invoke: string[], send: string[], policy?: Record<string, {dir}>}` | `{}` — Tauri: the channels main serves, once, before its first window, plus `IPC_POLICY` so the shell hands it to each `momo-core` generation (`ipc.start`); refused (`invalid`) when a channel is also native or core-owned, or on a second hand-over |
| `ipc.call` | Node | `{channel, dir, args, caller: {key, window, connId, deviceId?}}` | `{value?}` — Tauri: a shell-native or core-owned channel's call by one of main's callers (a paired page's connection, an agent); `args` and `value` carry `$bin` (`value` omitted for JS `undefined`); refused (`invalid`) for a channel neither the shell nor the core serves |
| `ipc.sendSync` | shell→Node | `{wcId, frameUrl, channel, args}` | `{value}` — only `__momoSendSync` and Electron-style `sendSync` channels (`ipcMain.on` handlers that set `event.returnValue`); the shell blocks the page for the answer. Node answers when a handler sets `returnValue` — possibly much later (the Preview's dialog waits for a person, up to 60 s) — and with `null` when no handler listens. The shell sends `{cancel: id}` when the page stops waiting (navigated, closed). |
| `wc.send` | Node | (section 4) | |

Bytes: JSON cannot carry a `Uint8Array`, so the page and the shell write one as `{"$bin": "<base64>"}` anywhere inside `args` of `ipc.invoke` / `ipc.send` / `ipc.sendSync`, inside the `{value}` of an answer and inside `wc.send` `args`; the shell forwards the JSON untouched and the page-side reviver turns it back; the shim decodes incoming `args` to `Buffer` and encodes `Buffer`/`Uint8Array`/`ArrayBuffer` in answers and `wc.send`.

Tauri routes each app page call by `(dir, channel)` before it would become `ipc.invoke`/`ipc.send`
(`crates/tauri-shell/src/ipc_router.rs`): a channel in `ipc_router.json` runs in the shell and never reaches Node, even
when its handler fails; a channel in `crates/core/src/ipc/channels.json` goes directly `tauri-shell -> momo-core`
(`core_ipc.rs`, `client: "shell"`) and never reaches Node (failing `core_exited` if no core is running or the core ends
mid-call); a channel `ipc.routes` named goes to Node as above; any other call is refused (`invalid`,
`No handler registered for '<channel>' (<dir>)`; `denied` before `ipc.routes`).

`frameUrl` is the sending frame's URL (`event.senderFrame.url`); Node serves only `app://momo/` for app channels,
and `ipc.sendSync` from Preview partitions only for their registered preload (`__momoSendSync`).

### 12a. `core.*`: the core's owner (Tauri)

Main decides when an `momo-core` starts; the shell (`crates/core/src/owner.rs`) spawns it, holds its stdio and
ends it. Main speaks to the core over its own connection (`MOMO_CLIENTS`), never over the shell.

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

What the Rust shell does differently from this table or from Electron. README.md › Deviations has the user-visible list.

- **Startup**: `hello`'s answer carries `facts` (also `rendererRoot`, the folder served as `app://momo/`:
  `<appDir>/out/renderer`, or `<dirname(MOMO_APP_ENTRY)>/../renderer` for a pinned snapshot; the app folder is found by
  `out/preload/tauri.js`, never by the main bundle, `startup::layout`).
  `app.init` is answered `{}` once applied; that answer is Node's `ready` (there is no `app.ready` event). Node's argv after the
  executable is the shell's own argv after it. `MOMO_APP_ENTRY`, `MOMO_APP_DIR`, `MOMO_NODE`,
  `MOMO_TEST_USER_DATA_DIR`, `MOMO_TEST_NODE_INSPECT` are the shell's environment seams.
- **Ids**: Node's `winId`/`wcId`/`viewId` are used as sent; the shell's own counters only serve a create that omits them.
- **`app.exit`**: the shell records the exit before answering. Windows close without `win.closeRequested`; browsers that have not closed after 4 s do not hold the quit. Node's stdin stays open while its accepted exit finishes, so stdin EOF cannot overtake the receipt.
  Node dying unexpectedly still makes the shell exit 1 after logging it on stderr.
- **`app.secondInstance`** is sent for a second launch of the same user-data folder (named pipe, unix socket on macOS: `$TMPDIR/momo-<16 hex of SHA-256(userData)>-shell.sock`, `/tmp/…` when TMPDIR is long, 0600; the host socket Node gets is `…-host-<pid>.sock` beside it); the Tauri shell opens it itself instead.
  `app.openUrl`, `app.openFile`, `app.activate` are macOS only and unverified (CEF).
- **`wc.navigate`**: for main-frame navigations Node did not start itself. A click on a `file:` link is reported by the
  injected preload (`POST /__shell/will-navigate`) and the request is sent without waiting for the answer: Blink refuses
  that navigation before the browser process sees it, so it is always blocked.
  `isSameDocument` is always false. As in Electron, a reload, a back/forward step or a fragment change of the shown
  document is not asked about (`transition.rs`): the main script prevents every navigation it is asked about that it did
  not start, which would cancel a DevTools reload.
- **`wc.event`**: `did-navigate` carries status 200 / "OK" (CEF gives none there); `did-start-navigation` is per frame,
  with `frameProcessId`/`frameRoutingId` 0; `will-prevent-unload` is
  not produced (the before-unload dialog is accepted without asking).
- **`input-event`** comes from the page: once a page watches it, the shell enables `Runtime` and `Page` on the page's
  DevTools session and registers a script in an isolated world of its own (`momo-input`) that reports each trusted
  `pointerup`/`keyup` through a binding only that world has (`input_watch.rs`); the binding's calls never reach a
  debugger, and a debugger's detach arms the page again. A release on an out-of-process frame is not seen.
- **`wc.windowOpen`** is sent but not waited for: the popup is always cancelled.
- **`wc.op`**: `setBackgroundThrottling` and `ignoreBeforeUnload` are accepted and do nothing; `copyImageAt` copies through
  the page's clipboard API; `executeJavaScript` is CDP `Runtime.evaluate` (by value, promises awaited).
- **`wc.cdp.send`**: every call times out after 60 s with `timeout`. The debugger's session is a flat session the shell
  attaches to the page's own target (`Target.getTargetInfo`, `Target.attachToTarget {flatten: true}`) on the page's
  DevTools channel; commands sent before it exists wait for it, and `wc.cdp.detach` is `Target.detachFromTarget`.
  A detach, the session's end, or a session that could not be opened fails the debugger's waiting and in-flight
  commands at once (`gone`, "target closed while handling command", as Electron's debugger rejects them) and leaves
  the page unattached, so a new `wc.cdp.attach` makes a new session. When the page's DevTools agent detaches (CEF
  delivers none of the pending answers then), every pending command fails the same way, an attached debugger hears
  `wc.cdp.detached`, and a page that watches `input-event` arms it again.
- **Edit `wc.op`s** (`undo`, `redo`, `cut`, `copy`, `paste`, `pasteAndMatchStyle`, `selectAll`, `delete`) sent to a
  window's own page act on the page of that window that last took keyboard focus (it took the OS focus, or a key it
  left unhandled came from it), as Electron's menu roles act on the focused webContents: a Preview view the person
  typed in.
- **`wc.frame`**: `width` scales by area averaging, never up.
- **`win.op`**: `setMenuBarVisibility`, `setAutoHideMenuBar`, `setBackgroundMaterial` (Mica is set at creation) are
  accepted and do nothing. `setProgressBar {value, mode?}`: Windows shows it through `ITaskbarList3` (`value` 0..1
  determinate, below 0 removes the bar, above 1 indeterminate; `mode` none, normal, indeterminate, error or paused
  overrides), retried for 2 s while the taskbar button does not exist yet; macOS draws it on the Dock tile with an
  `NSProgressIndicator` (UNVERIFIED); on a window that cannot take focus `show` and `showInactive` do not activate and
  `win.state.focused` stays false.
- **macOS focus**: `setFocusable(false)` has no window flag there; the shell keeps it per window (the window never reports
  `focused`, `show` does not activate it) and `showInactive` shows the window and hands key status back at once (never
  `NSApp activate`). A created window's size is set again when Views made it 1 px off the requested one (UNVERIFIED on a Mac).
- **`win.closeRequested`** (CEF only): no answer within 5 s closes the window.
- **`view.*`**: a view is hidden until its first `setVisible`/`setBounds` with a non-empty size; an empty `setBounds` only
  hides the view (a zero-sized browser view is a fatal check in Chromium).
- **`session.*`**: `setProxy` writes Chromium's `proxy` preference. The system proxy a spawn takes is not the shell's: the
  core reads it (`proxy.resolve`, `crates/sysproxy`). `setSpellCheckerLanguages {languages}` normalises the codes (`en_US` to `en-US`; a language without
  a dictionary falls back to its bare or first regional one, else is dropped) and writes Chromium's `spellcheck.dictionaries`
  (and `browser.enable_spellchecking`) on the partition's context; `addWordToSpellCheckerDictionary {word}` adds to the
  profile's custom dictionary through a page of that partition and answers `failed` when it has none yet. Chromium
  downloads a language's dictionary on first use (needs network) or uses the OS spellchecker where it has the language.
  `session.create` reports `spellCheckerLanguages` (what was set; for `app` the preference's value), the fixed
  `availableSpellCheckerLanguages` list of Chromium's dictionary codes and `cachePath` (`app`:
  `<userData>/shell-webview/Default/Cache`; `persist:<n>`: `<userData>/shell-webview/Partitions/<n>/Cache`, inferred;
  in-memory: `null`). `clearCache`/`clearStorageData` on `app` run DevTools `Network.clearBrowserCache` (plus
  `clearBrowserCookies`) on the first app page, never touching Local Storage, and clear the global context directly only
  when no page exists. They do nothing for an in-memory partition (clearing a Chrome-style in-memory context ends the
  process). Creating the Preview's two in-memory contexts logs Chromium's non-fatal `NOTREACHED hit. Observers can only be
  added once!` on stderr.
- **Answers that are not ready at `open`** (`ipc.invoke` through `scheme.rs`, `protocol.request`): the pending response is
  stored before the request leaves, and `shell_core::handshake` orders the reply against `ResourceHandler::Open`: a reply
  that arrives before `open` returns is handled by `open` itself (`handle_request = true`, no callback), one after it
  calls `Continue`. (Before this the reply could be overwritten by `open`'s own placeholder: an empty body, seen on macOS as
  `Unexpected end of JSON input` in the page.) The page script rejects an empty answer as `shell answered nothing for
  <channel>`.
- **`enableLargerThanScreen`** (window option): the window delegate's maximum size is lifted to 16384 so Windows' own clamp
  to the display (`WM_GETMINMAXINFO`) does not apply; macOS is not handled (UNVERIFIED whether Views clamps there).
- **`protocol.request`**: request headers are one `[name, value]` pair per value; a failed head fails the request with
  `ERR_FAILED`.
- **`ipc.sendSync`** is sent from a `prompt()` the Preview preload's `__momoSendSync` makes (message starting with NUL +
  `omp-sync:`); it is answered when Node answers, and the page waits in the dialog meanwhile, not the UI thread.
- **Page transport**: `Uint8Array` crosses as `{"$bin": "<base64>"}` in `ipc.invoke`/`ipc.send` args, `wc.send` args and
  `{value}` of an invoke answer; the shim decodes and encodes it.
- **`dialog.*`**: Windows dialogs run on a thread of their own (their modal loop does not block CEF's UI thread); a
  macOS `messageBox` is app-modal, not a sheet. A cancelled message box: Windows clicks the TaskDialog's IDCANCEL,
  macOS queues an `abortModal` on the main queue that acts only while that alert's own modal session is live, so a late
  cancel never ends the next alert. File dialogs are not cancelled.
- **`notification.*`**: WinRT toasts keyed on the AppUserModelID; without a Start-menu shortcut carrying it a toast may
  not show, though `show` is still reported.
- **`theme.setSource`** is a browser-wide colour scheme: `RequestContext::set_chrome_color_scheme` (SYSTEM/LIGHT/DARK) on the global
  context and every partition's, in force before a page loads (a page's `<head>` script reads `prefers-color-scheme`
  synchronously), plus CDP `Emulation.setEmulatedMedia` on each page as a second hold; it reaches
  native chrome: Windows sets `DWMWA_USE_IMMERSIVE_DARK_MODE` on every window (when the source changes, on window creation
  and on an OS theme change), macOS sets `NSApp.appearance` (UNVERIFIED).
- **`app.childProcessGone`**: CEF has no callback for a helper process ending, so a thread polls the shell's children once
  a second and reports a gone non-renderer, non-crashpad child. Windows: ToolHelp plus `--type=` from the command line, the
  exit code from the process handle; reasons come from the NTSTATUS table in `shell_core::childproc::reason` (exit code 1 is
  `killed`). macOS (UNVERIFIED): children from `proc_listpids(PROC_PPID_ONLY)`, `--type=` read once from `KERN_PROCARGS2`,
  only for the GPU process and the long-lived utility services (network, audio, storage: other utilities finish
  normally); each is followed by a kqueue (`EVFILT_PROC`, `NOTE_EXIT | NOTE_EXITSTATUS`) that hands over its wait status
  without reaping it: exit 0 is `clean-exit`, another code `abnormal-exit`, SIGINT/SIGKILL/SIGTERM `killed`, any other
  signal `crashed` (`exitCode` the code or the signal), so a GPU process that ends cleanly never triggers the software
  relaunch. A helper that lives under a second, or ends before it could be watched, is missed, and nothing is reported
  once the shell
  is exiting (an app quit).
- **`win.event`** `unresponsive`/`responsive` is sent for a window's main page in addition to its `wc.event`; views and
  Preview pages produce only the `wc.event`.
- **`wc.event preload-error`** `[preloadPath, {message, stack}]` is produced for `shell.js` throwing in an app page, via
  `POST /__shell/preload-error`; a throw in a Preview partition's preload (`app.rs`) is not reported.
- **`net.resolveHost`**: `cacheUsage: "disallowed"` (or `"disabled"`) resolves with the OS resolver (`getaddrinfo`) on a worker thread, bypassing any host cache (the OS resolver's cache still applies, and it answers `net::ERR_NAME_NOT_RESOLVED` after at most 15 s; `staleAllowed` behaves as `allowed`).
- **Application menu accelerators** are matched by a message hook for typed keys; a key sent through the DevTools protocol
  (the e2e harness) reaches the shell as an unhandled key event and is matched there.
- **`MOMO_TEST_SHELL_FAIL_START=1`** (test seam): the shell exits 1 right after CEF initialised, before `app.init` is
  answered, so the installer's swap-back path can be exercised. The "app started" mark (`<userData>/app-started.json`) is
  written by the app's main script, not by the shell.
- **macOS helpers**: with the launcher layout the shell runs as `Contents/MacOS/momo-shell`, and CEF names its helpers
  after the running executable (`momo-shell Helper (GPU).app`). The shell sets `CefSettings.main_bundle_path` to the .app
  and `browser_subprocess_path` to `Contents/Frameworks/Momo Helper.app/Contents/MacOS/Momo Helper` (only when that
  file exists; `startup::mac_bundle_paths`, logged as `cef.helper`). Whether CEF 156 then derives the `(GPU)`/`(Renderer)`/
  `(Plugin)`/`(Alerts)` variants from that path rather than from the executable is not confirmed from its source:
  UNVERIFIED until a macOS runner starts the GPU process with only the `Momo Helper*` apps in the bundle.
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
  launch); every CEF process runs with `--use-mock-keychain`; Cmd-Q sends `app.quitRequested`. All macOS code is
  unverified on a Mac.
