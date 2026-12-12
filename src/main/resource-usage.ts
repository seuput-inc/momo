/**
 * The status bar's Resources popover on this computer (after Orca's resource usage and workspace space panels,
 * stablyai/orca `components/status-bar/{resources,workspace-storage}/*` at d75eb51c, MIT; re-implemented): what each
 * workspace and chat holds in memory (`procs.workspaceFootprints`) and what each workspace takes on disk
 * (`disk.spaceScan`, kept in `<userData>/disk-care/space.json`). The core owns the page actions and the sleep and process controls.
 *
 * Main supplies the live tag ledger, hosted labels and known workspaces. The core matches local tabs to the
 * sessions, attributes processes in one scan and keeps the short history. Disk measurements are shared across
 * callers. The page gets the kept snapshot and whether a scan is running so it can poll without waiting.
 */

import { promises as fs } from "node:fs";
import { join } from "node:path";
import type { SpaceTarget } from "../shared/disk-care";
import type { CleanupBlocker } from "../shared/ipc-types";

import { core } from "./core/process";
import type { RemovalRequest, RemovedWorkspace } from "./disk/care";
import type { CleanupRunner } from "./disk/cleanup-runner";
import { KeepWorktree } from "./disk/saved-worktrees";

import type { RuntimeLogContext } from "./runtime-log-core";
import type { SessionFootprintsMeta } from "./session-processes";

/** A whole measurement may take this long (the walk's own deadline is an hour). */
const SCAN_TIMEOUT_MS = 60 * 60_000;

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
	/** The repository's archive hook, run before a person's Delete; its refusal in words, or null. */
	archiveHookRefusal(primary: string, worktree: string): Promise<string | null>;
	/** The saved records of an earlier Momo (`SavedWorktreeStore.dir`): a worktree one names is never removed. */
	savedDir?(): string;
	/** The tags this app's session-processes.json wrote: End all ends no other app's. */
	ownedTags?(): string[];
	log(message: string, details: Record<string, unknown>): void;
	/** The automatic cleanup rules (`disk/cleanup-runner.ts`); absent: none on this computer. */
	autoCleanup?: Pick<CleanupRunner, "reportFacts" | "settingsChanged" | "run">;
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

	/** The catalog, live guards and scheduler shared with automatic Disk care. */
	diskHandlers() {
		return {
			targets: () => this.targets(),
			cleanupContext: () => this.cleanupContext(),
			cleanupRuntime: () => this.cleanupRuntime(),
			settingsChanged: () => this.#deps.autoCleanup?.settingsChanged(),
			cleanupNow: () => this.#deps.autoCleanup?.run("run-now"),
			claim: ({ request, view }: { request: RemovalRequest; view: { approved?: string[] } }) =>
				this.#claim(request, view),
		};
	}

	/** Only DiskCare can exclude other users of the worktree until the removal is complete. */
	async #claim(
		request: RemovalRequest,
		view: { approved?: string[] },
	): Promise<{ removed: RemovedWorkspace } | { kept: { blockers: CleanupBlocker[]; reason: string } }> {
		const { path, primary } = request.expect;
		const hook = await this.#deps.archiveHookRefusal(primary, path);
		if (hook) return { kept: { blockers: ["archive-hook"], reason: hook } };
		const blocked = async () =>
			(await core().call<CleanupBlocker[]>("procs.removalBlockers", view, { timeoutMs: SCAN_TIMEOUT_MS })).result;
		try {
			const removed = await this.#deps.removeWorkspace({ ...request, savedDir: this.#deps.savedDir?.() }, blocked);
			this.#deps.log("workspace removed", {
				path: removed.path,
				branch: removed.branch,
				branchDeleted: removed.branchDeleted,
				forced: request.approved ? view.approved?.join(",") || "work" : undefined,
			});
			return { removed };
		} catch (error) {
			if (error instanceof KeepWorktree) {
				const now = await blocked().catch(() => []);
				return { kept: { blockers: now, reason: error.message } };
			}
			throw error;
		}
	}
}
