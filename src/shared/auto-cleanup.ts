/**
 * Automatic workspace cleanup (after Orca's workspace cleanup policy and run report, stablyai/orca
 * `src/shared/workspace-cleanup/workspace-cleanup-{policy,evaluation,run}.ts` at d75eb51c, MIT; re-implemented): the
 * rules, a project's override, and what each run did. The core decides (`crates/base/src/disk/rules.rs`), main runs
 * it on its schedule (`src/main/disk/cleanup-runner.ts`), Settings › This computer shows it. Dependency-free.
 *
 * A removal is a real deletion: nothing is saved or archived on the way (the owner's rule, 1 Dec 2026). A merged
 * branch goes with its workspace; an unmerged one stays.
 */

export const AUTO_CLEANUP_MIN_DAYS = 1;
export const AUTO_CLEANUP_MAX_DAYS = 3650;

/** `uncommitted` keeps uncommitted and unpushed work; `any-local-files` (the default) also keeps ignored files. */
export type AutoCleanupKeepWhen = "uncommitted" | "any-local-files";

export interface AutoCleanupRules {
	merged: { enabled: boolean };
	/** Days counted from the workspace's last activity. */
	unchanged: { enabled: boolean; afterDays: number };
	inactive: { enabled: boolean; afterDays: number };
	automationRuns: { enabled: boolean };
	orchestrationWorkers: { enabled: boolean };
	keepWhen: AutoCleanupKeepWhen;
}

export type AutoCleanupRuleKey = "merged" | "unchanged" | "inactive" | "automationRuns" | "orchestrationWorkers";
export const AUTO_CLEANUP_RULE_KEYS: readonly AutoCleanupRuleKey[] = [
	"merged",
	"unchanged",
	"inactive",
	"automationRuns",
	"orchestrationWorkers",
];

/** The owner's defaults (O1): every rule on but inactive; Orca's thresholds and `keepWhen`. */
export function defaultAutoCleanupRules(): AutoCleanupRules {
	return {
		merged: { enabled: true },
		unchanged: { enabled: true, afterDays: 1 },
		inactive: { enabled: false, afterDays: 30 },
		automationRuns: { enabled: true },
		orchestrationWorkers: { enabled: true },
		keepWhen: "any-local-files",
	};
}

export function anyAutoCleanupRuleOn(rules: AutoCleanupRules): boolean {
	return AUTO_CLEANUP_RULE_KEYS.some(key => rules[key].enabled);
}

/** A project's override; absent: the global rules. */
export type AutoCleanupProjectPolicy = { mode: "off" } | { mode: "custom"; rules: AutoCleanupRules };

export type AutoCleanupRuleReason = "merged" | "unchanged" | "inactive" | "automation-run" | "orchestration-worker";

export type AutoCleanupKeepCause =
	| "not-removable"
	| "project-off"
	| "rules-off"
	| "pinned"
	| "no-rule-matched"
	| "waiting"
	| "recently-active"
	| "active-workspace"
	| "agent-running"
	| "terminal-running"
	| "terminal-unknown"
	| "unsaved-editor-changes"
	| "uncommitted-changes"
	| "unpushed-commits"
	| "ignored-files"
	| "git-unknown"
	| "open-tab"
	| "process-inside"
	| "operation-in-progress"
	| "locked"
	| "process-unknown"
	| "sessions-unknown"
	| "submodules"
	| "archive-hook"
	| "saved-ref";

/** `would-remove`: a preview row, nothing removed. */
export type AutoCleanupOutcome = "removed" | "kept" | "failed" | "would-remove";

export interface AutoCleanupRunRow {
	path: string;
	repoName?: string;
	branch?: string;
	outcome: AutoCleanupOutcome;
	reason?: AutoCleanupRuleReason;
	keepCause?: AutoCleanupKeepCause;
	/** Kept because the re-check right before removal found something new. */
	keptOnRecheck?: boolean;
	/** The unmerged branch git kept after the folder went. */
	branchKept?: string;
	sizeBytes?: number;
	error?: string;
}

export type AutoCleanupTrigger = "startup" | "hourly" | "settings" | "run-now";

export interface AutoCleanupRun {
	id: string;
	trigger: AutoCleanupTrigger;
	startedAt: number;
	finishedAt: number;
	/** The first run after the upgrade: it showed what it would remove and removed nothing. */
	preview: boolean;
	counts: Partial<Record<AutoCleanupOutcome, number>>;
	/** Net increase in usable space. Row sizes can include shared blocks. */
	freedBytes: number;
	/** Removed, would-remove and failed rows, then kept ones. */
	rows: AutoCleanupRunRow[];
	error?: string;
}

/** A journal entry, independent of rule runs and previews. Older entries can lack individual fields. */
export interface AutoCleanupRemoval {
	/** Position in the append-only journal, stable across refreshes. */
	index: number;
	at?: number;
	source?: string;
	trigger?: string;
	reason?: string;
	repo?: string;
	path?: string;
	branch?: string;
	commit?: string;
	folderRemoved?: boolean;
	branchRemoved?: boolean;
}

/** What Settings shows (`resources:read` `{ autoCleanup: true }`). */
export interface AutoCleanupReport {
	rules: AutoCleanupRules;
	projects: Record<string, AutoCleanupProjectPolicy>;
	/** Newest first, at most 20. */
	runs: AutoCleanupRun[];
	/** Newest first, absent on older hosts. */
	removals?: AutoCleanupRemoval[];
	moreRemovals?: boolean;
	running: boolean;
	/** Null when no rule is on or runs are not automatic here. */
	nextRunAt: number | null;
	/** Runs by themselves on this computer (a packaged app outside headless tests). */
	automatic: boolean;
	/** The preview the person has not seen yet: nothing is removed until they have. */
	previewPending: AutoCleanupRun | null;
	/** The person saw the first run's preview on this computer: removal (and Disk care's two sweeps) may run. */
	previewSeen: boolean;
	/** When this Momo first ran with the rules: no workspace's activity counts from earlier. */
	upgradeAt: number;
	/** The sidebar's projects, for their overrides. */
	knownProjects: Array<{ path: string; name: string }>;
}

/** The settings' changes and actions (`resources:act`). */
export type AutoCleanupAction =
	| { kind: "cleanupRules"; rules: AutoCleanupRules }
	| { kind: "cleanupProject"; repo: string; policy: AutoCleanupProjectPolicy | null }
	| { kind: "cleanupRunNow" }
	| { kind: "cleanupPreviewSeen"; run: string };
