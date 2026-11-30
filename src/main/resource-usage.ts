/**
 * The status bar's Resources popover on this computer (after Orca's resource usage and workspace space panels,
 * stablyai/orca `components/status-bar/{resources,workspace-storage}/*` at d75eb51c, MIT; re-implemented): what each
 * workspace and chat holds in memory (`procs.workspaceFootprints`) and what each workspace takes on disk
 * (`disk.spaceScan`, kept in `<userData>/disk-care/space.json`). Everything here reads; nothing removes, ends or
 * sleeps anything.
 *
 * Memory: main names the live sessions (their tag, folder, omp and the tab's title) and the workspaces it knows
 * (the last space measurement's worktrees and the sidebar's projects); the core attributes the processes in one scan
 * and keeps the short history. Disk: one measurement at a time; a call asking for one while one runs joins it, and
 * the answer is always the kept measurement with whether one runs now, so the page polls instead of waiting.
 */
import { join } from "node:path";
import type { SpaceTarget } from "../shared/disk-care";
import type { ResourceUsage, SessionUse, SpaceSnapshot, SpaceState } from "../shared/ipc-types";
import { core } from "./core/process";
import type { SessionFootprintsMeta } from "./session-processes";

/** A whole measurement may take this long (the walk's own deadline is an hour). */
const SCAN_TIMEOUT_MS = 60 * 60_000;
const READ_TIMEOUT_MS = 15_000;

/** What `resources:read` reads from: each session (the board), and the status bar's two views. */
export interface ResourcesReader {
	use(): Promise<SessionUse[] | null>;
	workspaces(): Promise<ResourceUsage | null>;
	space(scan: boolean): Promise<SpaceState>;
}

/**
 * `resources:read`'s answer for its view: none = each session (All sessions › Resources), `"workspaces"` = memory per
 * workspace and chat, `{ space: true, scan }` = disk space per workspace. Anything else reads as none.
 */
export async function readResources(
	view: unknown,
	resources: ResourcesReader | undefined,
): Promise<SessionUse[] | ResourceUsage | SpaceState | null> {
	if (view === "workspaces") return (await resources?.workspaces()) ?? null;
	if (typeof view === "object" && view !== null && (view as { space?: unknown }).space === true) {
		const scan = (view as { scan?: unknown }).scan === true;
		return (await resources?.space(scan)) ?? { snapshot: null, scanning: false };
	}
	return (await resources?.use()) ?? null;
}

export interface ResourceUsageDeps {
	userData: string;
	/** omp's session folder, measured as the agents' history. */
	ompSessions(): string;
	/** Each live session of this computer. */
	sessions(): SessionFootprintsMeta[];
	/** This computer's tabs with their omp's pid and title. */
	tabs(): Array<{ tabId: string; pid?: number; label: string }>;
	/** The sidebar's project folders. */
	projects(): readonly string[];
	/** The folders to measure. */
	spaceTargets(): Promise<SpaceTarget[]>;
	/** The process the app runs as: the shell's when main runs under it. */
	appPid(): number;
	log(message: string, details: Record<string, unknown>): void;
	/** Test seam. */
	call?<T>(method: string, params: unknown, timeoutMs: number): Promise<T>;
}

export class ResourceUsageService {
	readonly #deps: ResourceUsageDeps;
	#snapshot: SpaceSnapshot | null = null;
	#snapshotRead = false;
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
	async workspaces(): Promise<ResourceUsage | null> {
		const tabs = this.#deps.tabs();
		const sessions = this.#deps.sessions().map(session => {
			const tab = session.ompPid === undefined ? undefined : tabs.find(entry => entry.pid === session.ompPid);
			return tab ? { ...session, tabId: tab.tabId, label: tab.label } : session;
		});
		const workspaces: Array<{ path: string; name?: string; repo?: string; repoName?: string }> = [];
		for (const worktree of this.#snapshot?.analysis.worktrees ?? []) {
			workspaces.push({
				path: worktree.path,
				...(worktree.name ? { name: worktree.name } : {}),
				...(worktree.repo ? { repo: worktree.repo } : {}),
				...(worktree.repoName ? { repoName: worktree.repoName } : {}),
			});
		}
		for (const folder of this.#deps.projects()) workspaces.push({ path: folder });
		try {
			return await this.#call<ResourceUsage>(
				"procs.workspaceFootprints",
				{ sessions, workspaces, appPid: this.#deps.appPid(), topPerSession: 16 },
				READ_TIMEOUT_MS,
			);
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
