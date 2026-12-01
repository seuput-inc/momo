/**
 * The automatic workspace cleanup runner (after Orca's workspace cleanup runner, stablyai/orca
 * `src/main/workspaces/cleanup/workspace-cleanup-runner.ts` and `workspace-cleanup-removal-step.ts` at d75eb51c, MIT;
 * re-implemented): 2 minutes after start, then hourly, 10 seconds after a settings change, or when the person presses
 * Run rules now. Each run first finishes removals an ended app left half done, then asks the core which workspaces the
 * rules match (`disk.cleanupPlan`: Orca's rules and protections, `crates/core/src/disk/rules.rs`), and removes each match
 * through the person's own removal path (`DiskCare.removeWorkspace`: the repository lock, the removal claim, the plan
 * read again for that one workspace right before, never forced). A removal is a real deletion: nothing is saved or
 * archived (the owner's rule, 1 Dec 2026); a merged branch goes with it, an unmerged one stays.
 *
 * The upgrade never surprises: until the person has seen the first run's preview (Settings › This computer ›
 * Automatic cleanup), every run only lists what it would remove (`would-remove`) and removes nothing; and no
 * workspace's activity counts from before the upgrade (the core floors it), so the 60-minute grace and `afterDays`
 * start then. A run never starts from a paired phone's page (O5).
 */
import type {
	AutoCleanupKeepCause,
	AutoCleanupProjectPolicy,
	AutoCleanupReport,
	AutoCleanupRuleReason,
	AutoCleanupRules,
	AutoCleanupRun,
	AutoCleanupRunRow,
	AutoCleanupTrigger,
} from "../../shared/auto-cleanup";
import {
	AUTO_CLEANUP_INTERVAL_MS,
	AUTO_CLEANUP_SETTINGS_DEBOUNCE_MS,
	AUTO_CLEANUP_STARTUP_DELAY_MS,
	anyAutoCleanupRuleOn,
} from "../../shared/auto-cleanup";
import type { SpaceTarget } from "../../shared/disk-care";
import type { CleanupCandidate, RemovalIdentity } from "../../shared/ipc-types";
import { coreGit, coreHeld } from "../local/git/exec";
import type { RemovalRequest, RemovedWorkspace } from "./care";
import { KeepWorktree } from "./saved-worktrees";

/** Keep causes a run does not list (Orca's `WORKSPACE_CLEANUP_UNWATCHED_CAUSES`, plus no rule matching at all). */
const UNLISTED: ReadonlySet<AutoCleanupKeepCause> = new Set([
	"not-removable",
	"project-off",
	"rules-off",
	"no-rule-matched",
]);
/** Orca's `WORKSPACE_CLEANUP_REPORT_ROW_LIMIT`. */
const ROW_LIMIT = 200;
const STATE_TIMEOUT_MS = 30_000;
const PLAN_TIMEOUT_MS = 10 * 60_000;

type Verdict =
	| { action: "delete"; reason: AutoCleanupRuleReason }
	| { action: "keep"; cause: AutoCleanupKeepCause; reason?: AutoCleanupRuleReason };

/** One row of `disk.cleanupPlan`. */
export interface PlanRow extends CleanupCandidate {
	ruleReasons: AutoCleanupRuleReason[];
	lastActivityAt: number;
	verdict: Verdict;
	deleteBranch: boolean;
	/** Who it was when judged (delete verdicts): the removal refuses anything else. */
	identity?: RemovalIdentity;
	/** Its rules say `keepWhen: uncommitted`. */
	ignoredOk: boolean;
	/** The token its maker left in its git dir (`disk/provenance.rs`): the removal goes only while it is still there. */
	makerToken?: string;
}

export interface Plan {
	evaluatedAt: number;
	preview: boolean;
	rows: PlanRow[];
}

/** The core's `disk/rules.rs` `State`. */
export interface CleanupState {
	upgradeAt: number;
	previewSeen?: string;
	rules: AutoCleanupRules;
	projects: Record<string, AutoCleanupProjectPolicy>;
	runs: AutoCleanupRun[];
}

/** What main knows that git does not (`disk/rules.rs` `Facts`). */
export interface CleanupRuleFacts {
	/** Latest session activity per folder (epoch ms). */
	activity: Record<string, number>;
	/** Worktrees a routine's run ran in, of runs that ended. */
	automationRuns: string[];
	/**
	 * `<userData>/disk-care/provenance.json`: who made which worktree (a routine's run, an agent child) and when a
	 * child's tab was released (`disk/provenance.rs`). A workspace counts as a run's or a released worker's only by the
	 * token its maker left in its own git dir, never by its path; absent, it is nobody's.
	 */
	provenance?: string;
}

export interface CleanupRunnerDeps {
	/** `<userData>/disk-care/cleanup.json`. */
	file: string;
	/** A core request that runs git (`coreGit`) and one that does not (`coreHeld`). */
	git<T>(method: string, params: Record<string, unknown>, timeoutMs: number): Promise<T>;
	held<T>(method: string, params: Record<string, unknown>, timeoutMs: number): Promise<T>;
	targets(): Promise<SpaceTarget[]>;
	/** The cleanup scan's context (`disk/cleanup.rs` `Context`) with this computer's facts. */
	context(): Promise<Record<string, unknown>>;
	facts(): Promise<CleanupRuleFacts>;
	/** Last measured size per folder, when known. */
	sizes(): Map<string, number>;
	/** The one removal (`DiskCare.removeWorkspace`). */
	remove(request: RemovalRequest, blocked: () => Promise<string[]>): Promise<RemovedWorkspace>;
	/** Each project the sidebar lists, keyed by its repository's main checkout (what the rules match by). */
	knownProjects(): Promise<Array<{ path: string; name: string }>>;
	/** The saved records of an earlier Momo: a worktree one names is never removed. */
	savedDir?(): string;
	log(message: string, details: Record<string, unknown>): void;
	/** Every window hears a run start and end. */
	changed(): void;
	/** Once per launch, when a preview lists workspaces the rules would remove. */
	previewReady(run: AutoCleanupRun): void;
	/** Runs by themselves (a packaged app outside tests); Run rules now works either way. */
	automatic: boolean;
	now?: () => number;
}

/** Who makes a worktree the rules can delete by its maker (`disk/provenance.rs`). */
export type WorktreeMaker = "automation-run" | "orchestration-worker";

/**
 * The ledger of who made which worktree (`<userData>/disk-care/provenance.json`, `disk/provenance.rs`): `made` writes
 * the maker's token into the worktree's own git dir and the ledger right after the maker made it; `released` marks
 * an agent child's worktrees once its tab was released. A failure only leaves a worktree unclaimed: the rules then
 * never delete it as a run's or a worker's.
 */
export function worktreeProvenance(file: string): {
	made(path: string, kind: WorktreeMaker, owner: string): Promise<void>;
	released(owner: string): Promise<void>;
} {
	return {
		made: async (path, kind, owner) => {
			await coreGit("disk.provenanceMark", { file, path, kind, owner }, 1, 30_000);
		},
		released: async owner => {
			await coreHeld("disk.provenanceRelease", { file, kind: "orchestration-worker", owner }, 30_000);
		},
	};
}

const errorText = (error: unknown): string => (error instanceof Error ? error.message : String(error));

export class CleanupRunner {
	readonly #deps: CleanupRunnerDeps;
	#timer: ReturnType<typeof setTimeout> | undefined;
	#debounce: ReturnType<typeof setTimeout> | undefined;
	#nextRunAt: number | null = null;
	#running: Promise<AutoCleanupRun | null> | null = null;
	#stopped = true;
	#told = false;

	constructor(deps: CleanupRunnerDeps) {
		this.#deps = deps;
	}

	#now(): number {
		return (this.#deps.now ?? Date.now)();
	}

	start(): void {
		this.#stopped = false;
		if (this.#deps.automatic) this.#schedule(AUTO_CLEANUP_STARTUP_DELAY_MS, "startup");
	}

	stop(): void {
		this.#stopped = true;
		clearTimeout(this.#timer);
		clearTimeout(this.#debounce);
		this.#timer = undefined;
		this.#debounce = undefined;
		this.#nextRunAt = null;
	}

	#schedule(ms: number, trigger: AutoCleanupTrigger): void {
		clearTimeout(this.#timer);
		if (this.#stopped || !this.#deps.automatic) return;
		this.#nextRunAt = this.#now() + ms;
		this.#timer = setTimeout(() => this.#fire(trigger), ms);
		this.#timer.unref?.();
	}

	/** One run now; the next hourly run counts from its end, whatever became of it. */
	#fire(trigger: AutoCleanupTrigger): void {
		clearTimeout(this.#timer);
		const next = () => this.#schedule(AUTO_CLEANUP_INTERVAL_MS, "hourly");
		this.run(trigger).then(next, next);
	}

	/** A settings change runs the rules 10 seconds later (the next hourly run counts from then). */
	settingsChanged(): void {
		clearTimeout(this.#debounce);
		if (this.#stopped || !this.#deps.automatic) return;
		this.#debounce = setTimeout(() => this.#fire("settings"), AUTO_CLEANUP_SETTINGS_DEBOUNCE_MS);
		this.#debounce.unref?.();
	}

	/** One run now; joins one already going. Null when no rule is on. */
	run(trigger: AutoCleanupTrigger): Promise<AutoCleanupRun | null> {
		if (this.#running) return this.#running;
		const running = this.#run(trigger).finally(() => {
			this.#running = null;
			this.#deps.changed();
		});
		this.#running = running;
		this.#deps.changed();
		return running;
	}

	/** What Settings shows. */
	async report(): Promise<AutoCleanupReport> {
		const state = await this.#state();
		const on = anyAutoCleanupRuleOn(state.rules);
		const preview = state.previewSeen ? null : (state.runs.find(run => run.preview) ?? null);
		return {
			rules: state.rules,
			projects: state.projects,
			runs: state.runs,
			running: this.#running !== null,
			nextRunAt: on && this.#deps.automatic ? this.#nextRunAt : null,
			automatic: this.#deps.automatic,
			previewPending: preview,
			upgradeAt: state.upgradeAt,
			knownProjects: await this.#deps.knownProjects(),
			previewSeen: Boolean(state.previewSeen),
		};
	}

	async setRules(rules: AutoCleanupRules): Promise<void> {
		await this.#deps.held("disk.cleanupPolicy", { file: this.#deps.file, rules }, STATE_TIMEOUT_MS);
		this.settingsChanged();
	}

	async setProject(repo: string, policy: AutoCleanupProjectPolicy | null): Promise<void> {
		await this.#deps.held(
			"disk.cleanupPolicy",
			{ file: this.#deps.file, project: { repo, policy } },
			STATE_TIMEOUT_MS,
		);
		this.settingsChanged();
	}

	/** The person saw the preview `run`: removal may start from the next run. */
	async previewSeen(run: string): Promise<void> {
		const state = await this.#deps.held<CleanupState>(
			"disk.cleanupPreviewSeen",
			{ file: this.#deps.file, run },
			STATE_TIMEOUT_MS,
		);
		if (state.previewSeen === run) this.#deps.log("auto-cleanup preview seen", { run });
	}

	#state(): Promise<CleanupState> {
		return this.#deps.held<CleanupState>("disk.cleanupState", { file: this.#deps.file }, STATE_TIMEOUT_MS);
	}

	async #plan(targets: SpaceTarget[]): Promise<Plan> {
		const [context, facts] = await Promise.all([this.#deps.context(), this.#deps.facts()]);
		const worktrees = targets.map(target => ({
			path: target.path,
			...(target.repo ? { repo: target.repo } : {}),
			...(target.repoName ? { repoName: target.repoName } : {}),
			...(target.branch ? { branch: target.branch } : {}),
			main: target.main,
		}));
		return this.#deps.git<Plan>(
			"disk.cleanupPlan",
			{ file: this.#deps.file, worktrees, context, facts },
			PLAN_TIMEOUT_MS,
		);
	}

	async #run(trigger: AutoCleanupTrigger): Promise<AutoCleanupRun | null> {
		const startedAt = this.#now();
		const id = `${startedAt.toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
		const rows: AutoCleanupRunRow[] = [];
		let preview = false;
		let error: string | undefined;
		try {
			const state = await this.#state();
			// Off is off: with no global rule on, nothing runs, a project's own rules included (the screen says Off).
			if (!anyAutoCleanupRuleOn(state.rules)) return null;
			const targets = await this.#deps.targets();
			const plan = await this.#plan(targets);
			preview = plan.preview;
			const sizes = this.#deps.sizes();
			const base = (row: PlanRow): Omit<AutoCleanupRunRow, "outcome"> => ({
				path: row.path,
				...(row.repoName ? { repoName: row.repoName } : {}),
				...(row.branch ? { branch: row.branch } : {}),
				...(sizes.has(row.path) ? { sizeBytes: sizes.get(row.path) } : {}),
			});
			for (const row of plan.rows) {
				const verdict = row.verdict;
				if (verdict.action === "keep") {
					if (!UNLISTED.has(verdict.cause))
						rows.push({
							...base(row),
							outcome: "kept",
							keepCause: verdict.cause,
							...(verdict.reason ? { reason: verdict.reason } : {}),
						});
					continue;
				}
				if (preview) {
					rows.push({ ...base(row), outcome: "would-remove", reason: verdict.reason });
					continue;
				}
				rows.push(await this.#remove(row, verdict.reason, targets, base(row)));
			}
		} catch (failure) {
			error = errorText(failure);
			this.#deps.log("auto-cleanup failed", { trigger, error });
		}
		const order: Record<string, number> = { removed: 0, "would-remove": 0, failed: 1, kept: 2 };
		rows.sort((a, b) => (order[a.outcome] ?? 3) - (order[b.outcome] ?? 3));
		const counts: AutoCleanupRun["counts"] = {};
		for (const row of rows) counts[row.outcome] = (counts[row.outcome] ?? 0) + 1;
		const run: AutoCleanupRun = {
			id,
			trigger,
			startedAt,
			finishedAt: this.#now(),
			preview,
			counts,
			freedBytes: rows.reduce((sum, row) => sum + (row.outcome === "removed" ? (row.sizeBytes ?? 0) : 0), 0),
			rows: rows.slice(0, ROW_LIMIT),
			...(error ? { error } : {}),
		};
		await this.#deps
			.held("disk.cleanupRecord", { file: this.#deps.file, run }, STATE_TIMEOUT_MS)
			.catch((failure: unknown) => this.#deps.log("auto-cleanup record failed", { error: errorText(failure) }));
		this.#deps.log("auto-cleanup run", {
			trigger,
			preview,
			removed: counts.removed ?? 0,
			wouldRemove: counts["would-remove"] ?? 0,
			kept: counts.kept ?? 0,
			failed: counts.failed ?? 0,
			freedBytes: run.freedBytes,
		});
		if (preview && (counts["would-remove"] ?? 0) > 0 && !this.#told) {
			this.#told = true;
			this.#deps.previewReady(run);
		}
		return run;
	}

	/** Removes one match, read again right before it goes; anything new keeps it. Never forced. */
	async #remove(
		row: PlanRow,
		reason: AutoCleanupRuleReason,
		targets: readonly SpaceTarget[],
		base: Omit<AutoCleanupRunRow, "outcome">,
	): Promise<AutoCleanupRunRow> {
		const target = targets.find(entry => entry.path === row.path);
		const identity = row.identity;
		if (!target?.repo || !identity) return { ...base, outcome: "kept", reason, keepCause: "not-removable" };
		// Read again under the repository lock and removal claim: the same verdict, for the same workspace.
		const blocked = async (): Promise<string[]> => {
			const again = await this.#plan([target]);
			const now = again.rows[0];
			if (again.preview) return ["preview"];
			if (now?.verdict.action !== "delete") return [now?.verdict.cause ?? "git-unknown"];
			if (JSON.stringify(now.identity) !== JSON.stringify(identity)) return ["git-unknown"];
			return [];
		};
		try {
			const removed = await this.#deps.remove(
				{
					expect: identity,
					deleteBranch: row.deleteBranch,
					ignoredOk: row.ignoredOk,
					...(row.makerToken ? { makerToken: row.makerToken } : {}),
					...(this.#deps.savedDir ? { savedDir: this.#deps.savedDir() } : {}),
				},
				blocked,
			);
			this.#deps.log("auto-cleanup removed", {
				path: removed.path,
				reason,
				branch: removed.branch,
				branchDeleted: removed.branchDeleted,
			});
			return {
				...base,
				outcome: "removed",
				reason,
				...(removed.branch && !removed.branchDeleted ? { branchKept: removed.branch } : {}),
			};
		} catch (failure) {
			if (failure instanceof KeepWorktree) {
				const cause = failure.message.replace(/^kept by /, "");
				return {
					...base,
					outcome: "kept",
					reason,
					keptOnRecheck: true,
					...(isKeepCause(cause) ? { keepCause: cause } : { error: failure.message }),
				};
			}
			return { ...base, outcome: "failed", reason, error: errorText(failure) };
		}
	}
}

const KEEP_CAUSES: ReadonlySet<string> = new Set<AutoCleanupKeepCause>([
	"not-removable",
	"project-off",
	"rules-off",
	"pinned",
	"no-rule-matched",
	"waiting",
	"recently-active",
	"active-workspace",
	"agent-running",
	"terminal-running",
	"terminal-unknown",
	"unsaved-editor-changes",
	"uncommitted-changes",
	"unpushed-commits",
	"ignored-files",
	"git-unknown",
	"open-tab",
	"process-inside",
	"operation-in-progress",
	"locked",
	"process-unknown",
	"sessions-unknown",
	"submodules",
	"archive-hook",
	"saved-ref",
]);

function isKeepCause(value: string): value is AutoCleanupKeepCause {
	return KEEP_CAUSES.has(value);
}
