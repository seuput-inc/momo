# momo-shell (`shell_core`)

The library `tauri-shell` (`../tauri-shell`, the app's window host on the system WebView) links with default features
off, and the macOS rollback launcher `momo-launcher`. It holds what the launcher and the host share and the pure,
testable parts of the host: no Tauri, no window code, no CEF. The host itself (windows, pages, the host socket and
its named pipe, the Node child, menus, tray, toasts, the clipboard, the shell's verbs) is `tauri-shell`'s; its README
describes the runtime.

It is a cargo workspace of its own, excluded from `native/momo`'s (`exclude = ["crates/shell", …]`), so the core
workspace and `cargo test --workspace` never build it. `bun run build:tauri` builds both binaries from the
`tauri-shell` workspace (its `[[bin]] momo-launcher` points at `src/launcher_main.rs` here).

```
cargo clippy --all-targets -- -D warnings      # in this folder; add --target x86_64-pc-windows-msvc for the Windows half
cargo test
```

## Layout

| Path | What |
|---|---|
| `PROTOCOL.md` | the host protocol between the shell and Node (method table by namespace, deviations in §14) |
| `src/startup.rs` | before any window: the user-data folder, the single-instance name and host socket path, where the app and Node are, how the shell was started |
| `src/facts.rs`, `src/facts/app_icon.rs` | the facts `hello`'s answer carries (paths, locale, displays, `safeStorage`'s key), read from the OS |
| `src/migrate/` | Electron's user-data folder read as it is: the `safeStorage` key and the `file://` origin's Local Storage, exported once |
| `src/dialog_spec.rs` | `dialog.*` parameters as typed specs and the decisions both platforms share |
| `src/desk_state.rs` | the screen / theme / power namespaces' pure state (display diff, theme override, power blockers) |
| `src/hotkey.rs` | global-shortcut accelerators parsed and mapped to Windows virtual-key or macOS key codes |
| `src/idle_time.rs` | seconds since the last input; not a module of this crate: `crates/base` includes the file by path |
| `src/launcher.rs`, `src/launcher_main.rs` | `momo-launcher` (macOS `Contents/MacOS/Momo`): starts `momo-shell` and, on the first launch of an updated version, puts the last release back if the app never reports it started (PROTOCOL.md §14) |
| `src/sys/` | the library's raw Win32 (`unsafe` allowed there, each block with `// SAFETY:`): COM on a thread, DPAPI and known folders, the hidden broadcast window, TaskDialog and item dialogs, the system facts |
| `src/sys_mac/` | the macOS twin: notification observers and hotkeys, NSAlert / open and save panels, the keychain's `safeStorage` key, the system facts |
| `tests/mac_alert.rs` | the macOS message box's layout (no libtest harness: AppKit builds windows on the main thread) |
| `cef-pin.json` | left from the CEF shell; only `scripts/generate-third-party-notices.ts` still reads it |

The Windows calls only the host makes (toasts, menus, the taskbar, window styles, the shell's verbs, the clipboard,
child processes, durable file replace, the named pipes) are `../tauri-shell/src/sys/`; the macOS ones
`../tauri-shell/src/sys_mac/`.
