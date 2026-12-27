# Correspondence: SessionHandoff.tla ↔ code

Sync commit: the `syncCommit` of `session-handoff` in `formal/manifest.json`. The `@code` tags in `tla/SessionHandoff.tla` are the machine-checked half of this map.

Files: `lifecycle.rs`, `ipc.rs` and `deleted.rs` are under `native/momo/crates/agentctl/src/sessions/` (`lifecycle.rs` in its `ipc/`), `handoff.rs` is `native/momo/crates/remote/src/remote/handoff.rs`.

| Model | Code | Atomic because |
|---|---|---|
| `ABegin` | `lifecycle.rs` `hand_off`: `deleted::begin_handoff` (`save_checked` before anything crosses), then the first `sessions.handoff.put` of `transfer` | `begin_handoff` is synchronous; a crash after it and before the put equals a lost put |
| `AGotPut(r)` | `transfer`, `send_part`: the part answered, the commit next; a refused part goes to `reconcile` | one awaited answer, then the next request |
| `AGotCommit(r)` | `transfer`: a path settles the tombstone (`deleted::settle_reply`); an error goes to `reconcile` | `settle_reply` runs in the poll the answer arrives in |
| `AGotAbort(r)` | `reconcile`: `settle_reply` with `Abort`: `moved` names B's path, `aborted` removes the entry | same |
| `AFinish` | `finish`: stock deletes A's copy, then the notice | the claim is held throughout |
| `AFail` | the awaited request of a dropped link returns `remote_offline`; `hand_off` calls `reconcile`, whose own failure leaves the transfer pending with no retry | a step of its own: the link can be back before A reads the failure |
| `AReconcile` | `ask`: `Mutation::wait`, the pending check, `reconcile`. Due (`aAsk`) from `resume_handoffs` on each link-up (`hub/desktop/sessions.rs` `link_event`) and from `Ask::again` after a minute | the claim is taken before the check. A link-up while a question is out is kept in its `Notify`, and `again` ends a question under the lock a new one starts under |
| `ATimeout` | `HANDOFF_TIMEOUT` (`lifecycle.rs`) firing while the link stays up; only with `TimeoutKeepsLink` | environment |
| `AMove` | `ipc_sessions_move` calls `claim_move` before checking the owner. `move_file` checks the destination with `disk::arriving` and calls `sessions.move`. | The claim covers the tombstone check and the move to the new path (`MoveClaims`). |
| `AHold`, `ARelease` | `lifecycle.rs` `rename`, or any other `Mutation` of the session | environment for the hand-over |
| `BPut` | `lifecycle.rs` `receive` → `handoff.rs` `put` | the record's `LOCK` |
| `BCommit` | `receive`: `Mutation::begin` on the target, `handoff.rs` `answered` (a transfer that landed or may not land ends here), the folder (`disk::arriving`: a refusal changes nothing and is no step), a copy `handed_away` left removed; then `handoff.rs` `commit` up to the `committing` save, with `resolve` for a `committing` record | the claim (`ClaimTarget`) and `LOCK`, both held through the steps below |
| `BMove`, `BRename`, `BClear`, `BDone` | `commit`: the temp journal and the artifacts, the rename, `clear_deleted`, `done` | split at each crash point; `bPc # "idle"` keeps every other B step out |
| `BLandFail` | `commit`: a landing step failed, `resolve(keep=true)` unwinds to `staged` | `LOCK` |
| `BAbort` | `receive` → `handoff.rs` `abort` | `LOCK` |
| `BMoveAway` | On B, `move_file` calls `settle_landed` → `handoff.rs` `recover` under the claim before moving the file. | `recover` runs under `LOCK` and a failed save refuses the move. A deletion (`remove`) and a hand-over to a third computer (`hand_off`) take the same two steps. |
| `BOldUnlink`, `BOldRest` | `finish` → `remove_stock` of B's own earlier hand-over: stock's `deleteSessionWithArtifacts` unlinks the journal, then removes the folder beside it | two file operations of another process |
| `LinkDrop`, `LinkUp` | the link: `client.rs` `dropped` fails what is pending; `link_event` hears it is back | environment |
| `ACrash`, `BCrash` | restart: `deleted.rs` `Store::load`, `handoff.rs` `Record::load`, and `ipc.rs` `start_desktop` → `recover` once at the start, before the tabs are restored (its saves may fail) | environment |
| `aState`, `aSaved` | `deleted.rs` tombstone with `handoff {id, device, to}`: pending = `to` none, moved = `to` set, reclaimed = entry removed | |
| `aElse`, `bElse` | the journal at a path in another project, which no tombstone names | |
| `aPc # "idle"`, `aHeld` | `MUTATIONS` holds the session on A | |
| `bRec`, `bJournal`, `bArt`, `bTarget`, `bTomb` | `session-handoffs-in.json`, `handoff-in/<id>/session.jsonl`, the artifacts folder beside the target, the target journal, B's `deleted-sessions.json` entry for the target | |
| `bOld` | B's copy of the session from before it handed it away, and how far its deletion is | |

## Assumptions

- A request on a dropped link fails, and nothing of its answer is read later (`client.rs` matches answers by request id and drops the link's pending ones).
- A matches an answer by kind. The code matches by request id and drops a stale answer. Accepting a stale one is a superset, and every stale `moved` or `aborted` answer B can send states B's durable record.
- A question asked while the link is down fails at once and ends. The model leaves it due until the link is up, which is when the code asks anew.
- A's tombstone saves succeed. `settle_handoff` uses `save` (logged, kept in memory on a full disk). A lost settle save leaves the entry pending on disk, and the next question settles it again.
- B's record writes in put, commit (`committing`) and abort are atomic renames (`write_atomic_if`) and either happen or fail the step. The `done` save may fail (`let _ =`), and so may the staging removal after an abort; both are free choices.
- **A move inside a live tab (omp's `/move`) does not pass `ipc_sessions_move`.** It is safe because a tab opens only after the start settled what landed, and after a commit in this run recorded `done`. It is not safe when that save or the tombstone's failed (a full disk), the answer was lost, and the person moves the session in its tab before A asks. Not modeled, not fixed.
- **B's removal of its own tombstone reaches the disk before `done` does.** `Record::land` saves the tombstone file first and leaves the record at `committing` when that fails. A restart then brings the tombstone back beside a `committing` record, which is `BClear` not yet taken; `recover` takes it at the start, and until both saves succeed no other transfer lands and no session moves, goes or is handed on. The model has the tombstone's memory and disk as one variable, so it does not show an answer given between the two.
- Requests B already received survive a link drop or an A restart (`SUBSET toB`). A B restart loses them all.
- One transfer id and one part. More parts repeat `BPut`. A part arriving out of order is refused by offset, which is not modeled.
- Other transfers cannot change a terminal decision for this id. B retains both `done` and `aborted` on disk; neither ages out.

## Granularity

One step is one locked section on B, or the code between two awaited answers on A. Commit is the exception on B: it is split into the crash points `committing` saved, artifacts moved, rename, clear and `done`. Merged steps: `ABegin` merges `begin_handoff` with the first put; `AGotCommit` and `AGotAbort` merge the answer with `settle_reply`, because there is no await between them; `AMove` and `BMoveAway` merge the check with the file operation, because the claim is held over both.
