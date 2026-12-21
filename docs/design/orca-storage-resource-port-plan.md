# Storage and resource management

**Reviewed at v0.18.30.** This replaces the planning checklist for #74. The
[archived inventory, safety reviews and measurements](https://github.com/seuput-inc/momo/blob/v0.18.30/docs/design/orca-storage-resource-port-plan.md)
record the comparison at Momo `182f6da` with stablyai/orca `d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f`
(MIT, copyright 2026 Lovecast Inc.), and the December 2026 follow-ups. Section numbers below preserve
references to the decisions made during that port.

## 8. What the desktop connects

**Disk care and workspace cleanup have different dependencies.** The
[desktop hub](../../native/momo/crates/core/src/hub/desktop.rs) opens a native disk service.
[Desktop hooks](../../native/momo/crates/core/src/hub/desktop/disk.rs) supply session information, Cargo
cleanup and paired notifications. [Disk care](../../native/momo/crates/base/src/disk/care.rs) shares a run
between timer and manual callers. Its state and run handlers accept the desktop service.

The [storage handlers](../../native/momo/crates/agent/src/procs/ipc/storage.rs) for workspace size scans,
manual removal and automatic cleanup use `care_port()`. In the [disk registry](../../native/momo/crates/base/src/disk/mod.rs),
that function returns a port for `Care::Hosted` and an unavailable error for `Care::Desktop`. This distinction
matters when reading the older test results. The automatic cleanup UI and evaluator exist, but the old
hosted runner's schedule cannot be assumed on the v0.18.30 desktop. [Settings](../../src/renderer/components/settings/AutoCleanupSection.tsx)
hides the section when it cannot read a report. The former TypeScript runner is gone.

## 9. Process and session actions

The [core resource handlers](../../native/momo/crates/core/src/ipc/resources.rs) combine local session facts
with [native workspace measurements](../../native/momo/crates/agent/src/procs/workspaces.rs). Concurrent
local readers share a measurement. The session board matches live processes to tabs. Giving back a tab requires
a fresh eligibility check. A missing or late process sample declines the request. Workspace sleep reaches
the session pool and reports which tabs slept. Sleep keeps resumable session state.

[Process IPC](../../native/momo/crates/agent/src/procs/ipc.rs) handles confirmed process actions separately.
Measurements and background release policy are covered in the [performance review](../perf/orca-parity-optimization.md).

## 10. Real deletion and automatic rules

Removing a linked worktree deletes the checkout and asks Git to forget it. No recovery copy is made first.
The following contract applies where the relevant host operations are available.

| Decision | Evidence and safeguards |
| --- | --- |
| Is this a candidate? | [Cleanup scan](../../native/momo/crates/base/src/disk/cleanup.rs) evaluates checkout state, Git evidence, use and protections. [Provenance](../../native/momo/crates/base/src/disk/provenance.rs) ties an automated checkout to its creator with a token. Reusing a directory name does not carry over that identity. |
| Can a person remove it? | The [shared blocker sets](../../src/shared/cleanup-blocker-sets.ts) and [native classification](../../native/momo/crates/agent/src/procs/ipc/removal.rs) block a main checkout, active work, locks, submodules, saved references and **unreadable Git status**, among other protections. No confirmation overrides these blockers. |
| When is another confirmation needed? | Dirty files, unpushed commits, ignored files, an unknown base, unknown process use or an unknown session list require explicit approval. The first review identifies the checkout. The second names the risk and pins the work being approved. |
| What if something changes? | [Removal reservations](../../native/momo/crates/core/src/hub/worktree_removals.rs) coordinate opening and removal. [The final removal](../../native/momo/crates/base/src/disk/removal.rs) rechecks identity and work, including staged content. Changed identity or unapproved work keeps the checkout. |
| Can the branch go? | The branch must still be at the expected tip and pass the merge and branch protections. Default, main-checkout, base and saved branches stay. Merge evidence uses ancestry or the resulting merged tree. A matching patch ID alone is insufficient. |

[The rules evaluator](../../native/momo/crates/base/src/disk/rules.rs) defaults to merged, unchanged after one
day, finished automation runs and released workers. Inactivity alone is off by default. The evaluator applies an
hour of grace and project policy, keeps local files by default and respects blockers. A rule match alone gives
no permission to force deletion. The first preview must be recorded and seen before removal. The run history
retains that preview. A missing preview closes the gate again.

[The typed contract](../../src/shared/auto-cleanup.ts) describes rules, project overrides and reports.
[Confirmation tests](../../src/renderer/components/resources/CleanupActions.test.tsx) and
[settings tests](../../src/renderer/components/settings/AutoCleanupSection.test.tsx) exercise the UI using
fixtures. Native tests alongside the evaluator and removal implementation check the underlying decisions.

## 11. Retention

[Desktop disk care](../../native/momo/crates/base/src/disk/care.rs) checks the saved preview state before
sweeping [temporary leftovers](../../native/momo/crates/base/src/disk/temp_sweep.rs) and terminal history.
An unavailable session index keeps terminal history. The session pool's background memory policy operates
independently of these file cleanup decisions.

## 16. Resources popover

[ResourcesPopover](../../src/renderer/components/resources/ResourcesPopover.tsx) switches between memory,
terminal, storage and cleanup views. [MemoryPane](../../src/renderer/components/resources/MemoryPane.tsx)
shows resource use by machine and workspace. [StoragePane](../../src/renderer/components/resources/StoragePane.tsx)
displays the storage snapshot and [CleanupSection](../../src/renderer/components/resources/CleanupSection.tsx)
presents manual actions. The storage reader keeps the last successful snapshot while measuring again.
Which data can be displayed depends on the connection described in section 8.
