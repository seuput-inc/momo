---
name: worker-reopen-verify
description: "Checks that opening a finished worker again beats its automatic retirement: an open gets the worktree or is refused by a removal that committed, a refused or running open never costs the session, no tab works in a folder a removal deletes, and every open is answered. Use when changing pool/removing.rs, last_word, claim or remove_worker in pool/desktop_gui/repository.rs, retire_stored in agentctl work/retire.rs, Opening, ask or asked in sessions/deleted.rs, spared in sessions/ipc/lifecycle.rs, acquire_slot in pool/windows.rs, spawn in pool/desktop_control/callbacks.rs or any other way a stored session gets a tab; or when asked whether a reopened worker can lose its session or worktree."
---

# Worker reopen verification

## The promise and the harm

Whoever opens a finished worker goes before its automatic retirement. If it breaks, a worker the person just clicked is deleted (v0.18.35, `win-e2e (3)`), or its tab runs in a folder that is gone or was taken apart by the archive hook.

## Coverage

| Check | Tool | Covers | Model |
|---|---|---|---|
| `worker-reopen` | TLC 1.8.0 | the claim (`removing.rs`), the retirement (`work/retire.rs`, `repository.rs`, `lifecycle.rs`), the marks (`deleted.rs`), local and paired opens | `formal/worker-reopen/tla/WorkerReopen.tla`, `@code` tag on each action |
| regression tests | cargo | F1 to F7 on the real code | names in `formal/findings.worker-reopen.json` |

Sync commit: the `syncCommit` of `worker-reopen` in `formal/manifest.json`.

## Bounds and assumptions

One worker, one folder, one pool thread; two opens of five kinds (three for safety). Retries, retirements and restarts are not bounded. Not covered: a hook or git that fails midway, marks across a relaunch, orphan sweeps, `switch_session` inside an open tab (`formal/worker-reopen/SCOPE.md`). Assumptions A1 to A5: `CORRESPONDENCE.md`.

## Run it

```bash
bun scripts/ci-run.ts formal --ref <branch> -f only=worker-reopen -f tier=deep
```

This runs on GitHub, on a pushed branch. Watch the returned run once with `bun scripts/watch-run.ts <run-id>`. Locally only parse the spec (AGENTS.md › Build and the agent loop).

- `PASS`, exit 0: no counterexample within the bounds. Not a proof the code is correct.
- `FAIL`, exit 1: a property was violated, a mutation was MISSED, or an `@code` tag no longer resolves.
- `DRIFT`: covered code changed since the sync commit. Look at the model again.
- `NOT CHECKED`, exit 3: TLC could not be prepared. Never report it as a pass.

## Does my change touch this?

A new way to open a stored session needs a row in `CORRESPONDENCE.md` "Every way into a session's tab" and an `Opening` from its first step. It also does when it changes who marks a session and when, what clears a mark, when a claim commits or is dropped, what an open does between its last check and its registered tab (**a new await there breaks assumption A1**), or what the retirement looks at before it deletes.

## A failure: real bug or modeling error?

Replay the trace against the code by its `@code` tags. A step the code cannot take is a modeling error: fix the model and say what was wrong. Otherwise write it as a failing Rust test on the unchanged code first, then fix. Never weaken a property, add a state constraint or fairness to make a run pass.

## Updating the verification

1. Change the model from the code first: one step per stretch between two awaits, each with an `@code` tag.
2. Every new guard gets a mutation in `mutations.json` that breaks a property.
3. Stamp only after the checks passed on the committed code: `bun scripts/ci-run.ts formal --ref <branch> -f only=worker-reopen -f tier=deep -f stamp=true`.
