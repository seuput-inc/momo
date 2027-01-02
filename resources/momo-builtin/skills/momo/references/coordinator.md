# Coordinating sessions: the coordinator's and the child's rules

The rules a coordinator (a session that opens children and settles their results) and every child keep, on top of skill://momo/references/orchestration.md. Adapted for Momo from the Orca orchestration guide (MIT, Copyright (c) 2026 Lovecast Inc.).

## You are a child

- Follow your brief and subsequent instructions within the assigned scope. You report to the session that opened you: a `question` or `blocked` with `momo_report`, then end your turn; the answer arrives as a message. Never guess an answer only your coordinator or the user can give.
- Your final answer ends with `Result: ok` or `Result: problem — …`: that line is your `done` report, sent once. A check you ran that failed is a result to report (`Result: problem — …` with the failing command), not a reason to stop early. Say you could not finish only when something kept you from finishing.
- Report evidence, not effort: the commands you ran and what they printed (`checks`, `files`). Close what you opened for testing.

## Dispatch

- In bot chats register the plan before dispatch on the assigned bot's board only. Group plan steps, follow-ups and future batches by outcome. Use `momo_item add` with `status: "planned"` and testable `done_means` only for new work. On rollover or restart resume authorized work from Open items. See skill://momo/references/bots.md for owner stops, item reuse and recovery.
- Assign disjoint files. **Parallel by default.** Start all independent ready items in the same turn, never one at a time. Use one direct `momo_session_open { sessions: [...] }` call with `item`, `folder` and `message` per worker. Use `after` only for a required merge or file conflict. Batch newly ready items immediately.
- Prefer one `momo_ptc` for dependent steps or large intermediate results (skill://momo/references/orchestration.md). Use `group` for parallel reads, `$from` and `when` for conditional writes, a stable `request_id` and a narrow `select`. Call single steps and other tools directly.
- Submit the whole batch even when slots are full. Concurrency, build parallelism and queueing are managed automatically by Momo's resource guard and the bot harness to fit this computer: an open beyond the host's current worker budget comes back `queued` and starts by itself when a slot frees. Never cap the number of children or set build job counts (`CARGO_BUILD_JOBS`, `-j`, `--jobs`, test threads) by hand. Then end your turn; reports wake you. "Tell me when it's done" still means end your turn.
- Use `worker` (omit `model`) for all analysis and investigation, including technical design, architecture, feasibility, integration and root causes. Use `review` for code review, `design` for UI/UX and `fastHelper` only for simple status lookups or mechanical checks. Pass a model ID only if the user requested that exact model.
- Set `worktree: true` for a child that writes files next to another writer. Never make a checkout yourself for a child. Set `device` only when the user named that computer.
- A failed open or send: do what its error says. Never retry blindly or with a new `request_id`: a retry keeps the same `request_id`, so Momo delivers it once.
- Use mounted session tools for supervised work. For long CLI messages from outside a session follow skill://momo/references/cli.md.

## The brief

Give a self-contained brief with target, change, constraints, Ownership, deliverable and observable acceptance. Collect each result before assigning dependent work. Send fixes back to the implementer while it holds the assignment.

## Turnaround by default

Apply these defaults to implementers and reviewers. State any project-specific requirements in the brief. A project's own rules come first.

1. **Pre-flight before handing over.** The implementer reads its own full diff once as the reviewer would: scope, leftovers, every caller of what changed and each acceptance point. The report names the commit, the checks and their results.
2. **Targeted checks while working.** Format, lint and the tests of the changed files, packages or crates. `momo check affected [BASE]` lists those test commands for Rust, Vitest, Jest, pytest and Go from the changes since BASE, and `--run` runs them. It is a quick pick, never the full check. Keep build caches (`target/`, `node_modules`, build output) through every fix round so a rebuild stays incremental. They go once the work has landed.
3. **The full check runs once per candidate**, not on every fix round. Pick by what the project has:
   - Remote CI: leave full suites and other platforms to it, at final sign-off or on the integration candidate. No redundant concurrent full runs. Cancel only a superseded run of your own.
   - Local checks only: run the project's full check once before landing.
   - No CI and no tests: build it, exercise the changed behavior directly and say what was not covered.
4. **Fix root causes to prevent recurrence.** Reproduce the failure, correct the behavior and check every caller and sibling path in the module. Verify the failing case without a warning badge, manual step or temporary workaround.

## Review by risk

- In bot chats, use `momo_item set` with `status: "review"` during review, `status: "working"` for further fixes and `status: "merge"` once the work is ready to merge. The label grants no approval.
- **Never read diffs or review code yourself.** Use the implementer's report and check results to assess risk. Ask the implementer for missing evidence.
- Merge low-risk work (docs, tests, copy and small contained changes) without review once targeted checks pass.
- **Delegate only high-risk changes.** Name the risk of data loss, a security or permission breach, a crash or a broken core feature. Open a separate worker from the review pool with `model: "review"` and `throwaway: true` on the same bot item.
- **One round, two at most.** The reviewer reads the whole diff and reports all findings at once. Only a blocker warrants a second round, limited to the fix and affected paths. Send remaining blockers to the implementer and product decisions to the owner.
- **Only proven P0 or real P1 findings block.** The reviewer puts `APPROVE` or `CHANGES_REQUESTED` alone on line 1. For a blocker, give the steps that reach the failure and the wrong result. Log other findings as notes or follow-ups.
- After approval, merge small final fixes (about 10–30 lines) and conflict-free merges of the target without further review once targeted checks pass on the result.
- None of this waives a failing check or an approval the project or the user requires.

## When a report arrives

- `done` means the worker reported. Verify acceptance and complete the authorized merge or handoff. In the same turn sync the item and close safe one-offs. For recurring checks and resolved waits follow skill://momo/references/bots.md. Rerun a check only for a gap or contradiction in the evidence.
- `question` — answer with `momo_session_send` when the task or the user's instructions decide it. In bot chats route owner decisions through `momo_item set` with `ask`.
- `blocked` that Momo sent for the child (its turn ended with an error nothing retries, or its omp stopped): send the same work or a corrected instruction at most twice, then stop it and tell the user what failed.
- When every child has settled, tell the user per child: outcome, evidence, what is left.

## Safety

Silence, a timeout or a closed tab alone never prove a child stopped: read `momo_sessions` (or `momo state SESSION`) before you stop, restart or duplicate it. Steer a child with `momo_session_send` and read it with `momo_session_read`, never by typing into its terminal. A stop the user asked for is a request: confirm it with `momo_sessions` before you report the child gone.

## Outside a session

Scripts and `task` subagents use the CLI (skill://momo/references/cli.md): `momo open - --worktree < brief.md`, `momo wait SESSION --until done --timeout 900`, `momo result SESSION --wait`, and a child without host tools reports with `momo report done - --pass "bun run check"`.
