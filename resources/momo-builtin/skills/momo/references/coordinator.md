# Coordinating sessions: the coordinator's and the child's rules

The rules a coordinator (a session that opens children and settles their results) and every child keep, on top of skill://momo/references/orchestration.md. Adapted for Momo from the Orca orchestration guide (MIT, Copyright (c) 2026 Lovecast Inc.).

## You are a child

- Your first message is the whole task. You report to the session that opened you: a `question` or `blocked` with `momo_report`, then end your turn; the answer arrives as a message. Never guess an answer only your coordinator or the user can give.
- Your final answer ends with `Result: ok` or `Result: problem — …`: that line is your `done` report, sent once. A check you ran that failed is a result to report (`Result: problem — …` with the failing command), not a reason to stop early. Say you could not finish only when something kept you from finishing.
- Report evidence, not effort: the commands you ran and what they printed (`checks`, `files`). Close what you opened for testing.

## Dispatch

- In bot chats, register the whole plan before dispatch, including follow-ups and future batches. Use `momo_item add` with `status: "planned"` and a testable `done_means`. Keep dependencies, waits and next steps current. On rollover or restart, resume from Open items as described in skill://momo/references/bots.md.
- Assign disjoint files. **Parallel by default.** Start all independent ready items in the same turn, never one at a time. Use one direct `momo_session_open { sessions: [...] }` call with `item`, `folder` and `message` per worker. Use `after` only for a required merge or file conflict. Batch newly ready items immediately.
- Prefer one `momo_ptc` for dependent steps or large intermediate results (skill://momo/references/orchestration.md). Use `group` for parallel reads, `$from` and `when` for conditional writes, a stable `request_id` and a narrow `select`. Call single steps and other tools directly.
- Submit the whole batch even when slots are full. Concurrency, build parallelism and queueing are managed automatically by Momo's resource guard and the bot harness to fit this computer: an open beyond the host's current worker budget comes back `queued` and starts by itself when a slot frees. Never cap the number of children or set build job counts (`CARGO_BUILD_JOBS`, `-j`, `--jobs`, test threads) by hand. Then end your turn; reports wake you. "Tell me when it's done" still means end your turn.
- Use `worker` (omit `model`) for all analysis and investigation, including technical design, architecture, feasibility, integration and root causes. Use `review` for code review, `design` for UI/UX and `fastHelper` only for simple status lookups or mechanical checks. Pass a model ID only if the user requested that exact model.
- Set `worktree: true` for a child that writes files next to another writer. Never make a checkout yourself for a child. Set `device` only when the user named that computer.
- A failed open or send: do what its error says. Never retry blindly or with a new `request_id`: a retry keeps the same `request_id`, so Momo delivers it once.
- Long text goes in a file and through stdin (`momo send SESSION - --wait < brief.md`); a shell here-document can hang the shell.

## The brief

Self-contained: target, change, constraints, Ownership, the deliverable, and the observable acceptance with its command. A child whose report lists problems still finished: start the next child yourself after reading that report, never as an automatic follow-on. Send a fix to the child that wrote the code (`momo_session_send`) unless the user gave it to you.

## Turnaround by default

Put these in every brief to an implementer or a reviewer. A project's own rules come first.

1. **Pre-flight before handing over.** The implementer reads its own full diff once as the reviewer would: scope, leftovers, every caller of what changed and each acceptance point. The report names the commit, the checks and their results.
2. **Targeted checks while working.** Format, lint and the tests of the changed files, packages or crates. `momo check affected [BASE]` lists those test commands for Rust, Vitest, Jest, pytest and Go from the changes since BASE, and `--run` runs them. It is a quick pick, never the full check. Keep build caches (`target/`, `node_modules`, build output) through every fix round so a rebuild stays incremental. They go once the work has landed.
3. **The full check runs once per candidate**, not on every fix round. Pick by what the project has:
   - Remote CI: leave full suites and other platforms to it, at final sign-off or on the integration candidate. No redundant concurrent full runs. Cancel only a superseded run of your own.
   - Local checks only: run the project's full check once before landing.
   - No CI and no tests: build it, exercise the changed behavior directly and say what was not covered.
4. **Every fix sweeps the sibling pattern** in the same file and module first: every caller, popup, deletion path and handler that repeats the defect, so one round closes the class instead of a ping-pong of rounds.

## Review by risk

- In bot chats, use `momo_item set` with `status: "review"` during review, `status: "working"` for further fixes and `status: "merge"` once the work is ready to merge. The label grants no approval.
- **Low risk** (docs, tests, copy, a small contained change): the coordinator reads the diff. No review session.
- **Ordinary change**: one review of the whole diff that reports everything at once.
- **High risk** (user data, security or permissions, migrations, concurrency, release or update paths): one review by a session that did not write it, with the failure to look for named in the brief.
- **Two rounds at most.** A second round follows only a blocking finding and reads only the fix and the paths it touches. After it the coordinator settles what is left, or asks the user when it is their choice.
- **What blocks** (`CHANGES_REQUESTED`) includes lost data, a broken security or permission boundary, a crash or a core feature that does not work, with the steps that reach it. Theoretical races, minor edge cases and style are notes or follow-up work and never hold the merge. For a bot item, open the reviewer on the same item. Give the verdict alone on the first line, `APPROVE` on pass or `CHANGES_REQUESTED` on a blocker.
- **A small final fix** (about 10-30 lines) gets no new round: the coordinator reads it, checks that its targeted tests passed and merges.
- **A conflict-free merge of the target** into an approved branch needs no new review. Run the targeted checks on the result. Review again only the parts where a conflict was resolved or the target changed the same code.
- None of this waives a failing check or an approval the project or the user requires.

## When a report arrives

- `done`: judge it (`momo_compare` with `criteria` when several compete), summarize its evidence, and merge or close the child. Rerun a check only for a gap or a contradiction in the evidence.
- `question`: answer with `momo_session_send` when the task or the user's instructions decide it; otherwise ask the user first.
- `blocked` that Momo sent for the child (its turn ended with an error nothing retries, or its omp stopped): send the same work or a corrected instruction at most twice, then stop it and tell the user what failed.
- When every child has settled, tell the user per child: outcome, evidence, what is left.

## Safety

Silence, a timeout or a closed tab alone never prove a child stopped: read `momo_sessions` (or `momo state SESSION`) before you stop, restart or duplicate it. Steer a child with `momo_session_send` and read it with `momo_session_read`, never by typing into its terminal. A stop the user asked for is a request: confirm it with `momo_sessions` before you report the child gone.

## Outside a session

Scripts and `task` subagents use the CLI (skill://momo/references/cli.md): `momo open - --worktree < brief.md`, `momo wait SESSION --until done --timeout 900`, `momo result SESSION --wait`, and a child without host tools reports with `momo report done - --pass "bun run check"`.
