# Electron APIs `src/main` uses, and what the shell swap did to each

Static inventory, 12 Nov 2026 (every `import … from "electron"`, `original-fs`, `electron-store`, `electron-updater`
in `src/main/**` and `src/preload/**`, plus the members they call). `native/momo/crates/shell/PROTOCOL.md` has the
frames; `electron/*.ts` has the shim. `electron-log` is a dependency nothing imports.

## Used by main, served by the shim as under Electron

| Module | Members main uses |
|---|---|
| `app` | `isPackaged`, `name`/`getName`/`setName`, `getVersion`, `getAppPath`, `getPath` (userData, appData, temp, downloads, exe…), `setPath`, `getLocale`, `getPreferredSystemLanguages`, `commandLine.{appendSwitch,hasSwitch,getSwitchValue}`, `disableHardwareAcceleration`, `setAppUserModelId`, `setAboutPanelOptions`, `setActivationPolicy`, `requestSingleInstanceLock`, `whenReady`, `quit`, `exit`, `relaunch`, `hide`, `getGPUInfo`, `getGPUFeatureStatus`, `dock.setIcon`; events `ready`, `before-quit`, `will-quit`, `quit`, `window-all-closed`, `browser-window-created`, `browser-window-focus`, `child-process-gone` |
| `BrowserWindow` | `new` (+ `webPreferences`, `presence`: the shell places, draws and first shows an app window itself), `getAllWindows`, `getFocusedWindow`, `fromWebContents`, `id`, `webContents`, `contentView.{addChildView,removeChildView}`, `show`, `showInactive`, `hide`, `close`, `focus`, `restore`, `minimize`, `maximize`, `isDestroyed`, `isVisible`, `isFocused`, `isMinimized`, `isMaximized`, `getBounds`, `getContentSize`, `setOpacity`, `setIgnoreMouseEvents`, `setSkipTaskbar`, `setFocusable`, `loadURL`, `loadFile`; events `close`, `closed`, `show`, `hide`, `minimize`, `restore`, `ready-to-show` |
| `webContents` | `id`, `send`, `getURL`, `getTitle`, `isLoading`, `isDestroyed`, `loadURL`, `stop`, `reload`, `executeJavaScript`, `executeJavaScriptInIsolatedWorld`, `setWindowOpenHandler`, `session`, `replaceMisspelling`, `copyImageAt`, `getZoomFactor`/`setZoomFactor`, `navigationHistory.*`, `setWebRTCIPHandlingPolicy`, `setFrameRate`, `invalidate`, `startPainting`, `stopPainting`, `capturePage`, `printToPDF`, `sendInputEvent`, `insertText`, `getUserAgent`, `close`, `debugger.{attach,detach,isAttached,sendCommand,on}`; events `did-start-loading`, `did-stop-loading`, `did-finish-load`, `did-fail-load`, `did-navigate`, `did-navigate-in-page`, `did-start-navigation`, `page-title-updated`, `dom-ready`, `render-process-gone`, `console-message`, `context-menu`, `input-event`, `unresponsive`, `responsive`, `will-navigate`, `will-frame-navigate`, `will-redirect`, `will-attach-webview` (never raised: no `<webview>` exists), `will-prevent-unload`, `paint`, `destroyed` |
| `WebContentsView` | `new({webPreferences})`, `webContents`, `setVisible` |
| `session` | `defaultSession`, `fromPartition`, `clearCache`, `clearStorageData`, `setProxy`, `setUserAgent`/`getUserAgent`, `getSpellCheckerLanguages`/`setSpellCheckerLanguages`/`availableSpellCheckerLanguages`, `addWordToSpellCheckerDictionary`, `setPermissionRequestHandler`/`setPermissionCheckHandler` (deny-all handlers only), `registerPreloadScript`, `protocol.handleNative` (an opt-in to a scheme the shell serves from the core; main has no scheme handler), `on("will-download")` |
| `protocol` | `registerSchemesAsPrivileged`, `handleNative` |
| `ipcMain` | `handle`, `on` (through `IpcRegistry`, and the Preview's dialog channel) |
| `Menu` | `buildFromTemplate`, `popup` (the text-field context menu); template `role` (the edit roles), `accelerator`, `submenu`, `click`. The app menu and the tray are the shell's own (`tauri-shell/src/app_menu.rs`, `tray.rs`) |
| `dialog` | `showMessageBox`, `showOpenDialog`, `showSaveDialog` (with and without an owner window) |
| `clipboard`, `shell` | `writeText`; `openExternal`, `openPath`, `showItemInFolder`, `trashItem` |
| `Notification` | `new`, `show`, `close`, `on("click"/"close")` |
| `screen`, `nativeTheme`, `powerMonitor`, `powerSaveBlocker` | `getPrimaryDisplay`, `getAllDisplays`; `themeSource`; `on("suspend"/"resume"/"unlock-screen"/"on-ac"/"on-battery")`, `isOnBatteryPower`; `start`, `stop` |
| `net` | `isOnline`, `resolveHost` (`fetch` and `request` left the shim with the shell's HTTP transport, H final's twenty-second unit) |
| `nativeImage` | `createFromPath`, `createFromDataURL`; `addRepresentation`, `setTemplateImage` |
| `safeStorage` | `isEncryptionAvailable`, `encryptString`, `decryptString` |
| `electron-store` | `app.getPath("userData")`, `app.getVersion()`, `ipcMain.on("electron-store-get-data")`, `shell.openPath` |
| `electron-updater` | none since U1 (25 Nov 2026): the core reads the release and downloads the installer (`updateFeed.fetch`, `updateFeed.download`); the shell starts the Windows setup (U2). `net.request` (and its `login`) had no caller left in main and is deleted, with `net.fetch` (H final's twenty-second unit) |
| `process` | `resourcesPath`, `getSystemVersion()` (`facts.os.version`, which `system_info.rs` maps from the kernel) and `versions.shell`, defined by the shim from the facts (the shell sends no `chrome`: a Tauri host has no Chromium version) |

## Made different, and what each call site does now

| Electron | Why it cannot stay | Now |
|---|---|---|
| `clipboard.readText()` | the clipboard is the shell's; a socket round trip is asynchronous | the shim's `readText()` throws; `shell-host/shell-calls.ts` `readClipboardText()` asks. Callers: `index.ts` (`readClipboard` of the Memory password copy, whose check now awaits) and `ipc.ts` (`gui_clipboard_read`, whose tool result now settles on the answer) |
| `powerMonitor.getSystemIdleTime()` | same | throws; `systemIdleSeconds()` is read just before each auto-install look (`updater.ts` `tickAutoInstall`), and the scheduler's synchronous facts hold that last value: never ahead of the moment of decision, so a person who just touched the computer is not taken for idle (it can only be older) |
| `nativeTheme.shouldUseDarkColors`, `systemPreferences.getAnimationSettings()` | the theme is the shell's and nothing pushes it since `theme.changed` left (H final's nineteenth unit) | throw; `shouldUseDarkColorsAsync()` / `getAnimationSettingsAsync()` ask `theme.facts`. Callers: the diagnostics' Reduce motion line (`index.ts`, `prefersReducedMotion()`, unknown when the shell does not answer) and `e2e/window-theme.e2e.ts` |
| `systemPreferences.isTrustedAccessibilityClient`, `getMediaAccessStatus` | same (macOS) | throw; `accessibilityTrusted()` / `screenRecordingGranted()`; `MacPermissionDeps` accept a promise |
| `NativeImage#resize/toPNG/toJPEG` on a captured or painted page | no bitmap codec in main; the shell holds the pixels | `capturePage` returns PNG bytes that remember how to be captured again at another scale (`fitImage()` in `shell-host/image.ts`: `Page.captureScreenshot` `clip.scale`); a paint is a frame the shell encodes on request (`encodeImage()`, `wc.frame`). the Preview's region capture and the Preview check are the shell's own (`tauri-shell/src/preview/tabs`, B3-50, the same `clip.scale` retake); a paired viewer's offscreen page is encoded by the shell's own stream (`tauri-shell/src/preview/stream.rs`, B3-48), never in main |
| `session.setPermissionRequestHandler(fn)` | a function cannot cross the socket | probed once with every permission: deny-all becomes the shell's `setPermissions deny-all` policy; a handler that grants anything throws |
| `registerPreloadScript` of the Preview's dialog shim | it used `contextBridge` and `ipcRenderer.sendSync`; the Tauri host's Chromium has neither | deleted: the page's own dialog is blocked by Chromium and the host's Preview owner (`dialogs.rs`) asks the paired viewer whose stream shows the page (`tauri-shell/src/preview/stream.rs`, B3-48) from `Page.javascriptDialogOpening`; nothing reaches main and the shim has no `ipc.sendSync` |
| `process.versions.electron` (system info, feedback, diagnostics) | no Electron | the shim's `shellEngine` (`facts.versions.engine`, `momo-shell 0.1.0`, the words `system:info` answers); the shared type's key stays `electron`, the labels read "Shell" |
| `process.defaultApp`, `process.execPath` | main is `node <bundle> <the shell's args>` | `index.ts` reads arguments from `process.argv.slice(2)`; `updater.ts` reads the bundle from `app.getPath("exe")` and reopens with `process.argv.slice(2)` |
| `original-fs` / `node:original-fs` | no asar: nothing patches `fs` | every import is `node:fs`; `user-folder-fs.test.ts` (the guard against the patched `fs`) and the vitest alias are gone |
| `app.asar` identity (window.ts' "resources changed" restart) | no archive | the renderer entry `out/renderer/index.html`'s identity |
| `win.webContents` `preload` option | the shell injects `window.omp` itself | dropped from `window.ts`; `src/preload/index.ts` (contextBridge + `webUtils`) is deleted once `src/preload/shell.ts` exists (`fs.pathForFile` is the shell's) |
| `autoUpdater` (Squirrel) | not in the shell | gone from the shim (H final's twenty-third unit): nothing in main used it since electron-updater left the app (U1). macOS "relaunch"/"manual" modes never called it |
| HTTP cache folder (`<userData>/Cache`, disk care) | CEF keeps it under `<userData>/shell-webview` | `shell-calls.ts` `defaultSessionCachePath()` (the shim `Session.getCachePath()`, from `session.create`'s `cachePath`) feeds `DiskCare`'s `httpCachePath`; null → the Electron path |

## Deleted

`src/main/user-folder-fs.test.ts`; the `original-fs` alias in `vitest.config.ts`; the `electron`/`original-fs`
externals in `electron.vite.config.ts` (and the `electron`/`original-fs`/`node:original-fs` allowance in
`scripts/check-main-bundle.ts`); `process.defaultApp` branches in `deep-link.ts` and `index.ts`; the `preload:`
option of `window.ts`; `process.getSystemVersion()`/`process.versions.electron` reads; `Electron.*` sync NativeImage
handling in the former `web/preview-stream.ts` (the shell streams a viewer's page since B3-48).

W2 (the entry points moved to `tauri-shell/src/entry.rs`): `deep-link.ts`; `app.on("activate" | "open-url" | "open-file")`
and `app.onSecondInstance`; main's own `momo://` registration (the installer and the bundle register the scheme);
`globalShortcut` (the shell registers the window shortcut itself).
