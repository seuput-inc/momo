# Correspondence: worker-reopen

Sync commit: the `syncCommit` of `worker-reopen` in `formal/manifest.json`. The `@code` tags in `tla/WorkerReopen.tla` are the machine-checked half of this map.

## State

| Model | Code |
|---|---|
| `fence` | `Desktop.removing.held` (`pool/removing.rs` `Fences`): no entry, `YIELDING`, `WANTED`, `COMMITTED`. A person's removal starts at `COMMITTED` |
| `removed` | `Fences.deleted`: folders a committed removal deleted since this core started |
| `mutating` | `MUTATIONS` (`sessions/deleted.rs`), held by a `Mutation` |
| `asking`, `mark` | `ASKED`: `Asked.opening` (one per `Opening`) and `Asked.refused` |
| `session = "gone"` | the file is gone and the tombstone written |
| `pc[o]` | where an open is: `read` (header, folder), `acquire`, `admit`, `waiting` (in `way`), `reserved` (its pool entry), `held` (`session_file` registered), `open` |
| `kind`, `own`, `hook` | constants of a run: how an open comes, whether the folder is a worktree Momo made, whether the repository has `.momo/worktree-archive` |
| `refused`, `lost`, `wavered`, `trouble` | history, for the properties |

## Steps

| Model | Code | Abstraction |
|---|---|---|
| `Hear` | `ipc/tabs/opening.rs` `spawn`, `new_window` | the mark is the first thing an open does |
| `Probe`, `TabOpen`, `Vanish` | `sessions/ipc/peer.rs` `sessions.folder`, then `pool/peer.rs` `open` | the device may never send the second request |
| `ViewEnded` | `pool/peer.rs` `open`, `Opening::unasked` | |
| `ReadFolder` | `open_tab`: the native handle's cwd, or `stored_folder` | |
| `Acquire`, `Admit`, `Released`, `TimeOut` | `pool/windows.rs` `try_acquire`, `acquire_slot`; `removing::way` | `Admit` is the stretch from `way`'s last look to the reserved entry. A folder seen to be there again after its removal is let in |
| `Register`, `Opened` | `acquire_as`, `register_session_file_of`, `Opening::opened` | the check and the registration are one stretch: the desktop answers `acquired` without yielding |
| `Candidate` to `Erase` | `work/retire.rs`, `desktop_gui/repository.rs`, `sessions/ipc/lifecycle.rs` | the reads between two looks at the mark are one step |
| `AskBefore*`, `SwapBefore*` | the closure `Claim::commit` returns | Reading `asked` and the swap are two steps because an open runs on another thread than Git. Once committed, the closure returns true without repeating the session or checkout checks, even when Git calls it again after the archive hook. |
| `PersonDeletes` to `PersonDrops` | `sessions.delete` without `onlyIfClosed`; `claim_removal` | |
| `Restart` | a new core | folder and session are all that is left |

## Every way into a session's tab

A path missing here is a path the model does not speak for: F7 was one. Each must be the kind it is listed as.

| Way | Code | Kind |
|---|---|---|
| A click, a saved link, a paired page | `ipc/tabs/opening.rs` `spawn` | `stock`, `native` |
| A new window | `new_window` (`ask`, then the window's own open) | `stock`, `native` |
| A bot's link | `bot`, then `pool::open_bot` or `spawn` | `stock`, `native` |
| An agent's message to a closed child, or its reopen | `agentctl` `send_target` and `open`, both through `desktop_control/callbacks.rs` `spawn` | `stock`, `native` |
| A paired computer | `sessions.folder`, `pool/peer.rs` `open` | `peer` |
| A paired view that returns | `pool/peer.rs` `open` (`view_ended`) | `back` |
| A tab with no session | `pool/windows.rs` | `plain` |

`settle` ends an open's asking in the first four, for a reply that names the tab holding the session. Not modeled: `switch_session` and the tabs of a launch (SCOPE.md).

## The switches: the code before each rule

Each constant is TRUE for the code. FALSE gives back what #979 (`1d38179e7`) did, and each has a run in `matrix.json` that must fail:

| Constant | Finding | Before |
|---|---|---|
| `Final` | F1 | `commit` asked for the mark again after the hook |
| `AskMissing` | F2, F7 | `folder-missing` of a native conversation, or of an agent's reopen, left no mark |
| `AskFirst` | F3, F7 | a local open, an agent's too, marked the session at the pool only, after its reads |
| `AskProbe` | F4 | a device's folder question marked only a missing folder |
| `KnowRemoved` | F5 | an open that saw the folder before the removal took it after |
| `OwnMarks` | F6 | one mark for all: a view that returned by itself took away a refused open's |

## Assumptions (each a place a bug could hide)

- A1: the pool's tasks run on one thread, and `ask` for `blocked`, `spawn` and `acquired` answers on the desktop without yielding (`desktop_ask`). An await added between the last check and the registration in `acquire_as` needs its own step in the model.
- A2: `tabs_in` snapshots `tab_folders` in the same stretch as `Claim::take`, before resolving real paths. A reserved entry has its folder (`sync_local_status`) before anything yields.
- A3: a session has one mark however it is named: `asked_keys` covers a native id and each journal ref it can have.
- A4: only a removal under a claim deletes the folder. One deleted outside Momo is read as missing.
- A5: the table above is complete.
