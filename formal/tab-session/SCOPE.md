# Scope: tab-session

## The promise and the harm

Every spawn of a tab's omp opens the session the tab shows: a written session is reopened, a session stock has not written yet or a new tab starts a new session (stock's `autoResume` pinned off), and only a move to another folder leaves the choice to omp.

When it breaks, a crash, machine setup, the desktop slot or an omp update puts the tab on a new empty session (the conversation is left in the sidebar) or, with the person's `autoResume` on, on another conversation of the folder. Tests reach one order of events at a time; the harm sits in orders like "crash after `ready` but before the `get_state` answer".

## Modeled (in scope)

- The session a spawn opens, `session_open` (`native/momo/crates/agentctl/src/sidecar/launch.rs`), as the tab's lane builds it (`sidecar/lane.rs` `launch`; moved from `src/main/omp-launch.ts` and `src/main/sidecar.ts` with units 9b/9c).
- `ready` (`handle_ready`), the ready status's `get_state` answer (`observe`; sent by `src/main/sidecar-factory.ts`), the child's exit and the crash restart (`attempt_restart`), `restart(cwd?, resumeSessionPath?)` in its three uses: no argument, a stored session, another folder.
- The start gate's restart into a worktree (`#isNew = true; restart(cwd)`), `switch_session` and `new_session` inside the running omp (`#observeResponse`).
- Stock writing a session's file at its first answer (environment), stock's `autoResume` when the spawn names no session (environment: any written session of the folder, or a new one).

## Abstracted

- One tab, one folder; another folder after a move is not modeled (any session there is allowed).
- The pool's view of the tab's session (`entry.sessionFile`) is the ghost `shown`, updated by the same `get_state` answer as `#sessionPath`.
- An omp update's restart (`restartOnNewOmp`) passes the pool's file explicitly; it equals `#sessionPath` once observed, so it is the `Restart` action.
- Boot failures that respawn before `ready` (`#recoverBootModelRestore`, `#recoverNoModelBoot`) keep the state, like a crash before `ready`.

## Out of scope

- The session ownership wait (`sessionFree`, `#whenSessionLetGo`), `fork` / `branch` / `handoff` inside a running omp (assumption A5), remote tabs (`RemoteSidecar`), the extensions and settings a spawn carries (`session-launch-parity.test.ts` compares those across start paths).

## Properties

| Name | Kind | Source |
|---|---|---|
| `NoMissingSession` | invariant | `lane.rs` comment at `launch` ("`--session` on it only fails"), sidecar.test.ts "starts a fresh session in its folder when the session's file was never written" |
| `KeepsSession` | invariant | `.momo/rules/interrupted-work.md` "One conversation stays one session across a relaunch"; a10eb6877 |
| `MoveLeavesChoice` | invariant (added after freezing) | the comment once at `#handleReady` ("Freshness is a creation contract, not a restart policy"); review of 29 Oct 2026 |
| `NeverAnother` | invariant | `resources/gui-bridge/fresh-launch.yml` ("a new tab must open a new session even when the user enabled autoResume") |

## Bounds

| Run | Bounds | States, depth, time |
|---|---|---|
| fast | 1 stored session + 1 other written, 3 new ids, 4 spawns | 13,255, 20, 2 s |
| larger | 2 stored + 1 other, 5 new ids, 6 spawns | 417,625, 26, 12-27 s |

## Tools and files

- Tool: TLA+ with TLC: an ordering question over a small state machine (choosing-tools.md).
- Files: `tla/TabSession.tla`, `tla/MC*.cfg`, `tla/matrix.json`, `tla/mutations.json`, `Properties.md`, `CORRESPONDENCE.md`, `evidence/`.
- Manifest id: `tab-session`; covers `native/momo/crates/agentctl/src/sidecar/launch.rs` and `sidecar/lane.rs` (`launch`, `handle_ready`, `observe`, `restart`, `attempt_restart`).
