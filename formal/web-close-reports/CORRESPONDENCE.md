# Correspondence: WebCloseReports.tla ↔ code

| Model | Code | Atomic because |
|---|---|---|
| `Edit(p, v)` | `src/renderer/web/FileEditReporter.tsx` effect on `fileEditDirty`/`fileEditTabId`/`activeTabId` → `reportFileEdits` | one React effect run; the frame joins the socket's FIFO |
| `Connect(p)` | the core's router `Host::attach_conn` (`web/router.rs`; a new connection, `connId` a random UUID) | under the router's lock |
| `Greet(p)` | `FileEditReporter`'s `onConnectionState("open")` → send | the page's own effect, after the hello |
| `Drop(c)` | the core's `Host::finish` (`web/router.rs`): the connection leaves the router and `state.file_edits.forget(conn_id)`, under the router's lock | one synchronous run under the lock `receive` also takes; the core refuses the connection's frames from the moment it ends |
| `Deliver(c)` | the core's `Host::receive` (refuses an ended connection) → `Host::dispatch` (authorizes as `IPC_POLICY` says, `workspace`) → `Host::file_edit_report` → `FileEditReports::report` | one synchronous run under the router's lock: nothing awaits, and only exactly one `{dirtyTabId}` is a report (`file_edits::parse_report`), so a frame carrying a picture is never one (pinned: `ws-router.test.ts` "a page's Files-edit report") |
| `Write` / `Forget` | `FileEditReports::report` / `forget` (`web/file_edits.rs`): one connection's entry | HashMap insert/remove |
| `Edits(t)` | `FileEditReports::edits` | pure read |
| `CloseStep(t)` | `tab_close_step` (`native/momo/crates/agentctl/src/agentctl/rules/tab_close.rs`, the core's one close rule) minus `looked`/`userTouched` | pure |
| `CloseDecide(t)` | `desktop_control.rs` builds the tab snapshot with `router::file_edits`. In `sessions/stop.rs`, `close_tab` reads that snapshot and `close_tab_now` applies `tab_close_step`. | The decision runs synchronously before awaiting the host's release. |
| `HostRequest(t)` | `close_on_host` verifies the captured entry and turn, then calls `RemoteTab::close_host_turn` inside `router::unless_dirty` | The client submits the request synchronously under the report lock. The reply future is awaited after the lock is released. |
| `HostRefuses(t)` | The host rejects the close, the link ends, or its reply belongs to a replaced tab | The device keeps the tab. |
| `CloseRelease(t)` | The `release` handler in `desktop_control/callbacks.rs` passes the page's host and device to `close_tab`. The pool calls `release_entry`, which guards removal with `router::unless_dirty`. | The pool checks the report and removes the entry in one closure. Reports received during the policy read or host acknowledgement still protect the local editor. |

## Abstractions that could hide a bug

- One window: the store's device filter is not exercised here (`file_edits.rs` tests every order over two devices instead).
- The model tracks unsaved edits, not turns or terminals. A refusal by the turn check leaves the tab open; it is not evidence that a paired host still has the same turn.
- Frames are FIFO per connection and never duplicated (a WebSocket).
- `Greet` sends from the page's current editor state; the real page sends `fileEditTabId ?? activeTabId` when dirty, which the model folds into `edit[p]`.
- The `SplitDispatch` switch is how the model says "the report is recorded in the frame's own run"; the code keeps it because the router answers `FILE_EDIT_REPORT` inside `dispatch`, never through main's `#dispatch` (which may await a picture's upload).
- The `SplitRelease` switch is how the model says "the release's last check and the removal are one step"; the code keeps it because `release_entry` removes the entry inside `unless_dirty`, holding the router's lock (a check in main followed by a separate `releaseTab` call would be the mutation).

## Closed gaps: a report during the release's awaits, and between the check and the removal

Before `stillClosable`, a dirty report that landed after `close_tab` decided and before `releaseTab` ran (during `refreshExitPolicy`) did not stop the release (`NoLateDirtyRelease` failed, 7 steps); the `no-recheck-before-release` mutation puts that gap back. Since C2 the store is the core's router's, whose threads record reports while main runs, so a check in main followed by the pool's removal in a second call would let a report land between them. The pool removes the entry inside the router's lock instead (`unless_dirty`), and the `split-release` mutation puts the two-step version back. Both must be detected.
