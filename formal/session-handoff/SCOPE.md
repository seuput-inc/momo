# Scope: handing a stored session to a paired computer

## The promise and the harm

At no time can both computers run the session, and once the link stays up and both computers stay up, exactly one of them can. A session that two computers both run forks its journal: two writers append different turns and one computer's work is lost. One that neither can run is stuck: the person sees it nowhere. Tests pin single orders (a lost commit answer, a restart mid-transfer, a commit held past the abort); the bugs live in the orders between a link drop, a delayed or duplicated request and a crash in the middle of B's commit.

## Modeled (in scope)

- A records the transfer pending, then sends the parts (`hand_off`, `deleted.rs` `begin_handoff`).
- A's answers: part, commit, abort (`transfer`, `reconcile`, `settle_reply`), A removing its copy (`finish`), and A reading late that a dropped link failed its request.
- A asks again on each link-up (`resume_handoffs`), and a minute after an abort that failed with the link up. A question waits for whoever holds the session (`ask`).
- The claim (`Mutation`): one change of a stored session at a time, by the hand-over, a question, a rename, a move to another project, a deletion or B's commit.
- A move to another project on either computer, before, during and after the transfer.
- B's put, commit and abort under one lock, with the commit split at its crash points; `resolve` and `recover` settle a transfer whose journal is in place.
- A session handed back while B still removes the copy it once left.
- Link drops (requests B already received may still run), duplicated requests, a failed landing step, A and B restarting with their durable records.

## Abstracted

- One transfer id, one part: more parts repeat the same put step. A's earlier `sessions.handoff.folder` request is not modeled (nothing durable happens before `begin_handoff`).
- Messages are sets with a fault budget; A matches an answer by its kind, not its request id (a superset of what A accepts).
- Tombstone saves on A (`settle_handoff`, `write_kept`) succeed; B's `done` save and the staging removals may fail (both are `let _ =` in the code).
- B's abort is one step: a crash before its answer equals a lost answer; a crash before its save equals no abort.
- A rename stands for every other holder of the claim, and spends one fault, so holders do not follow each other forever.

## Out of scope

- A second hand-over of the same session (a new id) on the sending side. The receiving side of a hand-back is `MC_back.cfg`.
- **The names of a session (F10).** A native conversation id and its `momo-journal:` ref are one claim in the code; the model has one name. Rust tests hold it: `a_conversation_is_claimed_under_its_id_and_its_journal_ref_alike`, `deleting_by_journal_ref_waits_for_whoever_holds_the_conversations_ids`. Native conversations cannot be handed over.
- The tombstones other computers keep for a host's sessions. The one that hands a session back forgets its own; a third paired computer keeps the tombstone of the first hand-over and cannot open the returned session (known, not fixed).
- omp's `/move` inside a live tab (CORRESPONDENCE.md, Assumptions).
- **The folder a session comes to** (`disk::arriving`, F25 of #989). B's commit and a move ask for it under the claim, before anything changes; a folder a removal has or took refuses them. For the model a refused commit is a landing that failed (`BLandFail`: still staged, an error answered, and A asks who owns it), and a refused move one that did not happen. Removals of folders are not modeled. Rust tests hold both orders: `a_session_lands_in_no_folder_a_removal_has_or_took_and_the_sender_keeps_it`, `a_session_moves_to_no_folder_a_removal_has`, `a_session_that_landed_or_moved_is_known_to_the_next_removal`.
- Damaged records, `transfer.from` mismatches, part offsets, blob hashes, `session_exists` from another session, the project folder lookup.
- Stock's `deleteSession` and the device tabs closing.

## Properties

| Name | Kind | Source |
|---|---|---|
| `AtMostOneRunnable` | invariant | reviewer's request; `.momo/rules/remote-devices.md` › "Handing a session to a paired computer" ("at most one computer can run the session during an outage") |
| `NoCommitAfterAbort` | invariant | `remote/handoff.rs` module doc and `abort` comment ("no part or commit of this id may land after that") |
| `ExactlyOneRunnable` | liveness | same rules section ("exactly one after it") |
| `LandedWhole` | invariant | same rules section ("What moves") |

## Bounds

| Run | Bounds | States, depth, time |
|---|---|---|
| `MC.cfg` | one id, at most 2 faults, safety | no violation, 1,694 distinct states |
| `MC_large.cfg` | at most 4 faults, timeouts with the link up included, safety | no violation, 10,191 distinct states |
| `MC_live.cfg` | at most 2 faults, then weak fairness on every handler, link-up and reconcile | no violation, 1,694 distinct states |
| `MC_back.cfg` | as `MC_live.cfg`, the session handed back (B holds a tombstone at the target) | no violation, 3,916 distinct states |
| `MC_timeout.cfg` | as `MC_live.cfg`, A's requests may time out while the link stays up | no violation, 1,694 distinct states |

`MC_back.cfg` also starts with the deletion of the copy B once left still running. Two faults reach every bug mode in `matrix.json`.

## Findings (fixed; the model holds the fix, a bug-mode run holds the code before it)

F1 and F2 came from reading the model against the code. F11, F12 and F27 came from the audit #983 and were each reproduced as a failing Rust test on the unchanged code (`sessions/ipc/mutation_tests.rs`).

- **F1** (`MC_back.cfg` passes, `MC_bug_back_noclear.cfg` must fail): a session handed back to B, at a path B holds a tombstone for. B crashes between the rename and the commit's `clear_deleted`; the next commit or abort `resolve`d the transfer done without clearing it, so A settled `moved` and deleted its copy while B's tombstone blocked the file. Fix: `resolve` clears the tombstone when the target is in place; Rust test `a_crash_after_the_rename_reads_as_moved`.
- **F2** (`MC_timeout.cfg` passes, `MC_bug_timeout_noretry.cfg` must fail): A's abort times out while the link stays up. B saved `aborted`, A kept the transfer pending, and nothing asked again until the link dropped or A restarted. Fix: an abort that fails with anything but `remote_offline` or `remote_unknown_device` is asked again after a minute.
- **F11** (`MC.cfg` passes, `MC_bug_move_unclaimed.cfg` and `MC_bug_move_unsettled.cfg` must fail): on A, "Move to project" took no claim and read no tombstone, so a pending session moved to a path nothing blocked while B landed it. On B, a landed file could move on or go while its record still said `committing`; B then answered `aborted`, and A ran the session too. Fix: the move takes the claim and reads the tombstone under it; B records a landing before its file moves, goes or is handed on, and at the start.
- **F12** (`MC_back.cfg` passes, `MC_bug_old_delete.cfg` must fail): B's commit did not claim its target, so it could land between the two halves of the deletion of the copy B once left, which then took the landed session's companions. Fix: the commit claims the target.
- **F27** (`MC_live.cfg` passes, `MC_bug_ask_dropped.cfg` must fail): the link came back while the session was claimed (the failing hand-over itself, or a rename), and `resume_handoffs` skipped it for good. Fix: the question waits for the claim, and a link-up during a question makes it ask once more.

## Tools and files

- TLA+ with TLC: interleavings, message loss and duplication, crashes, claims, and a liveness property.
- Files: `tla/SessionHandoff.tla`, `tla/MC*.cfg`, `tla/matrix.json`, `tla/mutations.json`, `CORRESPONDENCE.md`, `Properties.md`.
- Manifest id: `session-handoff` in `formal/manifest.json`.
