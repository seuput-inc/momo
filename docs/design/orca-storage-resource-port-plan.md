# Orca storage and resource management port: plan (Phase 1)

Status: plan only. No code, no build. Branch `momo/74-storage-resource-port`, from `origin/momo/58-integrated` at `182f6da`.

Source: Orca (MIT, `https://github.com/stablyai/orca`, Copyright (c) 2026 Lovecast Inc.), audited at commit
`d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f`, the pin the other port plans use. Orca's `main` was at `3531e040` on 1 Dec 2026,
three commits past the pin (`eaccbc0b` OpenCode scanners double-indexing in the AI vault, `06da859f` a Codex reset
confirmation's placement, `3531e040` Antigravity background commands). None of them changes storage or resource
behaviour, so the pin stands. Every Orca path below is at the pin; every Momo path is at `182f6da`.

Principle (owner): what Orca does better is absorbed, what Momo does as well or better stays, never two
implementations of one thing. And from this task: **Momo must not end up less safe than Orca in any row that deletes or
stops something.**

Port classes: **R** runtime in the Rust core (`native/momo/crates/core`, or the shell crate where noted), **U** UI,
**T** text and settings copy, **S** needs a service Orca operates. Sizes: S < 1 day, M a few days, L a week or more.

---

## 1. Inventory

### 1a. Storage

| # | Orca path | What it does for the user | Limits and constants | Protections | Momo equivalent | Rating | Class | Size |
|---|---|---|---|---|---|---|---|---|
| S1 | `src/main/workspaces/space-analysis/**`, `src/shared/workspace-disk-space/**` | Measures every workspace (worktree) on disk: total, reclaimable, the largest top-level entries, per-project summaries, a saved snapshot so the panel paints at once | `WORKSPACE_SPACE_MAX_SCANNED_ENTRIES = 100_000`, `WORKSPACE_SPACE_MAX_RETAINED_SCAN_BYTES = 64 * 1024 * 1024` (512 B per entry), `WORKSPACE_SPACE_MAX_TOP_LEVEL_ITEMS = 48`, `LOCAL_FS_CONCURRENCY = 48`, repos 2 / worktrees 3 (local 1) at once, worker `WORKER_TIMEOUT_MS = 5 * 60_000`, `IDLE_TEARDOWN_MS = 10_000`; remote hosts by `du -k -d 1` with `DU_TIMEOUT_MS = 120_000`, `DU_MAX_BUFFER_BYTES = 16 MiB`; snapshot `orca-workspace-space-analysis.json` v2 | Runs on a worker thread, cancellable; `missing` / `permission-denied` / `unavailable` / `error` per row instead of failing the scan; the main worktree's reclaimable is always 0; over-budget entries counted as skipped, not guessed | **Partial**: `crates/base/src/disk/sizes.rs` (walk, `sizes.json`, `WALK_THREADS = 4`, full walk every 7 days, 60 min deadline, blocks counted as `du -sk`, hard links once), `disk/usage.rs` (`disk.usage` breakdown, `WORKTREE_ROWS = 12`), `src/main/disk/tree-sizes.ts`. No per-entry breakdown, no per-project summary, no remote or WSL scan | Orca better | R | M |
| S2 | `src/renderer/src/components/status-bar/workspace-storage/**` | A storage panel from the status bar: metrics, treemap, breakdown list, a sortable table of workspaces with git status badges, decision hover cards, last-visit, selection and delete | Filter query `WORKSPACE_SPACE_FILTER_QUERY_MAX_BYTES = 2 * 1024`; git refresh `GIT_STATUS_REFRESH_CONCURRENCY = 6` | Delete only through the cleanup protections (S6); main worktree and folder repos never selectable; the decision card says why a row is kept | **Missing**: `src/renderer/components/settings/DiskCareRow.tsx` shows one line ("X in use · Freed Y"), the Work tree view lists saved worktrees | Only in Orca | U, T | L |
| S3 | `src/main/codex/history/disk-usage/**`, `src/shared/workspace-cleanup/codex-history-disk-usage.ts` | Shows how much the agent's own history (Codex `sessions`, `archived_sessions`, set-aside rollouts) takes | `MAX_ENTRIES = 4_000_000`, `WALK_BUDGET_MS = 60_000`, `WORKER_TIMEOUT_MS = WALK_BUDGET_MS + 30_000`, `IDLE_TEARDOWN_MS = 30_000` | Worker thread; read only | **Missing** for every runtime: provider CLI histories (`~/.claude/projects`, `~/.codex/sessions`, Gemini, Antigravity), omp session files, Direct API journals (`crates/agent/src/agent/journal.rs`), WSL guests' copies | Only in Orca | R, U | M |
| S4 | `src/main/ipc/workspace-cleanup/**` (scan, git evidence, merge evidence, activity, PR backfill, disconnected SSH, folder workspaces, orchestration workers) | Finds which workspaces could go and why: merged, unchanged, inactive, finished automation run, released worker; and what holds each one | Worktrees 3 / repos 2 at once; `WORKSPACE_CLEANUP_TARGET_BATCH_LIMIT = 500`; `TERMINAL_LIST_LIMIT = 10_000`; `PROVIDER_LIST_DEADLINE_MS = 5_000`; reflog tail `REFLOG_TAIL_BYTES = 8192`; `WORKSPACE_CLEANUP_IDLE_MS = 30 days`, `ARCHIVED_IDLE_MS = 7 days`; `CLASSIFIER_VERSION = 2` | 16 blockers: `main-worktree`, `folder-repo`, `pinned`, `active-workspace`, `running-terminal`, `terminal-liveness-unknown`, `dirty-editor-buffer`, `recent-visible-context`, `live-agent`, `ssh-disconnected`, `git-status-error`, `dirty-files`, `ignored-files`, `unpushed-commits` (proved with `--remotes`: a deleted remote branch is not "pushed"), `unknown-base`, `dismissed`; merged proved by ancestry or squash/rebase or a merged review containing HEAD | **Partial**: `crates/base/src/git/{branches,orphans}.rs` (landing by ancestry, then by content), `disk/facts.rs` (`disk.worktreeFiles`, `disk.inProgress`, `disk.lastActivity` with a 20 000-entry budget, `disk.processFolders`), `src/main/worktree-orphans.ts` | Orca better | R | L |
| S5 | `src/shared/workspace-cleanup/workspace-cleanup-policy.ts`, `src/shared/rpc-contract/workspace-cleanup/*` | Lets the user choose automatic cleanup rules, globally and per project | Rules `merged`, `unchanged` (`afterDays: 1`), `inactive` (`afterDays: 30`, `action: 'archive' \| 'delete'`), `automationRuns`, `orchestrationWorkers`; **every rule `enabled: false` by default**; `keepWhen: 'any-local-files'` by default; days clamped to `1..3650`; per project `off` or `custom`; `WORKSPACE_ARCHIVE_SUPPORTED = false` | Missing or invalid fields fall back to off; project `off` turns every rule off but keeps thresholds; archive refused while unsupported | **Partial**: `src/main/disk/care.ts` fixed rules (`DISK_CARE_ARTIFACT_IDLE_DAYS = 3`, `DISK_CARE_REMOVE_IDLE_DAYS = 14`, landed worktrees), `automatic` on in packaged builds (`src/main/index.ts:2779`), no per-rule switch, no per-project override | Orca better (control); Momo has the archive Orca lacks (S7) | R, U, T | M |
| S6 | `src/shared/workspace-cleanup/workspace-cleanup-evaluation.ts` | One decision every entry point shares: delete, archive or keep, and the one reason it is kept | `WORKSPACE_CLEANUP_RULE_GRACE_MS = 60 * 60 * 1000` | Not removable: main worktree, folder repo. Then project off, rules off, pinned, waiting, recently active (grace), then in order: active workspace, agent running, terminal running, terminal unknown, unsaved editor, uncommitted, unpushed, ignored files (when `keepWhen = any-local-files`), git unknown (unknown base, status error, SSH disconnected); **absent git evidence is never clean**; a folder workspace's worktrees go together or not at all | **Partial**: DiskCare keeps a worktree with a process inside, a half-done rebase/merge, a lock, an open tab on any device; on Windows (no `processFolders`) it keeps everything; secret check on staged files | Orca better | R | M |
| S7 | `src/main/workspaces/cleanup/**` (runner, removal step, run history, run summary, terminal activity, unsaved editors, snapshot prune) | Runs the enabled rules unattended and reports each run | `STARTUP_DELAY_MS = 2 * 60 * 1000`, `HOURLY_MS = 60 * 60 * 1000`, `SETTINGS_DEBOUNCE_MS = 10 * 1000`; history `orca-workspace-cleanup-runs.json` v1 | Re-evaluates right before each removal; probes terminal liveness only for a would-remove verdict; **never forced** ("Git's own dirty-checkout refusal stays the last guard"); a repo `archive` script means keep (no unapproved scripts); deepest path first; stops on abort | **Partial**: DiskCare (`DISK_CARE_FIRST_DELAY_MS = 2 * 60_000`, daily, `LAUNCH_THROTTLE_MS = 20 h`, `disk/run_state.rs` `state.json`, one `disk-care` line per action), `ScratchCare` re-checks live tags before removal, removal saves work to `momo/saved/<folder>-<day>` and a private archive first (`disk/saved*.rs`) | Equal (Orca's re-check and history; Momo's save-before-remove) | R, U | M |
| S8 | `workspace-storage/manager/**`, `shared/workspace-cleanup/{ui-state,browse-state,groups,filter-*}` | Manual cleanup: select, bulk remove, ignore a suggestion, undo ignore | Dismissal keyed by fingerprint and classifier version | Queue blockers `main-worktree`, `folder-repo`, `ssh-disconnected`; force-remove blockers `dirty-files`, `unpushed-commits`, `unknown-base` need explicit consent; a workspace with unreadable git status needs a one-shot consent per attempt (`WorkspaceCleanupUnverifiedRemovalConsent`); live agents ask for stop confirmation at deletion | **Partial**: Work tree view (`sweepLandedWorktrees`, restore saved), `components/dialogs/WorktreeCloseDialog.tsx`, Disk care's Clean up button | Orca better | U, T | M |
| S9 | `src/cli/workspaces/workspace-cleanup*.ts`, `src/main/runtime/rpc/methods/workspaces/workspace-cleanup-*.ts` | Scripted / agent cleanup through the CLI | Same as S5–S7 | Same evaluator | **Missing** (Disk care can be asked by an agent; no cleanup tool) | Only in Orca | R | S |
| S10 | `src/main/workspaces/cleanup/chat-history/**`, settings `deleteOrcaChatsWithWorkspace`, `deleteAgentTranscriptsWithWorkspace` (`src/shared/settings/host-owned-settings.ts`) | After a workspace is deleted, deletes its chats and the agents' transcripts too, if the user asked | **Both settings `false` by default**; sweep every `6 * 60 * 60 * 1000` ms (named `HOURLY_SWEEP_INTERVAL_MS`), `COPIES_SETTLE_MS = 30 * 1000`, `MIN_RETRY_GAP_MS = 10 * 60 * 1000`; last-cwd reads `MAX_SCAN_BYTES = 16 MiB`, Codex `MAX_UNPACKED_BYTES = 64 MiB`, `COMPANION_FILE_LIMIT = 2000`, `MAX_LINK_HOPS = 8`, folder `SETTLED_MS = 2000` | Off unless chosen; only a chat whose **last** cwd is in a folder that is gone; idle at least the 60 min grace; `shouldDelete` asked again right before each unlink and `stillGone` nearest the unlink; WSL UNC paths parsed, not guessed | **Missing**. Momo never deletes a session except when the person deletes it (`crates/agentctl/src/sessions/deleted.rs` tombstones) | Only in Orca | R, U, T | M |
| S11 | `src/main/codex/history/cleanup/**`, `codex/history/shared-store/codex-account-history-cleanup-manifest*.ts` | Deletes a Codex rollout for good, under every name it has, safely | `UNFINISHED_HEADER_GRACE_MS = 10 * 60 * 1000`, `SESSION_META_MAX_BYTES = 16 MiB`, `HEAD_BYTES = 64 KiB`, `RELISTS_PER_SWEEP = 25`, stamp slack 2000 / 100 ms | Writer lock proof (`thread-writer-locks/<id>.lock`; "Codex versions that keep no locks give no such proof, so their rollouts are kept"); a forked rollout's parent stays while a fork reads it; protected roots (the user's import folder) by `dev:ino` identity, a WSL root stands for its whole distro and is never read | **Missing** | Only in Orca | R | M |
| S12 | `src/main/automations/terminal-retention/**` | Keeps a scheduled run's terminal around for review, then lets it go | `RUN_TERMINAL_GRACE_MS = 10 * 60_000`, `RUN_TERMINALS_KEPT_PER_AUTOMATION = 3` | A run blocked on hook review is kept | **Partial**: `crates/agentctl/src/schedules/` (`schedules.prune`, run log); a run is an omp session, its tab closes by the agent-control rules | Equal | R | S |
| S13 | `src/main/runtime/orchestration/db/maintenance/{settled-run-retention,settled-chat-output-copy-prune}.ts` | Old orchestration rows and copied chat output do not grow forever | `RETENTION_AGE = '-24 hours'`; `PAGE_ROWS = 32`, `REWRITES_PER_PAGE = 4` | Only settled runs | **Partial**: `crates/agentctl/src/agentctl/journal/` (call journal, outboxes, pending cleanups, session fates) | Equal | R | S |
| S14 | `src/main/ai-vault-search/session-search-retention-policy.ts`, `storage/session-search-retention-delete.ts`, `storage/session-search-tool-purge.ts` | Bounds the search index (by transcript age) and gives its pages back | `historyDays` default `null` (all), max `3_650`; `RETENTION_DELETE_ROWS_PER_STEP = 256`, `RECLAIM_PAGES_PER_STEP = 2000`, `RECLAIM_FREE_PAGE_SHARE = 0.25`, `COMPACTION_REST_PER_WORK = 3` | Deletes index rows only, never transcripts | **Not needed**: `crates/agentctl/src/sessions/search.rs` reads session files in place; no index database to retain | Momo better | R | S |
| S15 | `src/main/artifacts/artifact-share-record-retention.ts` | Shared-artifact records stay bounded | `MAX_ARTIFACT_SHARE_RECORDS = 10_000` | Records only, newest kept | **Partial**: `crates/services/src/archive.rs` (session ZIP receipts on disk), `web/{blobs,uploads}.rs` | Orca better | R | S |
| S16 | `src/main/browser/routing/partitions/browser-route-partition-retention.ts`, `browser/client-hosts/commands/browser-command-retention.ts`, `browser/extensions/profile-storage/browser-extension-profile-document-sweeps.ts` | Browser profile partitions and extension storage are swept when no owner keeps them | Probe set per owner | A partition any owner (paired route, direct SSH) retains is kept | **Missing**; Momo's Preview has one profile and no extensions, so nothing to sweep today | Only in Orca | R | S |
| S17 | `src/main/native-chat/agent-session-attachments/agent-session-attachment-sweep.ts`, `runtime/agent-session/installation/structured-agent-session-attachment-sweep.ts`, `src/main/bots/bot-item-attachment-retention.ts` | Half-uploaded and never-sent attachments do not pile up | `ABANDONED_PART_MAX_AGE_MS = 60 * 60 * 1000`, `UNCLAIMED_ATTACHMENT_MAX_AGE_MS = 7 * 24 * 60 * 60 * 1000` | An unreadable store reads as unknown and nothing is removed; pending bot uploads kept | **Partial**: `crates/remote/src/web/uploads.rs`, `draft_pictures.rs`, `repo_images` | Orca better | R | S |
| S18 | `src/main/native-chat/conversation-files/{native-chat-scratch-folder,native-chat-visuals-sweep}.ts`, `src/main/runtime/files/chat-scratch-file-root.ts` | Per-chat scratch folders and inline visuals are removed once their chat is gone | `chat-scratch/<32 hex>`; `MAX_REMOVALS_PER_RUN = 200`, `YIELD_EVERY = 32`, first sweep 2 min, then every 6 h | Scratch kept for every retained chat regardless of age; a roster that cannot be read stops the sweep; legacy `.expired` folders restored | **Exists**: `crates/base/src/disk/scratch.rs`, `src/main/session-scratch.ts`, `src/main/disk/scratch.ts` (idle 3 days, no tab on its tag, no process carrying it, refuses when the process list is unknown, keeps files a reply links) | Momo better | R | S |
| S19 | `src/main/pty/history/{terminal-history-gc,terminal-history-session-folder-gc,history-gc-worktree-ids}.ts`, `daemon/history/restoration/terminal-history-restorable-retention.ts` | Saved terminal scrollback of deleted workspaces is removed | `GC_MIN_AGE_MS = 5 * 60 * 1000`, `HISTORY_GC_SCAN_CONCURRENCY = 16`, `HISTORY_GC_YIELD_EVERY = 32`, `MAX_RESTORABLE_TERMINAL_HISTORY_SESSIONS = 10_000` | History newer than the live-worktree snapshot is protected | **Partial**: `crates/base/src/termhistory.rs` removes a closed terminal's file; nothing collects files of a session that was deleted or a worktree that is gone | Orca better | R | S |
| S20 | `src/main/persistence/profile-state/backup/profile-state-backup-rotation.ts` | A few backups of the app state, rotated | `BACKUP_COUNT = 5`, `BACKUP_INTERVAL_MS = 60 * 60 * 1000`, `BACKUP_RETRY_MS = 60 * 1000` | Rotation keeps the newest 5 | **Missing** (prefs written atomically, no backups) | Only in Orca | R | S |
| S21 | `src/main/observability/bounded-log-file-writer.ts` | Logs cannot fill the disk or memory | `DEFAULT_MAX_QUEUED_CHARS = 1024 * 1024`, files `0o600` | Drops when the queue is full | **Exists**: `src/main/runtime-log-core.ts` (`MAX_LOG_BYTES = 4 MiB`, field caps, repeat window), `crates/services/src/logs/`; omp's own logs pruned by stock | Equal | R | S |
| S22 | `ipc/runtime-transfers/runtime-upload-temp-sweep.ts`, `plugins/installation/plugin-git-temp-sweep.ts`, `usage/scan-worker/usage-scan-worker-cache-cleanup.ts`, `speech/speech-model-download-cleanup.ts`, `workspaces/creation/preparation/worktree-create-preparation-stale-cleanup.ts` | Temporary files of uploads, plugin clones, downloads and half-made worktrees are swept | Upload sweep 2 attempts, 250 ms settle; plugin temp `orca-plugin-(git\|ls-remote)-XXXXXX` older than `60 * 60 * 1000`, first sweep after `30_000` | Strict name patterns; age floor | **Partial**: `disk/cache_policy.rs` + `cache.rs` (Bun and npm caches, bounded, never while a process needs them), HTTP cache past `HTTP_CACHE_MAX_BYTES = 256 MiB`, generated check inputs; no sweep of Momo's own temp prefixes | Equal | R | S |
| S23 | `src/main/managed-server/install/*-gc*.ts`, `managed-server/lifecycle/orcad-managed-version-gc.ts`, `orcad/artifact-slots/orcad-artifact-cache-retention.ts` | Old copies of Orca's server installed on remote hosts are collected | Tombstones, transaction pins, claim files | A version a transaction pins is kept | **Not applicable**: Momo installs nothing on a remote host; a paired computer runs its own Momo (`crates/remote/src/remote/`) | Only in Orca | R | S |
| S24 | `src/main/git/worktrees/removal/worktree-prune-guard.ts`, `workspaces/removal/local-orphaned-worktree-cleanup.ts`, `ipc/worktrees/removal/preserved-branch-cleanup.ts` | `git worktree prune` from Windows never drops a WSL worktree's metadata (and back); orphaned worktree folders and kept branches are tidied | One lock-prune-unlock per repo at a time; `PRUNE_GUARD_LOCK_REASON` marks only its own locks | Locks foreign (Windows vs WSL) entries during prune; never removes a user's own lock | **Partial**: `crates/base/src/git/orphans.rs`, `worktree-orphans.ts`; no prune guard although Momo runs WSL hosts | Orca better | R | S |
| S25 | `src/main/uninstall/orca-uninstall-cleanup.ts` | Uninstall leaves nothing behind that the user did not make | Fixed list of app-owned paths | App-owned paths only | **Missing** | Only in Orca | R | S |
| S26 | `src/main/orca-profiles/cloud-auth/profile-artifact-cloud-cleanup.ts`, `runtime/mobile-cloud-relay/origin-lifecycle/relay-control-rotation.ts` | Cleans artifacts kept in Orca's cloud | Orca service | Orca account | **Not applicable**: Momo has no cloud store; the phone reaches the computer over Tailscale | Only in Orca | S | S |

### 1b. Resources (memory and processes)

| # | Orca path | What it does for the user | Limits and constants | Protections | Momo equivalent | Rating | Class | Size |
|---|---|---|---|---|---|---|---|---|
| P1 | `src/main/memory/{collector,process-index,host-process-index,pty-process-trees,pty-registry,agent-process-registry}.ts` | One snapshot of what every terminal, chat and the app itself use | Coalesced in-flight sweep; `PS_EXEC_TIMEOUT_MS = 5_000`, `PS_MAX_BUFFER = 10 MiB`, `READLINK_TIMEOUT_MS = 1_000`, `MAX_EXECUTABLE_NAME_CHARS = 64` | A reused parent PID is ruled out by start order; unclaimed rows go to "Unattributed terminals" | **Exists**: `crates/agent/src/memory/mod.rs` (`memory.reading`, `memory.watchProcesses`), `procs/mod.rs` (`procs.list`), `procs/accounting.rs` (`procs.sessionFootprints`), `src/main/session-processes.ts`. Attribution by an environment tag (`MOMO_SESSION_TAG`) that survives re-parenting, which a PID tree does not | Momo better | R | S |
| P2 | `src/main/memory/{darwin-process-footprint,windows-process-resource-collector,windows-process-sample-parsing,process-memory-metric,host-memory}.ts` | Accurate per-process memory on each OS | macOS helper `orca-process-footprint`, `DARWIN_FOOTPRINT_REFRESH_MS = 10_000`; Windows typeperf/CIM `CPU_MIN_SAMPLE_MS = 250`, `CPU_STALE_AFTER_MS = 10_000`, `CIM_RETRY_AFTER_MS = 30_000`, `TYPEPERF_MAX_INSTANCES = 4_096`; metric `working-set` on Windows, `rss` elsewhere | Failed readings degrade to none, never to pressure | **Exists**: `crates/base/src/sys.rs` (`proc_pid_rusage` `phys_footprint` in-process on macOS; Toolhelp32 + `K32GetProcessMemoryInfo` + `GetProcessTimes` + PDH on Windows, no WMI, no PowerShell) | Momo better | R | S |
| P3 | `src/main/memory/{workspace-memory-series,memory-snapshot-buckets}.ts` | Memory per workspace and per chat, with a short history line | `HISTORY_CAPACITY = 60`, `HISTORY_STALE_MS = 10 * 60 * 1000` | In memory only | **Missing**: Momo groups by session only; no workspace bucket, no history | Orca better | R, U | M |
| P4 | `src/main/memory/system-memory-pressure.ts` | Decides when memory is short | Available physical KiB: Windows moderate 1000 MiB / critical 400 MiB, macOS 1200 / 800 MiB, Linux as Windows | Unknown platform or failed read is never pressure | **Exists** (other thresholds): Windows warn/critical under 10 % / 5 % of RAM; macOS `kern.memorystatus_vm_pressure_level`; `RESERVE_FRACTION = 0.15` in `src/main/idle-release.ts` | Equal | R | S |
| P5 | `src/main/memory/{electron-app-metrics,browser-renderer-pids,local-daemon-pid,verified-local-folder-workspaces}.ts` | The app's own processes (renderers, GPU, daemon) shown as the app's, not "other" | — | Verified PIDs only | **Partial**: the `memory short` record names "Momo" for processes under main; WebView2 / WKWebView and the Tauri shell are not split out | Orca better | R | S |
| P6 | `src/main/memory/{main-memory-spike-capture,main-allocation-sampler}.ts` | Captures what the app was doing when its own memory jumped | `MAIN_MEMORY_SPIKE_RISE_MB = 300` within `2 * 60_000`, at most every `60 * 60_000`; sampling `512 KiB`, top 20 stacks | Opt-in env for sampling | **Exists**: `MainRiseClock`, the `memory short` record every `RECORD_EVERY_MS` (5 min) with the top 8 processes and 6 sessions (`procs/pressure_record`) | Equal | R | S |
| P7 | `src/renderer/src/components/status-bar/resources/{ResourceUsageStatusSegment,popover/**,inventory/**,workspace-attribution/**}` | A status-bar item for CPU and memory; its popover groups usage by project and workspace, then chats, terminals and the app | `POLL_MS = 2_000` only while open; inventory `COOLDOWN_MS = 100`, `OUTDATED_RETRY_LIMIT = 3` | Rows from a paired host carry a host notice; stale rows marked | **Partial**: All sessions › Resources (`components/board/ResourcesView.tsx`, read every 5 s while shown); the status bar's memory item "waits for its slice" (`.momo/rules/settings-layout-look.md` › Status bar) | Orca better | U, T | M |
| P8 | `resources/pty/**`, `popover/resource-usage-kill-dialog.tsx`, `session-actions/**` | Each terminal (PTY) with its process tree, details and a kill button behind a confirm | `MAX_CONCURRENT_TERMINATIONS = 4`, `COMPLETION_FLUSH_MS = 50` | Confirm dialog, not closable while killing; failure keeps the last-observed rows ("The terminal could not be ended") | **Partial**: Resources › **Stop** per process (`procs.end` with the session's tag; never the omp, stock's workers kept by `keepArg`) and **Give back now** | Orca better | R, U | M |
| P9 | `src/main/runtime/terminal/stop/project-terminal-stop.ts`, "Kill all sessions…" | Ends every terminal session and its agents at once, including ones with no tab | `PROJECT_INVENTORY_REFRESH_BUDGET_MS = 3_000`, `PROJECT_CHAT_CLOSE_FLOOR_MS = 3_000` | Confirm with "Ends every terminal session and its agents, including ones with no open tab. Unsaved work is lost." | **Missing** | Only in Orca | R, U, T | M |
| P10 | `src/main/runtime/terminal/stop/**` (worktree terminal sleep, stop targets, resume records, intentional stops, update admission) | Puts a workspace's terminals to sleep and brings their agents back on resume | `WORKTREE_TERMINAL_SLEEP_TIMEOUT_MS = 12_000`, post-stop liveness retry 100 ms | Stops proven by liveness re-check; intentional stops recorded so they are not read as crashes; resume record per pane | **Partial**: a tab's omp sleeps (`SidecarManager.sleep`, `asleep`) and wakes on its session file; side-panel terminals end with their tab, scrollback kept (`termhistory.rs`) | Orca better | R | M |
| P11 | `src/main/runtime/workspaces/sleep/**`, `ipc/worktrees/sleep/register-worktree-sleep-handlers.ts`, `rpc/methods/workspaces/worktree-sleep-method.ts` | "Sleep workspace": one action stops a workspace's terminals and chats, on this or a paired host, and wakes them later | `CHAT_STOP_TIMEOUT_MS = 120_000`; remote verify 8 × 250 ms, `LEGACY_SLEEP_TIMEOUT_MS = 15_000`, RPC 5 s | Lost contact is "unconfirmed" and pauses the workspace's queue; a refusal is a plain failure; each host stops only its own chats | **Missing** as a manual action; sleeping rows exist (`SidebarSleeping.tsx`) | Only in Orca | R, U, T | M |
| P12 | `src/main/agent-hooks/server/server-pane-sleep.ts`, `agent-hooks/identity/sleeping-agent-records.ts`, `runtime/session-lifecycle/projection/{pane-sleeping-record,sleep-record-pane-claim}.ts` | A sleeping agent keeps a record so it resumes the same conversation | Records by provider session id | On Windows a distro-less WSL record of the same conversation reads as native, never the reverse | **Exists**: `crates/agent/src/memory/hibernate.rs` resumable registry (`sessionPath`, `cwd`, `hibernatedAtMs`), `AgentAdapter::hibernate`/`resume` for all backends (`docs/architecture/multi-agent-runtime.md`) | Equal | R | S |
| P13 | `src/main/native-chat/agent-session-wire/termination/structured-agent-session-{idle-sweep,eviction,workspace-sleep*}.ts`, `src/shared/native-chat/settings/native-chat-idle-stop.ts` | A chat idle for N minutes has its agent process stopped; the conversation stays and resumes on the next send | Sweep every `5 * 60_000`; **`DEFAULT_NATIVE_CHAT_IDLE_STOP_MINUTES = 30`**, choices 15, 30, 60, 120, 240, 480, 1440, Never; `SNAPSHOT_DRAIN_TIMEOUT_MS = 1_000` | Owed work checked first (turn, child, dispatch, held send, prompt); exit proven before routes are released; journal kept | **Partial**: `crates/agent/src/memory/hibernate.rs` (`DEFAULT_PROACTIVE_QUIET_MS = 15 min`, `PRESSURE_QUIET_MS = 5 min`, `CRITICAL_QUIET_MS = 60 s`, `MAX_RESIDENT_TABS = 6`, `COOLDOWN_MS = 60 s`, evictions 1 / 3). `src/main/memory-watch.ts` calls `memory.hibernateEvaluate` every sample and configures only `pressureQuietMs`; the policy is `#[serde(default)]`, so the **15 min proactive window and the 6-tab cap are live by default**, while `.momo/rules/control-tools.md` › Memory and idle release still says a tab is released only while memory is short (`idle-release.ts` is the fallback when the core method is absent). No user setting | Orca better (a user setting); Momo's engine kept | R, U, T | S |
| P14 | `src/main/codex/app-server/shared-servers/codex-shared-server-memory-ceiling.ts` | A shared Codex server that grows too large takes no new chats and ends once its chats leave | `CODEX_SHARED_SERVER_MEMORY_CEILING_BYTES = 1.5 GiB`, sampled at most every `60_000` ms on a join, no timer | Drains, never kills a server with chats | **Not needed now**: Momo starts one `codex app-server` per session (`agent/backends/codex_cli.rs`), which idle hibernation already ends; becomes needed if app-servers are pooled | Only in Orca | R | S |
| P15 | `src/main/runtime/orchestration/{db/worker-terminal/worker-terminal-auto-release,terminal-authority/release/**}.ts` | A finished worker's terminal closes by itself after a grace period | `WORKER_AUTO_CLOSE_GRACE_MS = 2 * 60_000` | Armed once per dispatch; yields when the agent works again (countdown restarts); a terminal the user kept is never released | **Exists**: agent-control auto-close (`crates/agentctl/src/agentctl/rules/`, `session-fates`, `pending-cleanups`), "an agent's child closes by itself" | Equal | R | S |
| P16 | `src/packages/process-host/src/{process-tree-termination,posix-group-termination,windows-tree-kill,retryable-process-exit-proof}.ts` | Ending a process ends its whole tree | `PROCESS_EXIT_GRACE_MS = 2_000`, probe 25 ms; Windows `WINDOWS_TASKKILL_WAIT_MS = 5_000`, `DEADLINE_MS = 30_000`, `AFTER_ROOT_EXIT_MS = 2_000` | SIGTERM before SIGKILL; exit proved before reporting | **Exists**: `crates/services/src/supervise.rs` (Windows job objects, `CREATE_SUSPENDED` then join, no taskkill), `procs.end` (`ROUNDS = 5`, grace then forced, `PROTECTED = [0, 1, 4]`) | Momo better | R | S |
| P17 | `process-host/src/process-tree-kill-gate.ts`, `pty/process-retirement/{own-chromium-tree-kill-guard,orca-chromium-process-pids}.ts` | A PID-walk kill can never reach the app's own renderer processes | `UNREADABLE_METRICS_COALESCE_MS = 60_000` | Refusal forbids the PID walk; the root is still killed by its handle | **Exists**: `procs.end` reports and skips `own`; tags never carried by the shell's processes | Equal | R | S |
| P18 | `src/main/pty/process-retirement/**` | A closed terminal's background jobs do not survive it, but a shell's deliberate jobs do | `DESCENDANT_KILL_GRACE_MS = 2_000`, `DESCENDANT_KILL_VERIFY_MS = 3_500`, snapshot `1_000` ms / 32 MiB, Windows root identity `3_000` ms, `MAX_ANCESTOR_HOPS = 4`, `MAX_WATCHES_PER_PTY = 4` | Fresh process table, foreground group, shell job preservation, root identity check | **Partial**: terminals worker (stock) plus session tags; a terminal's descendants end with the session's tag sweep, not per terminal | Orca better | R | M |
| P19 | `provider-process/{provider-group-orphan-guard,direct-provider-group-reap}.ts`, `browser/agent-browser/session-lifecycle/agent-browser-orphan-sweep.ts`, `runtime/terminal/adoption/**`, `agent-hooks/observations/restored-status-dead-terminal-sweep.ts`, `ssh/system-transport/forwarding/system-ssh-orphaned-forward.ts`, `macos-permissions/macos-tcc-log-stream-orphans.ts` | Leftover processes from a crash or a closed session are found and ended | Agent browser sweep `5_000` ms, 256 KiB; identity reread past the start second | Unreadable or reused identities authorize no kill; only the profile's own socket dir | **Exists**: omp pid ledger (`crates/core/src/omp/`, stops leftover omps at launch), session tags swept at launch and tab close (`session-processes.ts`, `END_GRACE_MS = 5_000`) | Momo better | R | S |
| P20 | `codex/structured/items/codex-item-stream-retention.ts`, `native-chat/retention/subscriber-live-text-cap.ts`, `agent-session-wire/publication/**/agent-session-bounded-*.ts`, `journal-queue-retention.ts`, `provider-relay-ended-retention.ts`, `agent-session-claim-key-retention.ts`, `browser-screencast-ghost-subscriber-eviction.ts` | Long sessions do not grow memory without bound | `CHAT_LIVE_TEXT_SUBSCRIBER_BYTES = 8 * 2 ** 20`; ended relays `24 h`, cap-stopped `7 × 24 h` | Bounded queues drop the oldest, never the latest | **Partial**: open items B4–B6 of `docs/perf/orca-parity-optimization.md` (unbounded MPSC channels, `Held.frames`, renderer stores kept for hidden tabs) | Orca better | R, U | L |
| P21 | `src/main/browser/guest-lifecycle/browser-page-{idle-discard,idle-episode,memory,memory-state,partition-presence}.ts`, `browser-memory-saver-settings-sync.ts`, `client-pages/lifecycle/browser-client-page-memory-saver.ts`, `src/shared/browser/guest-lifecycle/browser-memory-saver.ts` | Memory Saver: a browser page hidden for hours is freed and reloads when shown | `DEFAULT_BROWSER_MEMORY_SAVER_HOURS = 4`, `MIN = 1`, `MAX = 168` (awake hours); at most 4 frees pending | Protected pages are never freed: edits, a POST, audio, capture, devtools or debugger, picture-in-picture, PDF, notifications, background activity, observer, held; the clock counts only awake time | **Missing**: Momo's Preview (`src/main/preview/host.ts`) keeps every page alive until its tab closes | Only in Orca | R, U, T | M |
| P22 | `src/main/browser/guest-lifecycle/browser-page-urgent-discard.ts` | Under critical memory pressure, frees the oldest page hidden for 10 minutes | `URGENT_HIDDEN_MS = 10 * 60_000`; one page per memory sample | Same protections as P21; only while Memory Saver is on and the machine awake; a refused page waits until it is hidden again | **Missing** | Only in Orca | R | S |
| P23 | `src/main/memory/memory-snapshot-paired-reply.ts`, `popover/resource-usage-host-notice-row.tsx`, `runtime/workspaces/sleep/remote-workspace-terminal-sleep.ts` | Usage of paired hosts in the same popover, with a notice when a host cannot answer | — | A host that cannot answer shows a notice, never zero | **Exists**: a paired computer's Resources page shows its sessions (the channels pass) | Equal | U | S |
| P24 | `src/main/power/{macos-system-sleep-assertion,linux-lid-sleep-assertion}.ts`, `ssh/connection/ssh-host-sleep-hold.ts`, `ipc/ssh/ssh-host-sleep-reconnect.ts`, `hang-watchdog/hang-sleep-association.ts` | The machine stays awake while agents work; reconnects after sleep | — | Released when work ends | **Exists**: `crates/base/src/keepawake.rs`, `keepawake/battery.rs`, `clock.rs`, remote devices reconnect (`remote/devices/`) | Momo better | R | S |
| P25 | `src/main/memory/{host-malloc-tunables,host-malloc-tunables-claim}.ts` | Lower memory for Orca's Node host on Linux | `HOST_MALLOC_TUNABLES = 'glibc.malloc.mmap_threshold=16384'` | Opt-out env | **Not applicable**: Momo's core is Rust; omp is Bun | Only in Orca | R | S |
| P26 | `src/main/memory/hydrate-local-pty-registry.ts` | Rebuilds terminal ownership at boot so attribution is right before the first sample | `LOCAL_PTY_REGISTRY_BOOT_HYDRATION_DEADLINE_MS = 5_000`, git enumeration 4 at once | Deadline-bound | **Not needed**: tags are in each process's environment from its start | Momo better | R | S |

### 1c. Counts

| Rating | Storage | Resources | Total |
|---|---|---|---|
| Orca better | 9 (S1, S4, S5, S6, S8, S15, S17, S19, S24) | 8 (P3, P5, P7, P8, P10, P13, P18, P20) | **17** |
| Only in Orca | 10 (S2, S3, S9, S10, S11, S16, S20, S23, S25, S26) | 6 (P9, P11, P14, P21, P22, P25) | **16** |
| Equal | 5 (S7, S12, S13, S21, S22) | 6 (P4, P6, P12, P15, P17, P23) | **11** |
| Momo better | 2 (S14, S18) | 6 (P1, P2, P16, P19, P24, P26) | **8** |
| Rows | 26 | 26 | **52** |

Classes (a row can have several): **R 47**, **U 15**, **T 9**, **S 1** (S26, not ported).

Not ported at all (no Momo need, recorded so nothing is silently skipped): S14, S16 (until Preview has profiles or
extensions), S23, S26, P14 (until app-servers are pooled), P25, P26.

### 1d. Momo-only, kept as is

Orca has none of these; the port must not displace them: the low-disk notice (`disk/low_space.rs`, under 10 GiB, once a
day), regenerable build output and dependency drop of idle worktrees (`disk/regenerable.rs`, 273 captured scenarios),
saved worktrees with a private archive and restore (`disk/saved*.rs`), tool cache bounds (`disk/cache_policy.rs`), the
HTTP cache bound, session process tags and the launch sweep, the `memory short` record, agent processes at lower
priority (`sidecar/process.rs`, nice +10 / BELOW_NORMAL), the waste guards and the gh quota guard
(`.momo/rules/waste-guards.md`), keep-awake.

---

## 2. Safety table: everything that deletes or stops

Default column: what Orca ships, then what Momo ships today, then the plan. "Off" means nothing happens until the
user turns it on. Rule: the plan's column is never weaker than Orca's in any cell.

| # | What is deleted or stopped | Default (Orca / Momo now / plan) | Protections that block it (plan = union of both) | User sees before / after | Reversible |
|---|---|---|---|---|---|
| D1 | A workspace (linked worktree folder) by an automatic rule | Orca: its code at the pin defaults every rule off; its Auto cleanup screen marks "delete merged workspaces" Recommended. Momo now: **on** in packaged builds, landed worktrees and ones idle 14 days, after saving. Plan (owner's final O1, 1 Dec 2026): automatic cleanup **on**; **merged**, **unchanged** (Orca's: nothing ahead of the base, no modifications, `afterDays: 1`), **finished automation runs** and **released orchestration workers** enabled; only **inactive 30 days** off; Momo's idle-14-days removal ends. The first run after the upgrade only previews (removes nothing), and every workspace's activity counts from no earlier than the upgrade. The action is a real deletion: nothing is saved first (owner, 1 Dec 2026) | Main worktree; folder repo; pinned; project rule off; 60 min grace since last activity; active/visible workspace; running agent; running terminal; terminal liveness unknown; unsaved editor buffer; uncommitted files; unpushed commits (proved against remotes); ignored files such as `.env` when `keepWhen = any-local-files` (default); unknown git state or base; host disconnected (SSH, WSL distro stopped, paired device offline); half-done rebase or merge; git lock; a process working inside (and on Windows, where that cannot be read, keep); open tab on any device; repo `archive` script present; folder workspace sibling held; re-evaluated right before removal; never forced | Before: the rule's waiting countdown in the storage panel ("deletes in N days"). After: a run summary (removed, kept with cause, failed) in the panel and a `disk-care` log line | No: a real deletion, as Orca's (owner, 1 Dec 2026: "if it can be restored, it is not deleting"); an unmerged branch stays, a merged one goes |
| D2 | A workspace removed by hand (single or bulk) | Orca and plan: only on the user's click | All of D1's checks shown as the reason a row is kept; main, folder repo and disconnected host cannot be queued; dirty files, unpushed commits and unknown base need an explicit force consent; unreadable git status needs a one-shot consent for that attempt; a live agent asks to stop first | Before: a confirm naming what is at risk (files, commits, `.env`-style ignored files). After: the row leaves, "Saved to …" with Restore | Yes (save first, as D1), including the forced case |
| D3 | A merged branch after its workspace goes | Orca: merged branches deleted with the workspace, unmerged kept. Momo (after the review of 1 Dec 2026): as Orca, measured against the default branch, deleted only at the tip that was judged | Base, default, main-checkout and saved branches never | Nothing | No: a real deletion; an unmerged branch stays and keeps its commits |
| D4 | Build output and dependencies inside an idle worktree (Momo only) | Momo now: automatic, 3 days idle. Plan: unchanged, shown as its own rule in the policy UI (decision O1b) | Only entries the regenerable rule table proves a tool makes again; never tracked or untracked source; main checkout never; a process inside, an open tab, or Windows' unknown process folders keep it | Before: listed as "reclaimable" in the storage panel. After: freed bytes in the run summary | Regenerated by the project's own install/build |
| D5 | Chats and agent transcripts of a deleted workspace | Orca: **off** (`deleteOrcaChatsWithWorkspace = false`, `deleteAgentTranscriptsWithWorkspace = false`). Momo now: never. Plan: **off**, two separate switches | Setting on; the chat's last cwd is inside a folder that is gone; idle at least 60 min; re-checked right before each unlink; a session another device shows is kept; goes through Momo's tombstones (`sessions/deleted.rs`) so nothing restores it as a half-deleted tab; WSL paths parsed, a distro not reachable reads as unknown and keeps | Before: the switch's copy says "deleted for good". After: count in the run summary | **No** (Orca deletes for good). Plan option: move to a Momo trash folder for 30 days first (decision O2) |
| D6 | Codex rollout files | Orca: only through D5's switch. Plan: same, Codex only at first | Writer lock proof (no lock support ⇒ keep); forked parent kept; protected roots by identity; unfinished header grace 10 min; WSL root never read | As D5 | No (as D5) |
| D7 | Scratch folders and inline visuals of closed sessions | Orca and Momo: automatic. Plan: keep Momo's | Session gone or idle 3 days with no tab and no process carrying its tag; process list unknown ⇒ refuse; files a reply links kept | Freed bytes in Disk care's line | No, but only files no open session can show |
| D8 | Abandoned and unclaimed attachments | Orca: automatic (1 h abandoned parts, 7 days unclaimed). Plan: same | Unreadable store ⇒ nothing removed; pending bot uploads kept | Nothing (no user-made file) | No; never sent |
| D9 | Terminal history files of deleted sessions or gone worktrees | Orca: automatic. Plan: same | Newer than 5 min or newer than the live snapshot kept | Nothing | No (scrollback only) |
| D10 | Tool caches and the HTTP cache (Momo only) | Momo: automatic past bounds. Plan: unchanged | Never while a process that needs the cache runs; fixed lookup and clear commands only | Freed bytes | Re-downloaded |
| D11 | Old orchestration rows, run terminals of automations, backups and logs | Orca: automatic (24 h, keep 3 per automation, 5 backups). Plan: same | Unsettled runs, runs blocked on review, the newest N kept | Nothing | No (records only) |
| D12 | Temp files under app-owned prefixes | Orca: automatic. Plan: same | Exact name pattern and age floor (1 h) | Nothing | No (temp only) |
| D13 | One process (Stop in Resources) | Manual | The session's tag must match; never the omp (closing the tab ends it); stock's workers kept; pid + start time checked; protected pids 0, 1, 4; own processes never | Before: row with name, MB, age. After: row gone or "left" with reason | No |
| D14 | One chat's agent or one terminal (kill from the popover) | Orca: manual with confirm. Plan: same | Confirm dialog naming unsaved work; at most 4 terminations at once; tree ended by job object / process group, root by handle | Before: confirm. After: row gone; failure keeps last rows and says so | Chat: yes, the conversation resumes on next send. Terminal: no |
| D15 | Every session at once ("Kill all sessions…") | Orca: manual, confirm. Plan: same, desktop and phone only with confirm (decision O5) | Confirm with Orca's text; agents' conversations kept; inventory refreshed first (3 s budget) | Confirm, then a count of what ended | Chats resume; terminals do not |
| D16 | A workspace's terminals and chats ("Sleep workspace") | Orca: manual. Plan: manual | Each host stops only its own; lost contact ⇒ unconfirmed and the queue pauses; resume records written before stop | Row shows sleeping; wake by opening | Yes (resume) |
| D17 | An idle agent process (idle stop / hibernation) | Orca: **on, 30 min**. Momo now: **on, 15 min** quiet and hidden, plus a 6-resident-tab cap (2 min quiet) and the pressure tiers (5 min, 1 min critical), although the written rule says pressure only. Plan: Momo's engine and checks, a setting with Orca's choices; default per decision O3 | Owed work (turn, compaction, ask, draft, retry, continuation, sign-in, pending restart); shown in any window, split pane or device; a child process alive (job, daemon, MCP server, eval worker); stock `isSettled`; checked twice | Row shows asleep; first message waits for ready | Yes (resume on the session file / resume handle) |
| D18 | A finished worker's terminal (auto-release) | Orca and Momo: on, 2 min grace | Yields when the agent works again; a kept terminal never released | Worker card shows released | No (terminal), conversation kept |
| D19 | A hidden Preview page (Memory Saver, urgent discard) | Orca: **on, 4 h** awake hidden; urgent under critical pressure after 10 min hidden. Plan: per decision O4 | Edits, POST, audio, capture, devtools/debugger, picture-in-picture, PDF, notifications, background activity, observer, held; awake time only; at most 4 pending | Page reloads when shown, with a "freed to save memory" note | Yes (reload; form state can be lost, hence the edits/POST protections) |
| D20 | Leftover processes at launch (orphan sweeps) | Orca and Momo: automatic | Only processes proven ours (tag, pid ledger with start time); unreadable or reused identity ⇒ no kill | One log line | No |

---

## 3. Conflicts with what Momo already has

| # | Area | Decision | Reason |
|---|---|---|---|
| C1 | Disk care's automatic worktree removal (`src/main/disk/care.ts`) vs Orca's rules | **Merge**: Orca's policy model, evaluator, runner and Auto cleanup screen (last run's result, next run time, Run rules now); a real deletion as the action (owner, 1 Dec 2026; nothing saved first); the regenerable drop stays automatic as before; Momo's idle-14-days removal ends | Orca names each rule and its protections; nothing is saved first. Defaults are the owner's final O1 (every rule on but inactive 30 days), with a preview-only first run after the upgrade |
| C2 | `memory/hibernate.rs` + `idle-release.ts` vs Orca's chat idle stop | **Keep Momo's engine**, add Orca's setting (choices incl. Never) feeding `proactiveQuietMs`; retire `idle-release.ts`'s duplicate pick once the core method is always present | Momo's tiers and checks are stronger; Orca gives the user the control; today two pickers exist (core and TypeScript fallback) |
| C3 | Memory pressure thresholds (Momo 10 % / 5 % of RAM vs Orca's Chromium MiB levels) | **Keep Momo's** | One reading for idle release, the record and urgent discard; avoids two "memory short" answers |
| C4 | Collectors (`sys.rs` vs typeperf/CIM and the macOS helper) | **Keep Momo's** | Native, no PowerShell, measured 90 ms for 608 processes |
| C5 | Resources page (`ResourcesView.tsx`) vs Orca's status-bar popover | **Merge**: one row model and one row component; the status bar popover is the entry, the board tab shows the same component full height | Never two implementations |
| C6 | "Give back now" vs Orca's per-chat sleep | **Keep Momo's** rule (`canGiveBack`), Orca's words for the button where they are clearer | Same action |
| C7 | Scratch care vs Orca's chat-scratch sweep | **Keep Momo's** | Stronger checks (tags, process list) |
| C8 | Waste guards and gh guard | **Keep**; no overlap. New cleanup evidence that asks GitHub (Orca's PR backfill) goes through `gh/gate.rs` and its `QUOTA_FLOOR` | Background scans must not spend the shared GitHub quota |
| C9 | Tags vs Orca's PTY registry attribution | **Keep Momo's**, add Orca's workspace buckets on top | Tags survive re-parenting |
| C10 | `disk/sizes.rs` walker vs Orca's local scan | **Keep Momo's walker**, add Orca's top-level item model and its budgets | Momo's counts blocks and hard links correctly and reuses readings |
| C11 | Landing check (`git/branches.rs`) vs Orca's merge evidence | **Merge**: Momo's ancestry + content landing, plus Orca's merged-review evidence and the `--remotes` unpushed proof | Each catches cases the other misses |
| C12 | Process termination (`supervise.rs`, `procs.end`) vs `process-host` | **Keep Momo's** | Job objects beat taskkill on Windows |
| C13 | Session deletion (`sessions/deleted.rs`) vs Orca's chat-history sweep | **Merge**: the sweep deletes through Momo's tombstones | One deletion path, nothing comes back half-deleted |
| C14 | Saved worktrees vs `WORKSPACE_ARCHIVE_SUPPORTED = false` | **Keep Momo's restore only** (owner, 1 Dec 2026): what an earlier Momo saved stays restorable; nothing saves or archives as a step of a removal, so the inactive rule deletes as Orca's does while it cannot archive | A removal is a real deletion |
| C15 | `docs/perf/orca-parity-optimization.md` B1–B6 vs P13, P20 | **Merge**: that document stays the plan for B1–B6; this plan links to it and adds no second list | One plan per work item |
| C16 | Low-disk notice vs nothing in Orca | **Keep Momo's**; its notice links to the new storage panel | Momo better |

---

## 4. Waves

Each wave ships on its own in the real app; ordered by user value. All Rust work lands in `crates/core` as hub methods
(the same `Registry` shape as `disk.*` / `procs.*`), TypeScript stays a typed client, in line with Phase F (Node main
removal, `.momo/rules/native-rust.md`).

### Wave 1: see disk and memory per workspace and chat (read only)

- **Rust**
  - `disk/space.rs` (new): per worktree size, top-level items (48), reclaimable (regenerable bytes, main worktree 0),
    per-project summaries, Orca's budgets (100 000 entries, 64 MiB retained), statuses (`missing`, `permission-denied`,
    `unavailable`, `error`), snapshot `<userData>/disk-care/space.json`. Reuses `sizes.rs` readings and `WALK_THREADS`.
    Methods `disk.spaceScan {roots, cancelId}`, `disk.spaceCancel`, `disk.spaceSnapshot`; progress event
    `disk.spaceProgress`.
  - `disk/history_usage.rs` (new): size of each runtime's history: omp sessions, Direct API journals, Claude, Codex,
    Gemini, Antigravity histories, `<userData>/sessions/direct/`; method `disk.historyUsage`.
  - `procs/accounting.rs` extended: workspace buckets (session → worktree from the pool's cwd), app processes split
    (core, shell, WebView2/WKWebView), a 60-sample ring per workspace and per session fed by the existing 5 s memory
    watch sample (no new timer). Methods `procs.workspaceFootprints`, `memory.series`.
  - WSL: the scan runs inside the distro through the WSL host's core when one is registered; a remote device answers
    for its own disks over the existing channels.
- **UI**: status bar items "Memory" and "Storage" (desktop only, own lazy chunk next to `StatusBarSegments.tsx`); the
  memory popover (Orca's shape: summary, project › workspace › chat / terminal / app rows, 2 s poll while open) built
  from the one row component that also replaces `ResourcesView`'s body (C5); the storage panel (compact panel, treemap,
  breakdown list, table) read only. Phone and tablet: Settings › This computer gets the same two views, lazy.
- **Tests**: Rust `disk::space::tests` (budgets, statuses, top-level cut, snapshot round trip, cancel), Windows
  (reparse points, long paths, WSL UNC root refused locally and answered by the guest), macOS (APFS clones, a TCC-denied
  folder reads `permission-denied` without a prompt loop), Linux; `procs::accounting` buckets with captured process
  lists for Windows (launcher → conhost → omp shape) and macOS (`phys_footprint`); vitest for the popover and panel
  view models; `e2e/resources-popover.e2e.ts` with fake omps; a phone bundle check run.
- **Needs from others**: chat-card port (`momo/69-orca-chat-port`): the chat row's title and status chip, so a chat
  row looks the same in the popover and the sidebar. Right sidebar (`momo/72-right-sidebar-narrow`): nothing; if the
  owner wants the storage panel in the right sidebar instead of over the status bar (E1), it mounts there.

### Wave 2: safe manual actions

- **Rust**
  - `disk/cleanup/{evaluate,evidence}.rs` (new): Orca's evaluator (S6) with the union of protections (D1), candidate
    scan (S4) on top of `git/branches.rs`, `disk/facts.rs`, merged-review evidence through `gh/gate.rs`. Methods
    `disk.cleanupScan`, `disk.cleanupDismiss`.
  - (Superseded, section 12.) Manual removal goes through the one strict removal; nothing is saved first.
    unverified consent as request fields.
  - `pool` / `sidecar`: `pool.sleepWorkspace` (every tab of a worktree through `AgentAdapter::hibernate`, terminals
    ended with scrollback kept), `pool.wakeWorkspace`; `procs.endSession` (one chat's tree or one terminal's tree, at most
    4 at once), `procs.endAll` (Kill all sessions).
  - `git/prune_guard.rs` (S24) before any removal that runs `git worktree prune` on a repo with WSL and Windows entries.
- **UI**: storage panel selection, Remove (confirm listing what is at risk), Ignore / Stop ignoring, Restore link; per-row
  "why kept" card; popover kill with confirm; Sleep workspace in the sidebar row menu and the panel; Kill all sessions in
  the popover's menu; phone gets the same actions behind the same confirms.
- **Tests**: evaluator table tests ported from Orca's cases plus Momo's (open tab on another device, Windows unknown
  process folders ⇒ keep), `e2e` removal of a dirty worktree refused without consent and saved with it, restore round
  trip; Windows job-object end of a terminal tree; macOS process-group end; WSL worktree prune guard on `win-platform`;
  sleep/wake of each backend family (CLI, Direct API, omp).
- **Needs from others**: chat-card port: the "asleep" state and the resume affordance on the chat card.

### Wave 3: opt-in automatic rules

- **Rust**: `disk/cleanup/{policy,runner,history}.rs`: Orca's rules and per-project override, runner (2 min after
  start, hourly, 10 s settings debounce, re-check before each removal, never forced, archive script ⇒ keep), run
  history file; DiskCare's TypeScript orchestration moves here (C1), its steps become rules. `sessions/history_sweep.rs`
  for D5/D6 behind both switches. Idle-stop setting wired into `memory.hibernateConfigure`. Preview Memory Saver in the
  shell that hosts Preview (today `src/main/preview/host.ts`, later the Tauri shell): idle episodes on the awake clock,
  protections, urgent discard on the existing memory sample.
- **UI / text**: Settings › Projects & launch (rules, per project), Agent behavior (idle stop), Other settings (Preview
  Memory Saver hours); the storage panel shows each rule's countdown and the last run.
- **Tests**: runner with a fake clock (startup, hourly, debounce, abort), migration of today's DiskCare prefs and state,
  history sweep with a gone folder on Windows, WSL and macOS paths, Codex writer-lock fixtures, Memory Saver protection
  matrix, urgent discard under a test memory file (`MOMO_TEST_MEMORY`).
- **Needs from others**: none.

### Wave 4: retention hygiene and bounded memory

- Attachment sweeps (S17), terminal history GC (S19), state backups (S20), app temp sweeps (S22), artifact record cap
  (S15), uninstall cleanup (S25), PTY descendant retirement (S18 → P18), and B4–B6 of the perf plan (P20). Each one is
  a small Rust module with its own tests; no new UI beyond lines in the storage panel's "App data" row.

---

## 5. Risks

- **Scan and sample cost.** Scans run in the core on blocking workers with the shared `WALK_THREADS = 4`, never in a
  renderer; budgets per worktree as Orca's; readings reused from `sizes.json`, so a repeat scan walks only changed
  folders; a full scan only when the panel opens with a snapshot older than a day, or with the daily Disk care run.
  Memory adds no timer: buckets and series ride the existing 5 s sample; the popover polls 2 s only while open. Budget
  to hold: a Disk care run already measured on this machine (record the scan's wall time and the core's CPU in the
  wave's PR); the popover's read under 150 ms on Windows with 600 processes (today's `procs.list` is 90 ms median).
- **Phone first paint.** `scripts/check-main-bundle.ts` caps the first screen at `WEB_FIRST_SCREEN_JS_BYTES =
  2_260_334` B. The status bar never draws on a phone; every view here (popover, panel, treemap, settings rows) is a
  `lazyChunk`, preloaded only on the desktop's idle; no treemap library (Orca draws its own; so will Momo). The service
  worker's precache excludes lazy chunks already; bump its cache version if a cached static asset changes.
- **macOS permissions.** Walking a worktree under Desktop, Documents or Downloads can raise a TCC prompt; scan only
  known worktree roots, read `permission-denied` as a status, and reuse the shell's folder-prompt watcher
  (`folder_prompts.rs`) so one denied folder never prompts in a loop. Process folders come from the kernel
  (`proc_listallpids`, `PROC_PIDVNODEPATHINFO`), not `lsof`: without a UTF-8 locale (an app started from Finder)
  `lsof` wrote a Korean or emoji folder name as `\xNN` escapes, so "a process is inside" missed such a workspace
  (fixed 1 Dec 2026, `disk::facts` test).
- **Windows permissions.** Elevated or other users' processes are unreadable (406 of 624 readable in the measurement):
  never a target, shown as "other". Process folders cannot be read on Windows, so every rule that needs "no process
  inside" keeps the worktree there (today's rule), unless a session tag proves the process belongs to a closed session.
- **WSL.** Walking `\\wsl$` from Windows is slow and can wake a stopped distro: scans and removals of a WSL worktree go
  through the WSL host's core; a stopped or unregistered distro is "host disconnected" (never removable, D1); the prune
  guard (S24) protects both sides' worktree metadata.
- **Remote devices.** Each device measures and acts on its own disk and processes; the viewer only asks. An offline
  device's rows show the last snapshot with its age and cannot be removed or killed. Automatic rules run only on the
  computer that owns the workspace, never from the phone or a viewer.
- **Three runtimes.** Idle stop and sleep go through `AgentAdapter::hibernate` for CLI, Direct API and omp; wiring it
  for all of them is the open item of `docs/architecture/multi-agent-runtime.md` and a prerequisite of Wave 2's sleep.
- **Data loss through a wrong evaluator.** All deleting rules are off by default except those Momo already runs, every
  removal is re-checked right before it runs, and the removal is a real deletion (owner, 1 Dec 2026).

---

## 6. Third-party notice plan (`scripts/generate-third-party-notices.ts`)

One new section per wave, in the style of the chat components' section on `momo/69-orca-notice-credits` (Orca URL,
Copyright (c) 2026 Lovecast Inc., commit `d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f`, "with changes", each Momo file ←
Orca file, then `MIT_TEXT`), and `THIRD_PARTY_NOTICES.txt` regenerated in the same commit. Constants and copy count as
adapted; a Momo file written only from the behaviour description still names its Orca source.

- **Wave 1**: `crates/base/src/disk/space.rs` ← `src/shared/workspace-disk-space/*` and
  `src/main/workspaces/space-analysis/*`; `disk/history_usage.rs` ← `src/main/codex/history/disk-usage/*`;
  `procs/accounting.rs` workspace buckets and series ← `src/main/memory/{workspace-memory-series,memory-snapshot-buckets}.ts`;
  the popover and panel components ← `status-bar/resources/**`, `status-bar/workspace-storage/{overview,table}/**`;
  English strings ← Orca's `en.json` keys used.
- **Wave 2**: `disk/cleanup/{evaluate,evidence}.rs` ← `src/shared/workspace-cleanup/workspace-cleanup{,-evaluation}.ts`,
  `src/main/ipc/workspace-cleanup/*`; `git/prune_guard.rs` ← `src/main/git/worktrees/removal/worktree-prune-guard.ts`;
  sleep workspace ← `src/main/runtime/workspaces/sleep/*`; kill dialog and Kill all ← `resource-usage-kill-dialog.tsx`,
  `project-terminal-stop.ts`.
- **Wave 3**: `disk/cleanup/{policy,runner,history}.rs` ← `workspace-cleanup-policy.ts`,
  `src/main/workspaces/cleanup/*`; `sessions/history_sweep.rs` ← `src/main/workspaces/cleanup/chat-history/*`,
  `src/main/codex/history/cleanup/*`; Memory Saver ← `src/main/browser/guest-lifecycle/browser-page-*`,
  `src/shared/browser/guest-lifecycle/{browser-memory-saver,browser-guest-discard-protection}.ts`; idle stop choices ←
  `native-chat-idle-stop.ts`.
- **Wave 4**: each sweep's module ← its Orca file in S15, S17–S22, S25, P18, P20.

Coordinate with `momo/69-orca-notice-credits`: append separate blocks so the two branches do not edit the same lines.

---

## 7. Open decisions

### Owner (deleting user data, defaults, cost, accounts); most important first

1. **O1. Disk care's automatic worktree removal.** Decided (owner's final answer, 1 Dec 2026; see section 8): automatic
   cleanup on, every rule enabled but "inactive for 30 days".
2. **O2. Deleting chats and transcripts with a deleted workspace.** Orca: two switches, both off, deletion for good.
   Recommendation: same switches, off; when on, move to a 30-day trash folder instead of deleting for good; include omp
   sessions, Direct API journals and provider CLI transcripts (Codex first, the others only where a writer-lock proof
   exists).
3. **O3. Idle agents stop while memory is fine.** The written rule (control-tools › Memory and idle release, the
   owner's earlier order) is "only while memory is short"; the shipped core engine already stops a quiet hidden tab after
   15 minutes and keeps at most 6 resident, whatever memory reads; Orca stops an idle chat after 30 minutes by default.
   The code and the rule disagree today, so one of them changes either way. Recommendation: one setting with Orca's
   choices (15, 30, 60, 120, 240, 480, 1440 min, Never) feeding `proactiveQuietMs`, default **30 min** (Orca's), the
   6-tab cap kept as the pressure-free backstop, and the rule text updated; or **Never** if the owner keeps the earlier
   order, in which case the proactive window and the cap are switched off in code.
4. **O4. Preview Memory Saver default.** Orca: on, 4 awake hours. Recommendation: on, 4 h (a freed page reloads; edits,
   forms, audio and capture protect a page).
5. **O5. Destructive manual actions from the phone** (remove workspace, kill, Kill all). Recommendation: allowed with
   the same confirms; automatic runs never start from a phone.
6. No new cost and no accounts are involved; nothing here needs an Orca-operated service (S26 is not ported).

### Engineering (coordinator)

1. **E1.** Where the storage panel lives on the desktop: over the status bar (Orca) or as a right-sidebar panel
   (`momo/72-right-sidebar-narrow`). Recommendation: status bar popover/panel first; the same component can mount in the
   right sidebar later.
2. **E2.** Move DiskCare's TypeScript orchestration (`src/main/disk/care.ts`, `scratch.ts`) into the core in Wave 3
   rather than wiring Orca's runner in TypeScript. Recommendation: yes (Phase F).
3. **E3.** Wire `AgentAdapter::hibernate` for every backend before Wave 2's Sleep workspace (open item in
   `docs/architecture/multi-agent-runtime.md`).
4. **E4.** WSL scans through the guest core vs `du` in the distro. Recommendation: guest core (same walker, same
   budgets), `du` only as a fallback for an older guest.
5. **E5.** Series storage: in-memory ring only (Orca), nothing persisted. Recommendation: yes.
6. **E6.** Method names (`disk.space*`, `disk.cleanup*`, `procs.workspaceFootprints`, `memory.series`,
   `pool.sleepWorkspace`) and where `space.json` lives (`<userData>/disk-care/`).
7. **E7.** Bring B4–B6 of the perf plan into Wave 4 or keep them on their own track. Recommendation: own track, linked.

---

## 8. Decisions (1 Dec 2026) and Wave 1 as built

### Decisions

- **Engineering**: E1 status bar (one body, `resources/ResourcesPopover.tsx`, that a right-sidebar panel can mount
  later), E2 Disk care's orchestration moves into the core in Wave 3, E3 `AgentAdapter::hibernate` for every backend
  before Wave 2's Sleep workspace, E4 WSL through the guest (see the finding below), E5 in-memory ring only, E6 the
  names and `<userData>/disk-care/space.json` as proposed, E7 perf-plan B4–B6 stay on their own track.
- **Owner**:
  - O1 (owner's final answer, 1 Dec 2026; replaces both earlier answers): automatic cleanup is **on** by default,
    with these rules **enabled**: delete **merged** workspaces, delete **unchanged** workspaces, delete **finished
    automation-run** workspaces, delete **released orchestration-worker** workspaces. Only delete **inactive**
    workspaces (no activity for 30 days) is **off**. The settings screen mirrors Orca's Auto cleanup (each rule, the last
    run's result, the next run time, **Run rules now**). A merged branch is deleted with its workspace; an unmerged
    branch is kept. Unchanged from before: every protection blocks a removal (running agent or terminal, unsaved editor
    changes, uncommitted or unpushed work, ignored files while keep-ignored is on, unknown git state, disconnected host,
    pin, main worktree, the 60-minute grace), every removal is a real deletion with nothing saved first (owner, 1 Dec 2026, replacing "save-then-remove"), the
    build-output drop stays automatic, chat and transcript deletion stays off, Momo's old idle-14-days removal ends.
  - Rule definitions, Orca's exactly (`src/shared/workspace-cleanup/workspace-cleanup.ts`,
    `workspace-cleanup-evaluation.ts` at d75eb51c): **merged** = a merged review contains HEAD, or HEAD is in the
    base branch (by ancestry, or by content after a squash or rebase) and the review exists or HEAD had commits of its
    own; **unchanged** = not merged and no commit ahead of the base, matched once `afterDays` (default **1**) have
    passed since the workspace's last activity; a modified one is never removed (`dirty-files` blocks it);
    **finished automation run** = the run that created it ended and its automation released the run's terminal;
    **released orchestration worker** = its worker was released and its work landed. Every match then passes the 60-minute
    grace (`WORKSPACE_CLEANUP_RULE_GRACE_MS`) and every protection, re-read right before the removal.
  - Two strict points for Wave 3 (the owner's): (1) **the upgrade never surprises**: the first automatic run after the
    upgrade is a preview that removes nothing and lists what the rules would remove (in the Auto cleanup screen and as
    one notice); removal starts only on a later run, and each workspace's last activity is taken as no earlier than the
    upgrade time, so the grace and `afterDays` count from the upgrade. (2) **a workspace just made is safe**: its
    creation counts as activity (the worktree's creation time, its reflog, its files and its sessions), so a new,
    untouched workspace is kept by the grace and then by `afterDays: 1`; an open tab or a live session in it blocks
    anyway. Tests: the preview-only first run, the upgrade-time floor, a worktree created a minute ago and one created
    23 hours ago both kept by the unchanged rule.
  - O2: chat and transcript deletion stays **off**; when a person turns it on, deleted items go to a **30-day trash**,
    never straight to permanent deletion. Wave 3.
  - O3: a quiet hidden tab stops after **30 minutes** by default (Orca's default), changeable with Orca's choices
    including Never; the 6-tab cap stays as the pressure-free backstop; `.momo/rules/control-tools.md` › Memory and idle
    release is rewritten to match. Wave 3 (the idle-stop setting).
  - O4: Preview Memory Saver **on at 4 hours** with all of Orca's protections. Wave 3.
  - O5: destructive manual actions from the phone only behind the same confirms; automatic runs never start from a
    phone. Wave 2 and 3.

### Wave 1 as built (read only)

- Core: `disk.spaceScan`, `disk.spaceSnapshot` (`disk/space.rs`), `disk.historyUsage` (`disk/history_usage.rs`),
  `procs.workspaceFootprints` (`procs/workspaces.rs`), `memory.series` (`memory/series.rs`). No new page channel: the
  existing read-only `resources:read` takes a view (`"workspaces"`, `{ space: true, scan }`), because two new channels
  and their API methods added 283 bytes to the phone's first screen (2,259,392 → 2,259,675) and the view argument adds
  none of that. Main: `src/main/resource-usage.ts`, `DiskCare.spaceTargets()`,
  `SessionProcesses.liveMeta()`. UI: the status bar's Resources item and its popover (Memory and Storage tabs, its own
  chunk loaded on the first open); `ResourcesView` and the popover draw the same `resources/ResourceRow.tsx`.
- Differences from section 4, decided while building:
  - **WSL has no guest core.** A WSL distribution runs bun scripts behind the hardened operation script
    (`sidecar/wsl_transport/command.rs`), not momo-core, so "through the guest core" (E4) has nothing to go through
    yet. A worktree under `\wsl$\…` or `\wsl.localhost\…` is measured by `wsl.exe --distribution <name> --exec
    /usr/bin/du -k -a -d 1 -- <path>` (no shell, nothing interpolated, 120 s, 16 MiB), and only while that
    distribution already runs (`wsl.exe --list --running --quiet`); a stopped one reads `unavailable` and is never
    started. A guest core, if one comes, replaces this.
  - `reclaimableBytes` is Orca's: what removing a linked worktree frees (its size; 0 for a main checkout or a plain
    folder). The regenerable share needs git per worktree and arrives with Wave 2's evidence scan.
  - No `disk.spaceCancel` and no progress event: a core request is already cancelled by its `cancel` frame, and the
    page polls `resources:space` every 2 s while a measurement runs (one at a time, `ResourceUsageService`).
  - The series gets a point on each `procs.workspaceFootprints` read (what the popover asks every 2 s while open, as
    Orca's snapshot does), not from the 5 s memory watch: reading every process's environment every 5 s would add a
    cost the watch avoids. Readings closer than 1 s keep one point; at most 512 keys.
  - The phone has no status bar; in Wave 1 it keeps All sessions › Resources (now on the shared row). A phone view of
    Storage waits for Wave 2's actions, which need its confirms anyway.
  - Orca's sortable table is a list sorted by size under each project; the treemap and the three totals sit above it.
- Measured on the owner's Windows desktop (1 Dec 2026, another worker's Rust build running beside it), release
  `momo-core`: the 46.4 GB desktop checkout of Momo in 9.5 s cold and 7.5 s warm, this 9.1 GB worktree (its
  `node_modules` and Rust `target`) in about 4.5 s, the core's peak working set 13.4 MB (9.7 MB idle);
  `procs.workspaceFootprints` 13 ms. WSL: `/etc` of a running Ubuntu in 200 ms through `du`; the stopped distribution
  read `unavailable` and stayed stopped. The phone's first screen: 2,259,454 bytes against the base's 2,259,392
  (62 bytes: the two shared lazy chunks' names in the entry's preload map), budget unchanged at 2,260,334.
- Screenshots (headless dev harness, Windows chrome, light and dark): `docs/design/resources-wave1-before-*.png`
  (the status bar before), `resources-wave1-after-memory-*.png`, `resources-wave1-after-storage-*.png`.
- Collectors: the Windows path (Toolhelp32, working set, environment tags) is pinned by the live test
  `procs::workspaces::tests::the_collector_of_this_machine_finds_a_tagged_process_and_the_app`, which runs on every
  OS; macOS's footprint is pinned by `procs::workspaces::tests::macos_counts_the_footprint_of_the_apps_processes`
  (macOS CI only); the hard-link and symlink walk test runs on POSIX only.

---

## 9. Wave 2 as built (safe manual actions)

- **E3 first** (`7b8f642`): `pool.memoryTabs` now names each tab's backend, whether it can hibernate
  (`BackendId::capabilities().idle_hibernation`) and its resume handle, so the core engine sleeps a Direct API tab (no
  process of its own) and never tries a generic terminal; `releaseIdle` of another backend's tab no longer asks omp's
  `get_state` and goes through the lane's `AgentAdapter::hibernate`; Give back now takes a processless Direct API tab.
  Sleep then wake is pinned for omp, Claude Code, Codex, Antigravity and a Direct API (`sidecar-pool.test.ts`).
- **Core**: `disk.cleanupScan` (`disk/cleanup.rs`), `pool.sleepWorkspace` (one `try_sleep` shared with
  `releaseIdle`), `procs.endSession` / `procs.endAll` (`procs/leftovers.rs`), the prune guard (`git/prune_guard.rs`,
  around every `git worktree prune`: the two in `git/worktree.rs` and the land check's). Channel `resources:act`
  (agent risk `never`); the scan rides `resources:read` with `{ cleanup: true }`.
- **Main** (superseded by sections 10 and 12): `DiskCare.removeWorkspace` is a real deletion through the one strict removal.
  removal claim, and once more right before the folder goes), `ResourceUsageService.cleanup` / `act`, and the facts
  only main has: live sessions and the tabs whose terminals run, open tabs of every device, sessions used in the last
  hour (the session index), pins (pinned project folders and pinned sessions' folders). The window adds the tabs it
  shows and the folder of an unsaved editor. Ignore / Suggest again is kept in `<userData>/disk-care/dismissed.json`.
- **Not in this wave**: chat and transcript deletion; anything automatic; a phone surface (the actions are on the
  desktop status bar; the channel itself needs a confirm in whichever page calls it).

### Safety table as implemented

| Action | Confirm says | What blocks it | Restore |
|---|---|---|---|
| Delete a workspace (Storage › Clean up › Delete…) | "Delete {name}? This deletes the folder {path} ({size}) for good. It can't be brought back." and which branch is kept (sections 10 and 12) | As section 12 | The branch when unmerged | No |
| Sleep workspace (Memory › workspace › Sleep…) | "Put {name} to sleep? Its quiet chats stop their agent and keep their conversation; each wakes when you open it. Chats that are working, shown or can't sleep stay awake. Terminals keep running." | Per tab, the idle release's checks: shown, working, asked, a draft, a retry, unsettled (omp), a backend that cannot sleep (generic terminal); each kept tab is named with its reason | Wakes on its session (omp) or resume handle (other backends) when opened or messaged |
| End a chat's processes (Memory › chat › End processes…) | "End what {chat} started? Ends {name (pid), …}. The chat itself keeps running; nothing else is touched." | Only a live session the person picked; its omp (and its launcher's runtime and console host on Windows) is kept; processes by id and start | None (processes) |
| End what closed sessions left (Memory › Closed sessions › End…) | "End what closed sessions left running? Ends {name (pid), …}. No open session holds them. Open chats, Momo itself and other programs are not touched." | Only tags no live session holds; never untagged processes, the app's own (a tag it runs under is refused as `own`), or another user's (their environment cannot be read) | None (processes) |
| `git worktree prune` (wherever Momo runs it) | none (no person's action) | The other system's (Windows/WSL) admin entries are locked for the prune; a person's own lock is never touched | Nothing is lost |

### Screenshots (headless harness, Windows chrome, light and dark)

- Before: `docs/design/resources-wave1-after-storage-*.png` and `resources-wave1-after-memory-*.png` (no Clean up, no
  actions).
- After: `docs/design/resources-wave2-cleanup-*.png` (the list, with the blocked-by-protection rows),
  `resources-wave2-remove-*.png` (Remove's confirm), `resources-wave2-sleep-*.png`, `resources-wave2-end-*.png`.

## 10. Real deletion and Wave 3 as built (1 Dec 2026)

### The owner's decision

A removal is a real deletion, like Orca's ("if it can be restored, it is not deleting"). Neither the automatic rules
nor the person's Delete saves a copy, a `momo/saved/…` branch or a private archive first. A merged branch goes with its
workspace; an unmerged branch stays. What stops a deletion is a protection, never a copy. Momo's save and restore stay
only as the restore of what an earlier Momo saved; nothing on disk an earlier Momo saved (branches, archives, records)
is deleted by a cleanup. This replaces section 9's "save then remove" and the D1/C1/C14 rows above.

### Safety table as implemented

| Deletes | Who starts it | Kept by | What is kept | Code |
|---|---|---|---|---|
| A workspace (linked worktree folder), automatic | The rules (2 min after start, hourly, 10 s after a settings change, Run rules now; never from a phone's page) | Main worktree, folder repo, project off, no rule on, pinned, no rule matched, `afterDays` waiting, 60 min grace since the last activity (floored at the upgrade), active workspace, live agent, running terminal, unknown terminal liveness, unsaved editor, uncommitted files, unpushed commits (against remotes), ignored files while `keepWhen` is `any-local-files` (Orca's default and Momo's), unknown base or git status, host down; Momo's open tab, process inside, half-done git operation, git lock. Re-read for that one workspace right before it goes; never forced; `git status` must be empty right before the rename | An unmerged branch; base branches, the main checkout's branch and `momo/saved/…`/`omp/saved/…` branches always | `disk/rules.rs`, `disk/removal.rs`, `src/main/disk/cleanup-runner.ts` |
| A workspace, by hand (Resources › Storage › Clean up › Delete…) | The person, behind a confirm that says the folder is deleted for good, names it with its size and says which branch is kept | Never past `BLOCKS_MANUAL_REMOVAL` (main worktree, folder repo, host down, live agent, running terminal, unknown terminal liveness, active workspace, unsaved editor, open tab, process inside, half-done operation, git lock); past `NEEDS_FORCE_APPROVAL` (uncommitted files, unpushed commits, ignored files, unknown base, git status error) only after a second confirm naming that work ("Delete anyway"), then forced. Pinned, used in the last hour and dismissed do not keep it from the person | Same branch rule | `src/shared/cleanup-blocker-sets.ts`, `resource-usage.ts` `#remove`, `CleanupSection.tsx` |
| A crash in the middle | — | git removes the folder (`git worktree remove`); no ledger finishes anything by name later (section 12) | A crash during git's own removal can leave a partly emptied worktree git still lists | `disk/removal.rs` |
| Build output of idle worktrees, caches, scratch | Disk care, as before | As before | As before | `src/main/disk/care.ts` |

**Manual removal when a protection applies, matched to Orca** (`src/shared/workspace-cleanup/workspace-cleanup.ts`
`canQueueWorkspaceCleanupCandidate` and `needsWorkspaceCleanupRemovalApproval`,
`src/renderer/src/store/slices/workspace-cleanup/workspace-cleanup-removal-targets.ts` at d75eb51c): Orca refuses to
queue the main worktree, a folder repo and a disconnected host, and asks a force approval for dirty files, unpushed
commits, an unknown base and ignored files (and one-shot consent for an unreadable status). Momo does the same, and is
stricter for what is running or open: Orca lets the person stop a live agent from its review and hands focus off an
active workspace; Momo blocks those and Momo's own four until they end.

### Wave 3 as built

- **Rules and policy** (`crates/base/src/disk/rules.rs`, contract `src/shared/auto-cleanup.ts`): Orca's
  `WorkspaceCleanupRules` and `evaluateWorkspaceCleanup` in Orca's order; defaults are the owner's O1 (merged,
  unchanged with `afterDays` 1, finished automation runs and released orchestration workers on; inactive 30 days off;
  `keepWhen: any-local-files`); days rounded and clamped to 1..3650; each field repaired on its own; a project is the
  global rules, `off` or `custom`. Momo has no archive action: the inactive rule deletes (Orca picks delete too while
  `WORKSPACE_ARCHIVE_SUPPORTED` is false). Momo's mapping of Orca's facts: merged and unchanged from git (landing by
  ancestry or content); a finished automation run is a routine run that recorded its worktree and ended
  (`ScheduleRun.worktree`, status not `running`); a released orchestration worker is the worktree of an agent child
  this computer closed (`agentClosedChildren`) whose HEAD landed. Last activity is the newest of the HEAD commit, the
  worktree's git dir (made with it), its HEAD, index and reflog, the folder, and the sessions in it, floored at the
  upgrade.
- **State** (`<userData>/disk-care/cleanup.json`, the core's): rules, overrides, `upgradeAt` (set when the file is
  first made), the preview gate (`previewSeen`) and the newest 20 runs of at most 200 rows. An unreadable file is an
  error, never a reset that would reopen the gate or forget the switches.
- **Runner** (`src/main/disk/cleanup-runner.ts`): Orca's schedule; finishes pending removals, plans
  (`disk.cleanupPlan` = the cleanup scan plus the rules), and removes each match through `DiskCare.removeWorkspace`
  (repository lock, removal claim, the plan read again for that one workspace, never forced). The timer and the facts
  only main has (open tabs, live sessions, pins, session activity, routine runs, closed children) stay in main; the
  decisions, state and removal are the core's. Disk care's own landed sweep (archive first) and idle-14-days
  save-then-remove are gone; Disk care keeps its regenerable drop, caches, scratch and HTTP cache.
- **Upgrade**: until the person has seen the first preview (the Automatic cleanup section shows it and marks it seen),
  every run lists `would-remove` rows and removes nothing; one notification per launch when that list is not empty.
- **Settings › Updates & about › This computer › Automatic cleanup** (`AutoCleanupSection.tsx`, after Orca's
  `workspace-cleanup-automatic-section.tsx` and `workspace-cleanup-rule-rows.tsx`): On/Off, the last run's result
  and the next run, Run rules now, the preview list, switches for merged (Recommended), unchanged and inactive (with
  its days), Advanced with finished automation runs, released workers, Keep workspaces with ignored files and each
  project's override (these rules, off, its own rules), and "Merged branches are deleted with their workspace.
  Unmerged branches are kept."
- **O3 idle stop**: Settings › Agent behavior › Smart automation › Stop idle agents after (default 30 min, Orca's
  choices 15/30/60/120/240/480/1440 min and Never), sent to the core's hibernation engine at start, on change and after
  a core restart; the 6-tab cap stays.
- **O4 Preview Memory Saver**: on, 4 awake hours (1..168), Orca's protections (`src/main/preview/memory-saver.ts`);
  limits: only the current address comes back, WebAudio is not seen, capture and notification protections never fire
  because Preview refuses those permissions.
- Not done here: chat and transcript deletion (stays out, O2); an archive action; Orca's folder-workspace siblings
  (Momo has no multi-repository folder workspaces); search entries for the new settings rows (they need the agent
  catalog's rows first).

### Screenshots (headless dev harness, Windows chrome, light and dark)

- Before: `docs/design/resources-wave3-settings-before-*.png` (This computer with the Disk row only, at 92f6473);
  the old Remove confirm is `resources-wave2-remove-*.png`.
- After: `resources-wave3-settings-preview-*.png` (the first run after the update: nothing deleted, the list it would
  delete), `resources-wave3-settings-after-*.png` (after a run: what it deleted and the next run),
  `resources-wave3-delete-*.png` (Delete's confirm: deleted for good, the branch kept or deleted) and
  `resources-wave3-delete-force-*.png` (the second confirm, "Delete anyway", naming the work lost).

## 11. Wave 4 as built (retention hygiene, 1 Dec 2026)

The owner's rule holds here too: what is thrown away is deleted for real; nothing is saved, archived or backed up on
the way, and no step adds a copy.

- **Terminal history GC (S19)**: Disk care's run removes saved terminal scrollback of sessions the session index no
  longer lists (a deleted session's), each file at least 5 minutes old (Orca's `GC_MIN_AGE_MS`), and any file not
  saved for 30 days (`terminalHistory.sweep`, `termhistory.rs`). The index's live list plus live tabs' sessions are
  kept; an index that cannot be read keeps everything but the 30-day rule. Scrollback can hold secrets, so it goes
  for good.
- **Momo's temp leftovers (S22, with S15)**: `disk.sweepTemp` (`disk/temp_sweep.rs`) removes from the system's temp
  folder only the names Momo makes: a session dump's private folder (`momo-archive-<32 hex>`, its durable receipt
  inside; an hour old) and an isolated setup command's log (`momo-isolated-<uuid>.log`; a day without a write). Never
  through a link, a file under a folder's name or the reverse is left alone. Momo has no share-record table like
  Orca's S15; the dump receipts it does keep are these folders, now bounded by age.
- **Not done, and why**:
  - S20 (rotated backups of the app state): it adds copies, which the owner's rule turns against; prefs stay written
    atomically with the core's one recovery copy for a file that no longer parses. An owner decision if wanted.
  - S17 (unclaimed attachments): phone uploads already go 24 hours after arriving (`web/uploads.rs`); a composer
    draft's pictures belong to drafts only the renderer's storage knows, so an age rule could delete a live draft's
    picture. Left until the drafts' list reaches the core.
  - S25 (uninstall cleanup): needs per-platform installer hooks and an owner decision on what of a person's data an
    uninstall removes.
  - P18 (a closed terminal's background jobs): the terminals worker is stock's; it needs its own wave (M).
  - P20 (bounded live streams, perf plan B4–B6): kept on its own track (E7).
- Tests: Rust `termhistory::tests::a_sweep_removes_gone_sessions_files_and_stale_ones_and_keeps_live_and_young_ones`,
  `disk::temp_sweep::tests` (names, age floors, links and kinds); `disk-care.test.ts` "removes the terminal history of
  a session that no longer exists, and keeps a live session's".

## 12. After the review of 1 Dec 2026 (REQUEST_CHANGES, P0 28 / P1 6 / P2 4)

The review found that the new removal path re-derived its own checks and dropped ones that already existed. It was
rebuilt on nine principles, and every row is closed by that structure (the table is in the worker report):

1. **One strict removal** (`disk/removal.rs`): every path that deletes a worktree goes through it; it reuses
   `git/worktree.rs` (`registered_linked`, `removal_risk`, `hidden_changes`) and lets git remove the folder
   (`git worktree remove`). An unknown fact keeps the workspace.
2. **Orca's evaluator, ported** (`disk/cleanup.rs` `merge_evidence`, `default_base`): merged and unchanged against the
   repository's default branch. Differences that remain are listed below.
3. **Identity pinned between check and act** (`Identity`, `Approval`): the decision carries path, git dir, HEAD,
   branch and tip, and the second confirm's exact work; anything different keeps it (rules) or asks again (Delete).
4. **No crash recovery by name**: the ledger and the rename are gone.
5. **Saved refs and records** are never touched on any path (`SAVED_PREFIXES` in the removal and in `delete_at`).
6. **The archive hook and Momo's protections** on every path: the rules keep a workspace whose repository has
   `.momo/worktree-archive` (Orca `removal-step.ts:49`); a person's Delete runs it and its refusal keeps it.
7. **The screen is what runs**: Off stops everything, project overrides keyed by the repository's main checkout,
   a paired phone's page can neither change nor run the rules nor acknowledge the preview.
8. **The Wave 4 sweeps** keep whatever a live, restorable or held session could need; age alone never removes; an
   unreadable index keeps everything; both wait for the preview to have been seen.
9. **Recent use anywhere inside the folder** keeps it; no workspace counts as a released worker's until Momo records
   which worktree a worker created.

Remaining differences from Orca's evaluator:
- No pull request review: Orca's `mergedReview.containsHead` is never there, so a branch merged by a review but not
  by content into the default branch is not "merged" in Momo (kept).
- The base is the repository's default branch only; Orca first tries the worktree's own and the repository's
  configured base ref (`worktree.baseRef`, `repo.worktreeBaseRef`), which Momo does not record.
- No coordinator branch (Orca's `headInCoordinatorBranch` for orchestration workers), and no worker provenance: the
  orchestration-worker rule matches nothing yet.
- Automation runs are matched by the run's recorded worktree path and its end; Orca also checks the run's host
  provenance and that its terminal was released, so a path reused by another workspace is not told apart.
- Momo keeps more: process-unknown (Windows), sessions-unknown, submodules, saved refs, ignored regenerable files and
  files git is told not to check; Orca deletes past some of these.
- No folder workspaces (multi-repository), so Orca's sibling rule has no counterpart.

What the macOS take-over closed (same day, after `fa2049e`):
- **The window before git (row 13)**: the removal seals what it judged. Every file git would delete that no commit holds
  (tracked changes, untracked files, ignored files unless `keepWhen: uncommitted`, files git is told not to check),
  each with its size and time, is read before the judging and again, with the identity, as the last step before
  `git worktree remove`. A difference keeps it: an ignored file written, a file saved after Delete anyway's confirm, a
  commit on a detached HEAD. The window left is git's own start-up; git re-checks tracked and untracked files itself
  when unforced. A commit on a branch in that last window stays on the branch, which is deleted only at the decided tip.
- **No recursive delete of a workspace (row 34)**: the last use was Windows' clean-up after git dropped a worktree but
  could not delete its folder; it now removes that folder only when empty (`remove_dir`). The other `tree::remove`
  callers are not workspace folders: caches, session scratch folders, a seed's own links, an archive folder after its
  explicit restore, and Disk care's drop of regenerable build output inside idle worktrees (unchanged from before this
  port).
- **Tests for rows 26, 27 and 35**: the settings section's 15-second re-read (`AutoCleanupSection.test.tsx`), the
  storage panel listing a locked worktree the removal list never offers (`worktree-orphans.test.ts`), and a terminal
  record whose write waits for disk space kept by the sweep (`termhistory` test). The row 27 test found that the fix
  had never worked: `git.orphanCandidates` read `include_locked` while main sends `includeLocked`, so a locked
  worktree was still left out of the panel; the parameter now takes main's name.
- **git's own maintenance prunes too**: `git maintenance run --auto` (started in the background by `git commit`,
  `fetch` and others) has a `worktree-prune` task that runs `git worktree prune` outside the prune guard, so a
  Windows/WSL-shared repository can still lose the other system's worktree entry that way. It is git's behaviour, not
  a Momo prune, and Orca's guard has the same gap; the guard's test now turns auto maintenance off in its repository.

Section 13 brought the session's own `worktree_remove` command and the session exit into the one strict removal.

## 13. After re-review 2 of 1 Dec 2026 (REQUEST_CHANGES, blockers B1–B12)

Each blocker has a test that failed at `fb676b0` and passes after its fix (Rust: `disk::removal`, `git::worktree`
`exit_and_close_tests`, `git::branches`, `disk::rules`, `disk::saved`, `procs::leftovers`; TypeScript:
`workspace-removal`, `cleanup-runner`, `session-worktree`, `worktree`, `branches-worktrees`, `host`,
`CleanupActions`, `disk-care-artifacts`).

- **B1, one removal everywhere**: a session's exit (`git.sessionWorktreeRemove`) and a tab's close
  (`git.worktreeRemoval` then `git.worktreeRemove`) now call `disk::removal::remove_workspace` with the identity and
  work their decision read. An exit approves only what its prompt accepted, a forced close only the uncommitted changes
  and own commits it read; ignored files, submodules, a saved branch and a checkout switched off the tab's branch keep
  it. A session branch goes with `update-ref -d` at its base commit, only while another ref holds that commit. Any
  gitlink in the index (initialized or not) counts as a submodule. Autopilot's child cleanup goes through it too
  (`remove_clean`). Still outside: the sparse checkout's rollback of a worktree the same request made moments before
  with `--no-checkout` (`add_worktree`), which holds nothing anyone wrote.
- **B2**: content evidence compares patches with `patch-id --verbatim` (white space counts), per commit and as a
  squash; `git cherry` is no longer used.
- **B3**: the default branch is compared by its whole name; `momo/saved` and `omp/saved` themselves are saved names
  (`saved_branch`).
- **B4**: the kept answer carries the identity the work was read with, the second confirm sends it back
  (`approvedIdentity`), and the removal expects exactly it.
- **B5**: `remove_clean` checks the path is the worktree of the expected repository (common git dir), on the judged
  branch at the judged tip; `keepBranch` keeps the origin copy.
- **B6**: a folder git lists as one entry is sealed by a SHA-256 of every entry under it (`folder_digest`).
- **B7**: `--exclude=<branch>` (the name under `refs/heads/`), counted only when the branch may really go; the second
  confirm lists every file and commit.
- **B8**: `sessions-unknown` needs the named second confirm; a failed open's discard and `guardBeforeRemove` keep a
  worktree when process folders cannot be read.
- **B9, B10**: `disk/provenance.rs` writes the maker's token into the worktree's own git dir and the ledger
  `<userData>/disk-care/provenance.json` when a routine's run or an agent child's open makes it; a child's tab release
  marks it released. The rules and the removal go by that token, never the path.
- **B11**: Disk care drops a lockfile's `node_modules` only while no package file is newer than 60 s after its
  `package.json` or the install marker.
- **B12**: on macOS 27 the kernel hides the environment of Apple's own programs (`KERN_PROCARGS2` gives `/bin/sleep`
  only its arguments). `procs/hidden.rs` gives such a process the tag of the session process that started it, of the
  process group a tab's omp leads (registered when the core starts the omp), or of an earlier scan by id and start,
  and ends it only while its id still names a process with that start.

## 14. After the delta review of `f273c05` (1 Dec 2026, blockers 1–7)

Each blocker has a test that failed at `f273c05` and passes after its fix (Rust: `git::worktree::exit_and_close_tests`,
`disk::removal`, `disk::saved`, `procs::leftovers`; TypeScript: `worktree`, `WorktreeCloseDialog`, `workspace-removal`,
`disk-care-artifacts`).

- **1, a session's exit**: the snapshot and the removal both check the checkout at the path is the session's own: on
  the recorded branch and in the recorded repository by common git dir, as `remove_clean` does for B5. Another branch
  at the same commit or another clone's worktree at the path is kept without a prompt, and no branch is deleted.
- **2, a tab's close**: the dialog pins the identity and work (`worktree_removal_preview`) when it opens and lists the
  files; Force delete sends them back (`approvedIdentity`, `approvedWork`) and main and the core approve exactly them.
  A force without them, or anything that changed since, refuses with `approval_changed`, and the dialog reads again.
- **3, merge evidence**: `merge_at` (the rules, Delete and the removal's own check) counts content only when
  `git merge-tree --write-tree` gives the default branch's tree (`branches::merged_by_tree`); patch ids no longer let
  unpushed work go. `landed_by_content` (the review list, a landed branch's origin copy) was unchanged; section 15
  replaces it.
- **4, Delete anyway**: a second confirm whose identity is not the workspace's now returns the fresh preview and
  deletes nothing, even when what is there has nothing to warn of.
- **5, the index**: every listed or sealed file carries its staged entries (`staged`: mode, blob, stage from
  `git ls-files --stage`), so an index-only change since the approval refuses it.
- **6, node_modules**: the install is dated only by the project's receipt at the top of `node_modules` (an install
  marker, or bun's `.bin`), never a package's own `package.json`; no receipt keeps it.
- **7, detached system programs**: macOS refuses `NOTE_TRACK` (`ENOTSUP`, measured on macOS 27.2.1), so
  `procs/hidden.rs` watches every tagged process with a kqueue `EVFILT_PROC` `NOTE_FORK | NOTE_EXIT`; at each fork it
  lists the parent's children (`proc_listchildpids`) at once, records each of this user's that started no earlier
  than the parent by id and start under the tag, and watches it in turn. Each watched process's kernel unique id is
  kept too (`sys::unique_ids`, `PROC_PIDUNIQIDENTIFIERINFO`): a process keeps its starter's unique id after launchd
  takes it over, so a scan tags a hidden program whose starter ended before the watcher listed the program. End all
  then finds a `/bin/sleep` a short child started detached after the child and the leader ended, and ends it only
  while that id still has that start. Still missed: a starter that itself lives shorter than the watcher takes to
  list it (it is never recorded, so neither is what it started).

## 15. After the delta review of `88263d3b` (2 Dec 2026, blocker 1)

- **1, landing by patch id**: `landed_by_content` still let a `patch-id --verbatim` match (per commit, or the whole
  change as one squash) count as landed, and it judged the agent child's safe removal (stop, auto-close, the unused
  worktree Remove) and the origin copy's deletion (`drop_landed_remote`, after a local merge too). A branch that changed
  `retail()` read as landed by the base's change to `wholesale()` with the same lines around it: the worktree, the
  unpushed branch and `origin/topic` went. `landed_by_content`, `patches_all_in`, `squashed_into` and `patch_ids` are
  gone; every landing judgement is ancestry or `branches::merged_by_tree` (merging adds nothing to the target's
  tree). A squash or cherry-pick the base edited the same lines of afterwards now reads as not landed and stays: the
  safe side. Tests that failed at `88263d3b` and pass after: `git::branches`
  `a_safe_removal_keeps_unpushed_work_that_only_shares_a_patch_id_with_the_base`,
  `a_safe_removal_keeps_pushed_work_that_only_shares_a_patch_id_with_the_base` and
  `a_local_merge_keeps_the_remote_copy_that_only_shares_a_patch_id_with_origins_base`.

## 16. The status bar's Resources popover against Orca's (4 Dec 2026, item 177)

The owner, on v0.7.3: the bottom Resources item "does not work like Orca's". Found and fixed:

- **The app's own memory missed its web view on macOS.** WKWebView's WebContent, GPU and Networking services are
  launchd's children (parent 1), so the Momo row walked from the shell's pid never reached them, though WebContent is
  usually the app's largest process (149 MB of Momo's ~320 MB on the owner's MacBook). `procs.workspaceFootprints` now
  adopts each launchd child the system holds the app responsible for (`sys::responsible_pid`,
  `responsibility_get_pid_responsible_for_pid`) and what it started (`Row::adopted`, `app_rows`). Windows' WebView2
  processes are the shell's children and were already counted.
- **The summary had no machine view.** The bar showed only Momo's own three buckets, so it could not say how much of
  the computer's RAM Momo holds. The core now answers `availableBytes` beside `systemBytes` (the same `memory::reading`,
  which no longer fails the whole read when `sysctl` does), and the bar is this computer's RAM in three parts: Momo,
  everything else in use, free (`memoryParts`); the app/agents/terminals split stays as a line under it, with Momo's
  CPU now beside the total (`momoCpu`).
- **Rows led nowhere.** A chat row and a terminal row (Resources and PTY tabs) go to their tab, a terminal's opening
  the Terminal panel on it (`goToTab`); a tab not in this window says so. The popover closes on the jump. A terminal is
  found by main's owner key `<windowId>:<tabId>` (`terminalOwnerKey`/`parseTerminalOwner` in `shared/terminal-types.ts`,
  the core's `owner_tab` for its attached/name/folder): a window's quick terminal (`<windowId>:~scratch`) opens the
  quick terminal on it when this window's quick terminal lists it (`goToTerminal`); another window's, a paired device's
  (`peer:…`) or a gone tab's says so. Closing a PTY still names it by id and incarnation. A jump a newer tab switch
  overtook (`switchTab` yields and returns) leaves that tab: no Terminal panel, no close (`Jump = "superseded"`).
- **Name sort** joins CPU and memory, as Orca's header has it, by the name each row shows (the bots' header, the loose
  folders' label).
- **A Claude Code or Antigravity chat's CLI counted as Momo's.** Those backends start their CLI only for a turn
  (`claude -p` per turn, one `agy acp` from the first turn on), after the lane reported the tab's start with no pid, so
  the session row had no root and the running CLI tree fell to the app row. Each adapter now registers the child it
  spawns under its lane (`procs::live_cli`, held until the child is reaped; a guard dropped late leaves a newer
  registration of a reused pid). The lane is main's `SidecarManager` lane id (`sidecar.open`'s `tab`, a new
  `randomUUID()` on each reopen), never the tab id, so `pool.memoryTabs` lists each tab with the lane its sidecar runs
  now (`laneTab`, from the pool's facts) and `procs.workspaceFootprints` roots the tab's session at that lane's pids:
  the tree counts once, under the chat, and is gone on the next read after it exits
  (`a_claude_tabs_cli_counts_once_under_its_chat_only_while_it_runs`,
  `acp_child_counts_under_its_chat_from_its_first_turn_until_stopped`, both with a tab id unlike the lane id). The
  CLI's environment is untouched.
- **A paired computer's tab** in focus: the popover says it shows this computer and that the other computer's tabs are
  not counted (`resources.thisComputer`), instead of silently reading local numbers.
- Provider CLI tabs (`claude`, `codex`, `agy acp`) with no omp tab at all were already sessions of their own
  (`add_backend_tabs`, now a function of its own and pinned by
  `provider_cli_tabs_are_sessions_without_any_omp_tab`).
