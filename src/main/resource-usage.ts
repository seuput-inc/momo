/**
 * The status bar's Resources popover on this computer (after Orca's resource usage and workspace space panels,
 * stablyai/orca `components/status-bar/{resources,workspace-storage}/*` at d75eb51c, MIT; re-implemented): what each
 * workspace and chat holds in memory (`procs.workspaceFootprints`) and what each workspace takes on disk
 * (`disk.spaceScan`, kept in `<userData>/disk-care/space.json`). Actions reuse the existing host-owned removal, sleep and process controls.
 *
 * Memory: main names the live sessions (their tag, folder, omp and the tab's title) and the workspaces it knows
 * (the last space measurement's worktrees and the sidebar's projects); the core attributes the processes in one scan
 * and keeps the short history. Disk: one measurement at a time; a call asking for one while one runs joins it, and
 * the answer is always the kept measurement with whether one runs now, so the page polls instead of waiting.
 */

import { promises as fs } from "node:fs";
import { dirname, join } from "node:path";
import type { AutoCleanupReport } from "../shared/auto-cleanup";
import { BLOCKS_MANUAL_REMOVAL, NEEDS_FORCE_APPROVAL } from "../shared/cleanup-blocker-sets";
import type { SpaceTarget } from "../shared/disk-care";
import type {
	CleanupBlocker,
	CleanupCandidate,
	CleanupScan,
	IpcAgentBackendId,
	MachineResources,
	RemovalIdentity,
	RemovalWork,
	ResourcesAction,
	ResourcesActionResult,
	ResourcesCleanupView,
	ResourceUsage,
	SessionUse,
	SpaceSnapshot,
	SpaceState,
} from "../shared/ipc-types";
import { machineResources } from "../shared/machine-resources";

import { core } from "./core/process";
import type { RemovalRequest, RemovedWorkspace } from "./disk/care";
import type { CleanupRunner } from "./disk/cleanup-runner";
import { KeepWorktree } from "./disk/saved-worktrees";
import { coreGit } from "./local/git/exec";
import type { SessionFootprintsMeta } from "./session-processes";

/** A whole measurement may take this long (the walk's own deadline is an hour). */
const SCAN_TIMEOUT_MS = 60 * 60_000;
const READ_TIMEOUT_MS = 15_000;

/** What `resources:read` reads from: each session (the board), and the status bar's views. */
export interface ResourcesReader {
	use(): Promise<SessionUse[] | null>;
	workspaces(): Promise<ResourceUsage | null>;
	space(scan: boolean): Promise<SpaceState>;
	cleanup(view: ResourcesCleanupView): Promise<CleanupScan | null>;
	autoCleanup?(): Promise<AutoCleanupReport | null>;
}

/** A paired host's resources (`host.resources.get`); null when it cannot answer. */
export type HostResourcesReader = (device: string, detail: boolean) => Promise<MachineResources | null>;

/**
 * `resources:read`'s answer for its view: none = each session (All sessions › Resources), `"workspaces"` = memory per
 * workspace and chat, `{ machine: true, device?, detail? }` = one computer at a glance (a paired host's through
 * `host`), `{ space: true, scan }` = disk space per workspace. Anything else reads as none.
 */
export async function readResources(
	view: unknown,
	resources: ResourcesReader | undefined,
	host?: HostResourcesReader,
): Promise<SessionUse[] | ResourceUsage | MachineResources | SpaceState | CleanupScan | AutoCleanupReport | null> {
	if (view === "workspaces") return (await resources?.workspaces()) ?? null;
	if (typeof view === "object" && view !== null && (view as { machine?: unknown }).machine === true) {
		const { device, detail } = view as { device?: unknown; detail?: unknown };
		if (typeof device === "string" && device !== "") return (await host?.(device, detail === true)) ?? null;
		const usage = await resources?.workspaces();
		return usage ? machineResources(usage, detail === true) : null;
	}
	if (typeof view === "object" && view !== null && (view as { autoCleanup?: unknown }).autoCleanup === true)
		return (await resources?.autoCleanup?.()) ?? null;
	if (typeof view === "object" && view !== null && (view as { cleanup?: unknown }).cleanup === true)
		return (await resources?.cleanup(windowFacts(view))) ?? null;
	if (typeof view === "object" && view !== null && (view as { space?: unknown }).space === true) {
		const scan = (view as { scan?: unknown }).scan === true;
		return (await resources?.space(scan)) ?? { snapshot: null, scanning: false };
	}
	return (await resources?.use()) ?? null;
}

/** A window's own facts from a request, each list strings only. */
export function windowFacts(view: object): ResourcesCleanupView {
	const record = view as Record<string, unknown>;
	const strings = (value: unknown): string[] =>
		Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
	return {
		cleanup: true,
		visible: strings(record.visible),
		dirtyEditors: strings(record.dirtyEditors),
		keepIgnored: record.keepIgnored !== false,
	};
}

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
	/** omp's session folder, measured as the agents' history. */
	ompSessions(): string;
	/** Each live session of this computer. */
	sessions(): SessionFootprintsMeta[];
	/** This computer's tabs with their omp's pid and title. */
	tabs(): Array<{
		tabId: string;
		pid?: number;
		label: string;
		backend?: IpcAgentBackendId;
		botChatId?: string;
		cwd?: string;
		sessionPath?: string;
		alive?: boolean;
		/** The lane its sidecar runs now: the core finds a provider CLI's running children by it. */
		laneTab?: string;
		/** It runs no turn now: only then does its row offer to give its agent back. */
		quiet?: boolean;
	}>;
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
	/** The omp this app records for a live session's tag. */
	ompPidOf?(tag: string): number | undefined;
	/** Sleep workspace (`SidecarPool.sleepWorkspace`). */
	sleepWorkspace(path: string): Promise<Extract<ResourcesActionResult, { kind: "slept" }>>;
	/** Every tag a live session holds now. */
	liveTags(): string[];
	log(message: string, details: Record<string, unknown>): void;
	/** The automatic cleanup rules (`disk/cleanup-runner.ts`); absent: none on this computer. */
	autoCleanup?: Pick<CleanupRunner, "report" | "setRules" | "setProject" | "run" | "previewSeen">;
	/** Test seam. */
	call?<T>(method: string, params: unknown, timeoutMs: number): Promise<T>;
}

export class ResourceUsageService {
	readonly #deps: ResourceUsageDeps;
	#snapshot: SpaceSnapshot | null = null;
	#snapshotRead = false;
	#usageRead: Promise<ResourceUsage | null> | null = null;
	#workspaceCatalog?: { at: number; targets: Promise<SpaceTarget[]> };
	#scan: Promise<void> | null = null;
	#error: string | undefined;

	constructor(deps: ResourceUsageDeps) {
		this.#deps = deps;
	}

	get snapshotFile(): string {
		return join(this.#deps.userData, "disk-care", "space.json");
	}

	async #call<T>(method: string, params: unknown, timeoutMs: number): Promise<T> {
		if (this.#deps.call) return this.#deps.call<T>(method, params, timeoutMs);
		return (await core().call<T>(method, params, { timeoutMs })).result;
	}

	/** Memory per workspace and chat; null when the core cannot answer. */
	workspaces(): Promise<ResourceUsage | null> {
		this.#usageRead ??= this.#readUsage().finally(() => {
			this.#usageRead = null;
		});
		return this.#usageRead;
	}
	async #readUsage(): Promise<ResourceUsage | null> {
		const tabs = this.#deps.tabs();
		const sessions = this.#deps.sessions().map(session => {
			const tab =
				tabs.find(entry => session.ompPid !== undefined && entry.pid === session.ompPid) ??
				tabs.find(entry => session.sessionPath && entry.sessionPath === session.sessionPath);
			const botId = tab?.botChatId;
			return {
				...session,
				...(tab && { tabId: tab.tabId, label: tab.label, backend: tab.backend }),
				...(botId && { botId }),
			};
		});
		const workspaces: Array<{ path: string; name?: string; repo?: string; repoName?: string }> = [];
		// Worktree discovery runs git. Share it across windows and reuse it between adjacent CPU samples.
		if (!this.#workspaceCatalog || Date.now() - this.#workspaceCatalog.at > 30_000)
			this.#workspaceCatalog = { at: Date.now(), targets: this.#deps.spaceTargets().catch(() => []) };
		for (const worktree of [
			...(await this.#workspaceCatalog.targets),
			...(this.#snapshot?.analysis.worktrees ?? []),
		]) {
			if (workspaces.some(w => w.path === worktree.path)) continue;
			workspaces.push({
				path: worktree.path,
				...(worktree.name ? { name: worktree.name } : {}),
				...(worktree.repo ? { repo: worktree.repo } : {}),
				...(worktree.repoName ? { repoName: worktree.repoName } : {}),
			});
		}
		for (const folder of this.#deps.projects()) {
			if (!workspaces.some(w => w.path === folder)) workspaces.push({ path: folder });
		}
		try {
			const usage = await this.#call<ResourceUsage>(
				"procs.workspaceFootprints",
				{
					sessions,
					workspaces,
					host: this.#deps.terminalHost?.(),
					controlPort: this.#deps.controlPort?.(),
					owned: this.#deps.ownedTags?.(),
					tabs: tabs.map(({ tabId, cwd, sessionPath, label, pid, backend, botChatId, alive, laneTab }) => ({
						tabId,
						cwd,
						sessionPath,
						label,
						pid,
						backend,
						botId: botChatId,
						alive,
						laneTab,
					})),
					appPid: this.#deps.appPid(),
				},
				READ_TIMEOUT_MS,
			);
			// Whether each chat is quiet now, read beside the scan: a busy one (a turn using a core) never offers give back.
			for (const session of usage.workspaces.flatMap(workspace => workspace.sessions)) {
				const tab = session.tabId ? tabs.find(entry => entry.tabId === session.tabId) : undefined;
				if (tab?.quiet) session.quiet = true;
			}
			return usage;
		} catch {
			return null;
		}
	}

	/** The kept measurement (read once from disk), and with `scan` a new one started unless one runs. */
	async space(scan: boolean): Promise<SpaceState> {
		if (!this.#snapshotRead) {
			this.#snapshotRead = true;
			this.#snapshot = await this.#call<SpaceSnapshot | null>(
				"disk.spaceSnapshot",
				{ snapshot: this.snapshotFile },
				READ_TIMEOUT_MS,
			).catch(() => null);
		}
		if (scan && !this.#scan) {
			this.#error = undefined;
			this.#scan = this.#measure().finally(() => {
				this.#scan = null;
			});
		}
		return {
			snapshot: this.#snapshot,
			scanning: this.#scan !== null,
			...(this.#error ? { error: this.#error } : {}),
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
		const facts = await this.#deps.cleanupFacts();
		const worktrees = targets.map(target => ({
			path: target.path,
			...(target.repo ? { repo: target.repo } : {}),
			...(target.repoName ? { repoName: target.repoName } : {}),
			...(target.branch ? { branch: target.branch } : {}),
			main: target.main,
		}));
		const context = {
			...facts,
			terminalsKnown: true,
			visible: view.visible ?? [],
			dirtyEditors: view.dirtyEditors ?? [],
			dismissed: await this.#dismissed(),
			keepIgnored: view.keepIgnored !== false,
		};
		const params = { worktrees, context };
		return this.#deps.call
			? this.#deps.call<CleanupScan>("disk.cleanupScan", params, SCAN_TIMEOUT_MS)
			: coreGit<CleanupScan>("disk.cleanupScan", params, 1, SCAN_TIMEOUT_MS);
	}

	/** Automatic cleanup's rules and runs; null when this computer has none or the core cannot answer. */
	async autoCleanup(): Promise<AutoCleanupReport | null> {
		try {
			return (await this.#deps.autoCleanup?.report()) ?? null;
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

	/** The last measured size of each workspace folder. */
	measuredSizes(): Map<string, number> {
		return new Map((this.#snapshot?.analysis.worktrees ?? []).map(row => [row.path, row.sizeBytes]));
	}

	/** Which workspaces could go and what keeps each (reads only); null when the scan failed. */
	async cleanup(view: ResourcesCleanupView): Promise<CleanupScan | null> {
		try {
			return await this.#scanCleanup(await this.#deps.spaceTargets(), view);
		} catch (error) {
			this.#deps.log("cleanup scan failed", { error: error instanceof Error ? error.message : String(error) });
			return null;
		}
	}

	/** One workspace read fresh; null when it is not one this computer knows. */
	async #candidate(path: string, view: ResourcesCleanupView): Promise<CleanupCandidate | null> {
		const target = (await this.#deps.spaceTargets()).find(entry => entry.path === path);
		if (!target) return null;
		return (await this.#scanCleanup([target], view)).candidates[0] ?? null;
	}

	/**
	 * One action the person confirmed in the page. Every refusal says why; nothing here acts without the person.
	 * `from.page`: a paired phone's page asked; it never starts an automatic cleanup run (O5).
	 */
	async act(action: ResourcesAction, from: { page?: boolean } = {}): Promise<ResourcesActionResult> {
		try {
			switch (action.kind) {
				case "cleanupRules":
				case "cleanupProject":
				case "cleanupRunNow":
				case "cleanupPreviewSeen": {
					const runner = this.#deps.autoCleanup;
					if (!runner) return { kind: "failed", message: "Automatic cleanup is not on this computer." };
					// A paired phone's page neither runs the rules nor changes them (a change runs them 10 s later), nor
					// counts as the person having seen the first preview on this computer.
					if (from.page) return { kind: "failed", message: "Automatic cleanup is set on the computer itself." };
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
				case "closePty":
					if (from.page) return { kind: "failed", message: "Close this terminal on its host computer." };
					await this.#call(
						"procs.closePty",
						{ host: this.#deps.terminalHost?.(), id: action.id, incarnation: action.incarnation },
						READ_TIMEOUT_MS,
					);
					return { kind: "ptyClosed" };
				case "endSession":
				case "endAll": {
					const live = this.#deps.liveTags();
					// The session's omp is the host's own record for that tag, never a pid the page held (it may have
					// restarted under the same tag since); End all ends only tags this app wrote.
					const ompPid = action.kind === "endSession" ? this.#deps.ompPidOf?.(action.tag) : undefined;
					const params =
						action.kind === "endAll"
							? { live, owned: this.#deps.ownedTags?.() ?? [] }
							: {
									tag: action.tag,
									live,
									picked: action.picked,
									...(ompPid !== undefined ? { ompPid } : {}),
								};
					const method = action.kind === "endAll" ? "procs.endAll" : "procs.endSession";
					const report = await this.#call<{
						ended: Array<{ pid: number; name: string; bytes: number; forced: boolean }>;
						left: Array<{ pid: number; name: string }>;
					}>(method, params, 30_000);
					this.#deps.log("ended", { kind: action.kind, ended: report.ended.length, left: report.left.length });
					return { kind: "ended", ended: report.ended, left: report.left };
				}
				case "dismiss": {
					const kept = new Set(await this.#dismissed());
					if (action.dismissed) kept.add(action.path);
					else kept.delete(action.path);
					await fs.mkdir(dirname(this.dismissedFile), { recursive: true });
					await fs.writeFile(this.dismissedFile, JSON.stringify([...kept]));
					return { kind: "dismissed", path: action.path, dismissed: action.dismissed };
				}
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

	/** Resolves once a measurement started by `space(true)` ended (tests). */
	async settled(): Promise<void> {
		await this.#scan;
	}

	async #measure(): Promise<void> {
		const started = performance.now();
		try {
			const worktrees = await this.#deps.spaceTargets();
			const snapshot = await this.#call<SpaceSnapshot>(
				"disk.spaceScan",
				{ worktrees, snapshot: this.snapshotFile, history: { ompSessions: this.#deps.ompSessions() } },
				SCAN_TIMEOUT_MS,
			);
			this.#snapshot = snapshot;
			this.#deps.log("space", {
				ms: Math.round(performance.now() - started),
				scanMs: snapshot.analysis.ms,
				historyMs: snapshot.history?.ms ?? 0,
				worktrees: snapshot.analysis.worktreeCount,
				unavailable: snapshot.analysis.unavailableWorktreeCount,
				bytes: snapshot.analysis.totalBytes,
			});
		} catch (error) {
			this.#error = error instanceof Error ? error.message : String(error);
			this.#deps.log("space failed", { error: this.#error });
		}
	}
}
