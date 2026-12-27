# Scope: opening a retired worker again

Model: `tla/WorkerReopen.tla` (TLC). Properties: `Properties.md`. Code map: `CORRESPONDENCE.md`.

## The promise and the harm

A finished worker's saved session and worktree go by themselves. Whoever opens that worker meanwhile, here or from a paired computer, goes first: the open gets the worktree as it was, or is refused while the removal has already committed, and a refused open never costs the session. No tab ever works in a folder a removal deletes, or has deleted.

If it breaks, a worker the person just clicked is deleted a second later (v0.18.35, `win-e2e (3)`, 22 Dec 2026), or its tab runs in a folder that an archive hook took apart or git deleted.

Why tests miss it: the harm needs an open between two awaits of the retirement (the archive hook, git, the deletion's own reads), in one of four places an open can be (its header read, a paired computer's two requests, the pool's fence, the reserved tab).

## In scope

- The claim on the folder and its compare-and-swap: `Claim::take`, `commit`, `Drop`, `Fence::want`, `way` (`pool/removing.rs`), `yields` true (a retired worker's) and false (a person's removal).
- The retirement of a stored worker: candidate, the two re-checks, the removal with and without an archive hook, the deletion with `onlyIfClosed` (`work/retire.rs`, `pool/desktop_gui/repository.rs`, `sessions/ipc/lifecycle.rs`).
- The marks: `Opening`, `ask`, `opened`, `asked` (`sessions/deleted.rs`).
- Opens: of a stock file and of a Codex or Claude conversation here (a click, a new window, a bot's link, and an agent that messages or reopens a closed worker, `desktop_control/callbacks.rs` `spawn`), of a paired computer (folder question, then `tab.open`), a paired view that returns by itself (`view_ended`), and a plain tab in the folder. Several at once, each closed and tried again without limit.
- What a person does by hand meanwhile: deleting the session, removing the worktree.
- The core ending at any step and starting again.

## Abstracted

- One worker, one folder, one pool. The pool runs on one thread, so what the code does between two awaits is one step.
- The session's folder is either a worktree Momo made or one no retirement touches (`own`). Which of the two is read from disk once.
- "Landed and clean", git's own last look and the hook's exit are nondeterministic answers.
- An open that comes back after `YIELD_WAIT` may time out at any moment.
- A paired computer's question about a Codex or Claude conversation answers without looking and marks nothing. Its `tab.open` is then the same as a local one's.

## Bounds

Two opens of all five kinds (safety, deadlock), three opens (safety), two opens of three kinds (liveness), and one session open beside one plain tab (liveness). Nothing else is bounded: opens, retirements, removals and restarts repeat without limit.

## Out of scope (not checked), and what stays true of the code

- **A hook or git that fails after the hook began, or the core ending there, still leaves a torn worktree**, and the session opens in it (`NoTornReopen` allows exactly this, `trouble`). Nothing puts back what a hook removed.
- **An open that arrives after the deletion's last word** (`spared`, just before the file goes) is refused as being changed, and the session goes. That is the point where the retirement has won.
- **A relaunch forgets the marks** (a documented rule): a session refused before it may retire after it.
- **Switching sessions inside a tab that is already open** (stock's `switch_session`, `desktop_gui/session.rs`). It claims its target in one step with the pool's owner, deletion and deleted checks and holds the open's mark while the switch is under way; one that opened nothing takes it away again, unless its target was being deleted (`pool/routes/session_change.rs`, #987). The model has no step for it. `pool/routes/session_change_tests.rs` covers its orders.
- Tabs that come back by themselves at a launch (the saved layout, `desktop_resume.rs`, `peer::revive`): they mark at `try_acquire`, and nobody's open is lost.
- Disk care and the hourly worktree sweep (`repository/retired.rs`) yield to an open until the removal commits. A clean, idle Momo worktree fully merged into its integration or default branch may go even with no saved session or with past owner input. The saved conversation stays. Under the claim, an open, active, recent or unreadable session, a pending reopen or an open item keeps the folder. Worktrees with archive hooks stay. A failed open's `discard` in `repository.rs` still skips any folder a saved session names. Both paths protect folders a session moved to since the core started (`disk::arrived`). Such an arrival carries no mark and opens no tab. It is refused while any claim holds the folder (`disk::arriving`). Rust tests cover both orders (`repository/retired.rs`, `sessions/ipc/mutation_tests.rs`).
- **Freeing build output** (`reclaim` and `sweep_artifacts` in `repository.rs`). `idle_artifacts` takes a yielding claim on the checkout. An open that wins before confirmation (`Claim::wanted`) makes the pass put back any output it moved. Confirmation commits the claim for the affected subfolders so a later open rechecks its path. The checkout, its commits and its branch stay. Rust tests cover both orders (`a_finished_workers_checkout_gives_back_its_builds_beside_its_own_tab_only`, `a_worker_taken_up_again_during_the_reclaim_keeps_its_builds`).
- **Restores of a saved worktree** (`disk::restoring`): `way` waits for one like for a yielding claim, `Claim::take` refuses while one runs, and none begins while a claim holds the folder (`disk::Removing`). **An empty folder a removal left behind** (`left_empty`) is refused like a deleted one. Neither is modelled; both are pinned by Rust tests.
- Removals and opens on another computer: each computer runs this protocol for its own sessions.
- The renderer, the turn-resume and the item's own reopening (`finished()`).

## Liveness assumptions

- What has begun goes on: the pool polls its futures, and the hook and git end within their own time limits.
- **A plain tab only** (it carries no mark): a retirement that was kept does not claim the folder again each time that tab asks. In the code it comes back after 10 minutes (`STORED_RECHECK_MS`). Opens of the session are answered without this assumption (`MC_live.cfg` runs `Marked`).

## Runs (23 Dec 2026, `evidence/`)

| Run | Distinct states | Generated | Depth | Time |
|---|---|---|---|---|
| `MC.cfg` safety | 409,867 | 2,000,069 | 43 | 5.9 s |
| `MC_three.cfg` safety, three opens | 5,373,326 | 31,750,052 | 50 | 96.4 s |
| `MC_deadlock.cfg` | 409,867 | 2,000,069 | 43 | 7.3 s |
| `MC_live.cfg` | 250,522 | 1,221,537 | 43 | 61.5 s |
| `MC_live_plain.cfg` | 154,781 | 756,436 | 42 | 116.8 s |

Three matrix runs at a time on a 10-core Mac. The eight runs with a rule switched off and the five sanity runs fail as they must, and all 15 mutations are detected.
