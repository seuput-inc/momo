/**
 * The status bar's Resources popover on this computer (after Orca's resource usage and workspace space panels,
 * stablyai/orca `components/status-bar/{resources,workspace-storage}/*` at d75eb51c, MIT; re-implemented): what each
 * workspace and chat holds in memory (`procs.workspaceFootprints`) and what each workspace takes on disk
 * (`disk.spaceScan`, kept in `<userData>/disk-care/space.json`). Actions reuse the existing host-owned removal, sleep and process controls.
 *
 * Main supplies the live tag ledger, hosted labels and known workspaces. The core matches local tabs to the
 * sessions, attributes processes in one scan and keeps the short history. Disk measurements are shared across
 * callers. The page gets the kept snapshot and whether a scan is running so it can poll without waiting.
 */

import { promises as fs } from "node:fs";
import { join } from "node:path";
import { BLOCKS_MANUAL_REMOVAL, NEEDS_FORCE_APPROVAL } from "../shared/cleanup-blocker-sets";
import type { SpaceTarget } from "../shared/disk-care";
import type {
	CleanupBlocker,
	CleanupCandidate,
	CleanupScan,
	RemovalIdentity,
	RemovalWork,
	ResourcesAction,
	ResourcesActionResult,
	ResourcesCleanupView,
} from "../shared/ipc-types";

import { core } from "./core/process";
import type { RemovalRequest, RemovedWorkspace } from "./disk/care";
import type { CleanupRunner } from "./disk/cleanup-runner";
import { KeepWorktree } from "./disk/saved-worktrees";
import { coreGit } from "./local/git/exec";
import type { RuntimeLogContext } from "./runtime-log-core";
import type { SessionFootprintsMeta } from "./session-processes";

/** A whole measurement may take this long (the walk's own deadline is an hour). */
const SCAN_TIMEOUT_MS = 60 * 60_000;

/** The resource actions that still need this computer's live services. */
export type LocalResourceAction = Exclude<ResourcesAction, { kind: "endSession" | "endAll" | "closePty" | "dismiss" }>;

/** What main knows of this computer's sessions for the cleanup scan (`disk/cleanup.rs` `Context`). */
export interface CleanupFacts {
	live: Array<{ cwd: string; terminal: boolean }>;
	open: string[];
	recent: string[];
	pinned: string[];
	/** The session list was read; false: pins and recent use are unknown (`sessions-unknown`). */
	sessionsKnown?: boolean;
}

export interface ResourceUsageDeps {
	terminalHost?(): string;
	controlPort?(): number | undefined;
	userData: string;
	logContext?: RuntimeLogContext;
	/** omp's session folder, measured as the agents' history. */
	ompSessions(): string;
	/** Each live session of this computer. */
	sessions(): SessionFootprintsMeta[];
	/** Tabs this computer hosts for a paired device. The core reads its own local tabs. */
	hostedTabs(): Array<{ tabId: string; pid?: number; label: string }>;
	/** The sidebar's project folders. */
	projects(): readonly string[];
	/** The folders to measure. */
	spaceTargets(): Promise<SpaceTarget[]>;
	/** The process the app runs as: the shell's when main runs under it. */
	appPid(): number;
	/** Live sessions, open tabs, sessions used in the last hour, pins. */
	cleanupFacts(): Promise<CleanupFacts>;
	/** Removes one workspace for real, the one removal (`DiskCare.removeWorkspace`). */
	removeWorkspace(request: RemovalRequest, blocked: () => Promise<string[]>): Promise<RemovedWorkspace>;
	/** Who a workspace is and the work its removal would lose (`DiskCare.removalWork`). */
	removalWork(path: string, keepBranch: boolean): Promise<{ identity: RemovalIdentity; work: RemovalWork }>;
	/** The repository's archive hook, run before a person's Delete; its refusal in words, or null. */
	archiveHookRefusal(primary: string, worktree: string): Promise<string | null>;
	/** The saved records of an earlier Momo (`SavedWorktreeStore.dir`): a worktree one names is never removed. */
	savedDir?(): string;
	/** The tags this app's session-processes.json wrote: End all ends no other app's. */
	ownedTags?(): string[];
	/** Sleep workspace (`SidecarPool.sleepWorkspace`). */
	sleepWorkspace(path: string): Promise<Extract<ResourcesActionResult, { kind: "slept" }>>;
	log(message: string, details: Record<string, unknown>): void;
	/** The automatic cleanup rules (`disk/cleanup-runner.ts`); absent: none on this computer. */
	autoCleanup?: Pick<CleanupRunner, "reportFacts" | "report" | "setRules" | "setProject" | "run" | "previewSeen">;
}

export class ResourceUsageService {
	readonly #deps: ResourceUsageDeps;
	constructor(deps: ResourceUsageDeps) {
		this.#deps = deps;
	}

	/** Only synchronous registries. End process can recheck a tag without waiting on git. */
	workspaceFacts() {
		return {
			profile: this.#deps.userData,
			sessions: this.#deps.sessions(),
			projects: this.#deps.projects(),
			host: this.#deps.terminalHost?.(),
			controlPort: this.#deps.controlPort?.(),
			owned: this.#deps.ownedTags?.() ?? [],
			tabs: this.#deps.hostedTabs(),
			appPid: this.#deps.appPid(),
			logContext: this.#deps.logContext,
		};
	}

	/** The worktree discovery step is shared with Disk care and the rules' removal claims. */
	async targets() {
		return {
			worktrees: await this.#deps.spaceTargets(),
			history: { ompSessions: this.#deps.ompSessions() },
			logContext: this.#deps.logContext,
		};
	}

	get dismissedFile(): string {
		return join(this.#deps.userData, "disk-care", "dismissed.json");
	}

	async #dismissed(): Promise<string[]> {
		try {
			const kept = JSON.parse(await fs.readFile(this.dismissedFile, "utf8")) as unknown;
			return Array.isArray(kept) ? kept.filter((item): item is string => typeof item === "string") : [];
		} catch {
			return [];
		}
	}

	/** The cleanup scan of `targets` with this computer's facts and the window's. */
	async #scanCleanup(targets: SpaceTarget[], view: ResourcesCleanupView): Promise<CleanupScan> {
		const context = {
			...(await this.cleanupContext()),
			visible: view.visible ?? [],
			dirtyEditors: view.dirtyEditors ?? [],
			keepIgnored: view.keepIgnored !== false,
		};
		const params = { worktrees: targets, context };
		return coreGit<CleanupScan>("disk.cleanupScan", params, 1, SCAN_TIMEOUT_MS);
	}

	async cleanupRuntime() {
		try {
			return (await this.#deps.autoCleanup?.reportFacts()) ?? null;
		} catch (error) {
			this.#deps.log("auto-cleanup report failed", {
				error: error instanceof Error ? error.message : String(error),
			});
			return null;
		}
	}

	/** The cleanup scan's context with this computer's facts; the automatic runner knows no window's own facts. */
	async cleanupContext(): Promise<Record<string, unknown>> {
		return {
			...(await this.#deps.cleanupFacts()),
			terminalsKnown: true,
			visible: [],
			dirtyEditors: [],
			dismissed: await this.#dismissed(),
			keepIgnored: true,
		};
	}

	/** A missing measurement must not stop the rules from checking the workspace. */
	async measuredSizes(): Promise<Map<string, number>> {
		const sizes = await core()
			.call<[string, number][]>("procs.measuredSizes", { profile: this.#deps.userData })
			.catch(() => null);
		return new Map(sizes?.result);
	}

	/** One workspace read fresh; null when it is not one this computer knows. */
	async #candidate(path: string, view: ResourcesCleanupView): Promise<CleanupCandidate | null> {
		const target = (await this.#deps.spaceTargets()).find(entry => entry.path === path);
		if (!target) return null;
		return (await this.#scanCleanup([target], view)).candidates[0] ?? null;
	}

	/** Local disk and sleep actions, after the core checks the caller. */
	async act(action: ResourcesAction): Promise<ResourcesActionResult> {
		try {
			switch (action.kind) {
				case "cleanupRules":
				case "cleanupProject":
				case "cleanupRunNow":
				case "cleanupPreviewSeen": {
					const runner = this.#deps.autoCleanup;
					if (!runner) return { kind: "failed", message: "Automatic cleanup is not on this computer." };
					if (action.kind === "cleanupRules") await runner.setRules(action.rules);
					else if (action.kind === "cleanupProject") await runner.setProject(action.repo, action.policy);
					else if (action.kind === "cleanupPreviewSeen") await runner.previewSeen(action.run);
					else await runner.run("run-now");
					return { kind: "autoCleanup", report: await runner.report() };
				}
				case "remove":
					return await this.#remove(action);
				case "sleep":
					return await this.#deps.sleepWorkspace(action.path);
				default:
					return { kind: "failed", message: "Nothing to do." };
			}
		} catch (error) {
			return { kind: "failed", message: error instanceof Error ? error.message : String(error) };
		}
	}

	/**
	 * The person's Delete of one workspace, as Orca lets it go by hand, through the one removal (`disk/removal.rs`):
	 * never past `BLOCKS_MANUAL_REMOVAL`; the repository's archive hook runs first and its refusal keeps it (Orca
	 * `workspace-cleanup-removal-step.ts:49`); work that exists nowhere else, and a computer that cannot tell which
	 * programs use the folder, need the second confirm, which lists that exact work (`work`) and approves exactly it
	 * (`approvedWork`): anything that appeared or changed after keeps it and asks again. Pinned, used in the last hour
	 * and dismissed are the automatic runner's keeps, not the person's.
	 */
	async #remove(action: Extract<ResourcesAction, { kind: "remove" }>): Promise<ResourcesActionResult> {
		const view: ResourcesCleanupView = {
			cleanup: true,
			visible: action.visible ?? [],
			dirtyEditors: action.dirtyEditors ?? [],
			keepIgnored: true,
		};
		const candidate = await this.#candidate(action.path, view);
		if (!candidate) return { kind: "kept", path: action.path, blockers: [], reason: "not a workspace Momo knows" };
		if (!candidate.repo) return { kind: "kept", path: action.path, blockers: ["folder-repo"] };
		const hard = candidate.blockers.filter(blocker => BLOCKS_MANUAL_REMOVAL.has(blocker));
		if (hard.length > 0) return { kind: "kept", path: action.path, blockers: hard };
		const merged = candidate.reasons.includes("merged");
		const { identity, work } = await this.#deps.removalWork(candidate.path, !merged);
		const risky = candidate.blockers.filter(blocker => NEEDS_FORCE_APPROVAL.has(blocker));
		// A merged branch's own commits are in the default branch by content: the one removal proves that itself.
		const hasWork = work.dirty.length > 0 || work.ignored.length > 0 || (!merged && work.commits.length > 0);
		const approvedBlockers = new Set(action.approved ?? []);
		const approvedWork = action.approvedWork;
		// The second confirm approves the workspace the first one read: one that is someone else now (another branch,
		// another checkout at the path) asks again with what is there now (re-review B4).
		const approvedIdentity = action.approvedIdentity;
		const same = approvedIdentity !== undefined && JSON.stringify(approvedIdentity) === JSON.stringify(identity);
		const preview: ResourcesActionResult = {
			kind: "kept",
			path: action.path,
			blockers: risky,
			needsApproval: risky,
			work,
			identity,
			branchKept: !merged || !candidate.branch,
		};
		// A second confirm is for the workspace its first one read, and only that one: when the checkout is someone else
		// now (stashed and switched to a clean B, another clone at the path), nothing is deleted, never even a B with
		// nothing to warn of; the page asks again with what is there now (delta review blocker 4).
		if ((approvedIdentity !== undefined || approvedWork !== undefined) && !same)
			return { ...preview, reason: "approval_changed: it is not the workspace the confirm listed any more" };
		const asked =
			approvedWork !== undefined && risky.every(blocker => approvedBlockers.has(blocker)) && work.ignoredComplete;
		if ((risky.length > 0 || hasWork || !work.ignoredComplete) && !asked) return preview;
		const hook = await this.#deps.archiveHookRefusal(candidate.repo, candidate.path);
		if (hook) return { kind: "kept", path: action.path, blockers: ["archive-hook"], reason: hook };
		const blocked = async (): Promise<CleanupBlocker[]> =>
			((await this.#candidate(action.path, view))?.blockers ?? ["git-status-error"]).filter(
				blocker =>
					BLOCKS_MANUAL_REMOVAL.has(blocker) ||
					(NEEDS_FORCE_APPROVAL.has(blocker) && !approvedBlockers.has(blocker)),
			);
		try {
			const removed = await this.#deps.removeWorkspace(
				{
					// What the person approved, never what is there by now: the core refuses anything else.
					expect: asked && approvedIdentity ? approvedIdentity : identity,
					deleteBranch: merged,
					...(asked && approvedWork
						? {
								approved: {
									dirty: approvedWork.dirty,
									ignored: approvedWork.ignored,
									commits: approvedWork.commits,
								},
							}
						: {}),
					...(this.#deps.savedDir ? { savedDir: this.#deps.savedDir() } : {}),
				},
				blocked,
			);
			this.#deps.log("workspace removed", {
				path: removed.path,
				branch: removed.branch,
				branchDeleted: removed.branchDeleted,
				forced: asked ? [...approvedBlockers].join(",") || "work" : undefined,
			});
			return { kind: "removed", path: removed.path, branch: removed.branch, branchDeleted: removed.branchDeleted };
		} catch (error) {
			if (error instanceof KeepWorktree) {
				const now = await blocked().catch(() => [] as CleanupBlocker[]);
				return { kind: "kept", path: action.path, blockers: now, reason: error.message };
			}
			throw error;
		}
	}
}
