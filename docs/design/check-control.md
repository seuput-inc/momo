# Check control

**Status at v0.18.30.** Momo runs and judges checks on one computer using the native CLI. GitHub Actions handles this repository's CI and releases. The [November 2026 proposal](https://github.com/seuput-inc/momo/blob/v0.18.30/docs/design/check-control.md) preserves the cross-machine scheduler design, research, historical measurements and mockups. The section numbers below preserve references from the code and rules.

## 1. Scope

A session can run a command, reconnect to a running check after a restart and wait for a verdict. A scope-limited caller must respect the ownership of the check and any push or workflow permissions. A local pass covers the command and inputs it names.

## 2. Ownership

The [CLI entry point](../../native/momo/crates/cli/src/main.rs) dispatches local commands to [momo-checks](../../native/momo/crates/checks/src/cli.rs). The desktop can be closed. [Admission](../../native/momo/crates/checks/src/heavy.rs) is shared across projects on the host. [Agent session admission](../../native/momo/crates/agentctl/src/agentctl/service/sessions/queue.rs) uses a separate queue for opening workers.

## 3. Run identity and storage

[Check execution](../../native/momo/crates/checks/src/check.rs) keys work by checkout root, relative working directory and argument vector. The [store](../../native/momo/crates/checks/src/store.rs) journals each run. Preserve the ID to select a particular run later. A detached runner can outlive the app that launched it.

## 4. Input evidence

[Input tracking](../../native/momo/crates/checks/src/inputs.rs) covers checkout contents, command inputs outside the tree, relevant environment values and tool versions. Uncommitted changes count. Environment values are hashed. Git metadata and check outputs are excluded. An optional project declaration (runtime file `.momo/checks.json`, when supplied) replaces the default output exclusions.

## 5. Reuse and retry

- With unchanged inputs, earlier passes can be reused. The [runner](../../native/momo/crates/checks/src/runner.rs) selects remaining cases by name or file when supported. Ordinary commands are reused as a whole.
- If only recognized test files changed, rerun those files and reuse unaffected passes. Product code, configuration, dependencies or uncertain input evidence require a full run. Use `--full` to request a fresh check.
- [Quarantine](../../native/momo/crates/checks/src/flaky.rs) records tests that both pass and fail on identical inputs. They continue to run and remain visible. A quarantined failure blocks a release check. A clean streak across different input sets clears quarantine.
- The [verdict logic](../../native/momo/crates/checks/src/board.rs) can recommend retrying known flaky failures. It does not launch retries. Check the recorded failure and input history before acting.

## 6. The agent tool

| Command | Use |
| --- | --- |
| `momo check [--full] [--light] [--release] -- CMD [ARG...]` | Run a local check. Heavy admission is the default. Use the light mode for genuinely light work. |
| `momo check status [ID] [--all] [--json]` | Inspect a run or list checks. |
| `momo check attach [ID]` | Reconnect to the command output. |
| `momo check cancel ID` | Cancel an owned run. A session cannot cancel another session's check. |
| `momo check affected [BASE] [--run] [--dependents] [--json]` | List the test commands the changes since BASE reach, or run each as a check. `--run` prints their output, so it takes no `--json`. |
| `momo checks status` | Read JSON for this computer's pool, runs and owners. |
| `momo checks wait [ID]` | Block for the JSON verdict. Without an ID, use the running or latest check for this folder. |
| `momo heavy status --json` | Inspect the current admission policy, holders and queue. |

## 7. Reading a verdict

`checks wait` exits 0 for green, 1 for red and 4 for unknown. Usage errors return 2. A command can exit successfully while its inputs change. That gives an unknown verdict and cannot satisfy a gate. Cancellation, a killed runner or missing evidence can also leave the outcome unknown.

Read `commandExitCode`, `inputsStable`, `verdict`, `blocksRelease` and `next` together. A reused pass can have no new command exit. Timing distinguishes admission wait from command runtime. The failure list supplies first errors and known-flaky history. A recommendation to land is local evidence only. [Repository policy](../../AGENTS.md) still governs integration.

## 8. What the person sees

The [work board](../work-board-design.md) derives the latest check from [session activity](../../src/renderer/components/layout/work-board/session-board.ts). [CheckRow](../../src/renderer/components/layout/work-board/WorkBoardSession.tsx) labels a release check and indicates when a background job will wake the session. The [row tests](../../src/renderer/components/layout/work-board/WorkBoardSession.test.tsx) verify both.

The following images are **proposal mockups** from November 2026. A global Checks page, cross-host placement and shared GitHub poller remain design ideas.

| Concept | Light | Dark |
| --- | --- | --- |
| Desktop queue | [Now](check-control-now-light.png) | [Now](check-control-now-dark.png) |
| Test history and cost | [Tests](check-control-tests-light.png) | [Tests](check-control-tests-dark.png) |
| Board link | [Board](check-control-board-light.png) | [Board](check-control-board-dark.png) |
| Mobile drawer and page | [Phone](check-control-phone-light.png) | [Phone](check-control-phone-dark.png) |

## 9. Admission and cancellation

The local pool uses OS file locks, tickets, memory pressure and free-space checks. A dead holder releases its lock. A release may pass older normal tickets once. A later release cannot keep passing those same tickets. Let the host allocate capacity. Use the wait operation for completion and leave unrelated checks running.

## 10. CI and release checks

A push to `dev` starts no CI. Use [the dispatch helper](../../scripts/ci-run.ts) for authorized checks. The [queue gate](../../.github/workflows/queue-gate.yml) checks for an earlier green run of the requested workflow on the same commit with matching inputs. One session watches the returned run ID once using [watch-run](../../scripts/watch-run.ts).

Before integration and promotion run [`bun run check:contracts`](../../scripts/check-contracts.ts) on the exact candidate. The three-second target covers the paired request contract, captured tables and the first-screen budget for a matching local build. The [release workflow](../../.github/workflows/release.yml) builds a fresh bundle and runs the three-OS gate on `main`. Target ten minutes from push to publication. Skip a separate full CI dispatch on `dev`. The [CI verifier](../../scripts/release-ci-verify.mjs) can reuse qualifying existing evidence. The current packages, signature, smoke tests, Windows app set and previous-release upgrades still gate publication. Full Playwright runs separately.

## 11. Limits

A local verdict cannot place work on another computer or confer release authority. GitHub runs have their own commit identity, permissions and artifact requirements. Treat unknown evidence as unresolved.

## 12. Evidence

The native CLI tests cover [admission](../../native/momo/crates/cli/tests/check_admission.rs), [child lifetime](../../native/momo/crates/cli/tests/check_children.rs), [JSON replies](../../native/momo/crates/cli/tests/check_json.rs) and [run reuse](../../native/momo/crates/cli/tests/check_runs.rs). [Release verifier tests](../../scripts/release-ci-verify.test.ts) cover the separate CI decision.

## 13. Implementation status

Local admission, run journals, reuse, wait, cancellation rules, quarantine and board summaries are implemented. GitHub deduplication is implemented in workflow code. The proposed unified scheduler, admission tickets spanning hosts, global pause and automatic remote placement are outside the shipped command surface.
