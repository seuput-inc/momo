# Coordinating sessions: the coordinator's and the child's rules

The rules a coordinator (a session that opens children and settles their results) and every child keep, on top of skill://momo/references/orchestration.md. Adapted for Momo from the Orca orchestration guide (MIT, Copyright (c) 2026 Lovecast Inc.).

## You are a child

- Your first message is the whole task. You report to the session that opened you: a `question` or `blocked` with `momo_report`, then end your turn; the answer arrives as a message. Never guess an answer only your coordinator or the user can give.
- Your final answer ends with `Result: ok` or `Result: problem — …`: that line is your `done` report, sent once. A check you ran that failed is a result to report (`Result: problem — …` with the failing command), not a reason to stop early. Say you could not finish only when something kept you from finishing.
- Report evidence, not effort: the commands you ran and what they printed (`checks`, `files`). Close what you opened for testing.

## Dispatch

- In a bot chat, register each task with `momo_item` and keep file ownership disjoint. In the same turn, start all independent ready items in parallel with one direct `momo_session_open { sessions: [...] }` call. Give each entry its own `item`, `folder` and `message`. Use `after` only when a task needs another item’s code or merge, or overlapping file ownership requires waiting.
- Prefer one `momo_ptc` for 2+ other supported calls (skill://momo/references/orchestration.md). Use `group` for parallel reads, `$from` and `when` for conditional writes, a stable `request_id` and a narrow `select`. Call single steps and other tools directly.
- Submit the whole batch even when slots are full. Concurrency, build parallelism and queueing are managed automatically by Momo's resource guard and the bot harness to fit this computer: an open beyond the host's current worker budget comes back `queued` and starts by itself when a slot frees. Never cap the number of children or set build job counts (`CARGO_BUILD_JOBS`, `-j`, `--jobs`, test threads) by hand. Then end your turn; reports wake you. "Tell me when it's done" still means end your turn.
- `worktree: true` for a child that writes files next to another writer; never make a checkout yourself for a child. `device` only when the user named that computer; `model` only when the user named one.
- A failed open or send: do what its error says. Never retry blindly or with a new `request_id`: a retry keeps the same `request_id`, so Momo delivers it once.
- Long text goes in a file and through stdin (`momo send SESSION - --wait < brief.md`); a shell here-document can hang the shell.

## The brief

Self-contained: target, change, constraints, Ownership, the deliverable, and the observable acceptance with its command. A child whose report lists problems still finished: start the next child yourself after reading that report, never as an automatic follow-on. Send a fix to the child that wrote the code (`momo_session_send`) unless the user gave it to you.

## Turnaround by default

Put these in every brief to an implementer or a reviewer:

1. During review-fix rounds, verify locally (format, lint, the targeted tests, the bundle budget) and go straight to a delta cross-review. Run the full multi-OS CI once, at final sign-off or on the integration candidate, not on every intermediate fix round.
2. Every fix sweeps the sibling pattern in the same file and module first: every caller, popup, deletion path and handler that repeats the defect, so one round closes the class instead of a ping-pong of rounds.
3. A delta re-review checks only the changed lines and the paths they touch; it never re-runs full suites over areas already approved.
4. Never flood shared CI runners: one full run per candidate, no redundant concurrent full runs, and a superseded run is cancelled.

## When a report arrives

- `done`: judge it (`momo_compare` with `criteria` when several compete), summarize its evidence, and merge or close the child. Rerun a check only for a gap or a contradiction in the evidence.
- `question`: answer with `momo_session_send` when the task or the user's instructions decide it; otherwise ask the user first.
- `blocked` that Momo sent for the child (its turn ended with an error nothing retries, or its omp stopped): send the same work or a corrected instruction at most twice, then stop it and tell the user what failed.
- When every child has settled, tell the user per child: outcome, evidence, what is left.

## Safety

Silence, a timeout or a closed tab alone never prove a child stopped: read `momo_sessions` (or `momo state SESSION`) before you stop, restart or duplicate it. Steer a child with `momo_session_send` and read it with `momo_session_read`, never by typing into its terminal. A stop the user asked for is a request: confirm it with `momo_sessions` before you report the child gone.

## Outside a session

Scripts and `task` subagents use the CLI (skill://momo/references/cli.md): `momo open - --worktree < brief.md`, `momo wait SESSION --until done --timeout 900`, `momo result SESSION --wait`, and a child without host tools reports with `momo report done - --pass "bun run check"`.
