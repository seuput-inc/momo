/**
 * Disk care: Momo keeps the disk it fills in check by itself, losing nothing. One run, at launch (2 minutes in,
 * unless a run ended within the last 20 hours) and then daily, or when the person presses Clean up / an agent asks:
 *
 * 1. Build output and dependencies of idle worktrees: a linked worktree (no open tab on any device) that no one
 *    changed for `DISK_CARE_ARTIFACT_IDLE_DAYS` and no running process works in loses every ignored entry its project
 *    makes again (the core's rule table, `crates/core/src/disk/regenerable.rs`). This is most of `~/.omp/wt`, and of
 *    the worktrees agents make with a plain `git worktree add` anywhere else: every linked worktree git lists for a
 *    repository this computer knows (the sidebar's projects, the repositories of the `gui-` folders) is read, wherever
 *    its folder is. The main checkout is never touched, and steps 2 and 3 remove only Momo's own `gui-` worktrees:
 *    a folder a person made by hand is never removed.
 * 2. Landed worktrees: the Work tree view's rule (`sweepLandedWorktrees`), branch kept, now with the private archive
 *    of what no tool makes again first (git's removal deletes ignored files).
 * 3. Idle worktrees with unlanded work: untouched for `DISK_CARE_REMOVE_IDLE_DAYS`, no process inside, no half-done
 *    rebase or merge, not locked: saved to a branch and the private archive, then the folder goes
 *    (`saveAndRemoveWorktree`); the Work tree view restores it.
 * 4. The app's HTTP cache past `HTTP_CACHE_MAX_BYTES` (update downloads filled it) is cleared through Electron.
 * 5. Closed sessions' scratch folders (`scratch.ts`): whole once their sessions are gone, else what no reply shows
 *    once idle `DISK_CARE_ARTIFACT_IDLE_DAYS` with no tab on their tag and no process carrying it.
 * 6. The tools' caches (`disk/cache_policy.rs`: Bun's install cache, Bun's runtime transpiler cache, npm's cache), each
 *    cleared past its own bound while no process that needs it runs.
 * 7. Generated input lists and hash caches of idle checks. Their verdicts and diagnostics stay.
 *
 * Left to stock or alone, by measurement (AGENTS.md › Disk care): omp logs (stock prunes to one per process and day
 * over five days), sessions (never deleted, stock has no compressed form), the stats database (stock has no
 * retention). Where this platform cannot tell which processes work in a folder (Windows), steps 1 and 3 keep
 * everything. Every action is one `disk-care` line in gui-runtime.jsonl.
 */

import * as path from "node:path";
import {
	DISK_CARE_ARTIFACT_IDLE_DAYS,
	DISK_CARE_REMOVE_IDLE_DAYS,
	type DiskCareActionKind,
	type DiskCareRunSummary,
	type DiskCareState,
	type DiskCareTrigger,
	type DiskUsage,
	type SpaceTarget,
} from "../../shared/disk-care";
import type { RpcOrphanWorktree } from "../../shared/rpc-types";
import { CorePort } from "../core/ports";
import { CoreError, core } from "../core/process";
import { primaryRoot } from "../local/git/changes";
import { coreGit, coreHeld, withRepoLock } from "../local/git/exec";
import {
	linkedWorktreePaths,
	linkedWorktrees,
	listAllOrphans,
	type OrphanDeps,
	type OrphanListing,
	orphanRepositories,
	sweepLandedWorktrees,
	sweepLeftBehind,
} from "../worktree-orphans";
import { withRemovalClaim } from "../worktree-removals";
import { type CacheHolds, type CacheTools, cacheHolds, clearCache, type LocatedCache, locateCaches } from "./caches";
import {
	archiveBeforeRemove,
	dropArtifacts,
	KeepWorktree,
	type SavedWorktreeStore,
	saveAndRemoveWorktree,
} from "./saved-worktrees";
import type { ScratchCare } from "./scratch";
import { diskBytes, TreeSizes } from "./tree-sizes";
import {
	inProgressOperation,
	lastActivity,
	processInside,
	processWorkingFolders,
	readWorktreeFiles,
	type WorktreeFiles,
	worktreeHead,
} from "./worktree-facts";

const DAY_MS = 24 * 60 * 60_000;
export const DISK_CARE_FIRST_DELAY_MS = 2 * 60_000;
export const DISK_CARE_INTERVAL_MS = DAY_MS;
/** A launch within this long of the last run's end does not run again; the daily timer comes due instead. */
const LAUNCH_THROTTLE_MS = 20 * 60 * 60_000;
export const HTTP_CACHE_MAX_BYTES = 256 * 1024 * 1024;
/** A removal's whole move-aside, unregister and delete (a big `node_modules` takes a while to delete). */
const SLOW_REMOVAL_MS = 10 * 60_000;

/** What `disk.removeWorkspace` answers. */
export interface RemovedWorkspace {
	path: string;
	branch: string | null;
	branchDeleted: boolean;
}

export interface DiskCareDeps extends OrphanDeps {
	userData: string;
	saved: SavedWorktreeStore;
	clearHttpCache(): Promise<void>;
	/** The folder holding the HTTP cache `clearHttpCache` clears (`session.getCachePath()`), read when the step runs. */
	httpCachePath(): string;
	/** The sessions' scratch folders; absent: none kept (tests of the other steps). */
	scratch?: Pick<ScratchCare, "root" | "sweep">;
	checkInputs?: boolean;
	/** How the cache step finds, asks and runs the tools whose caches it bounds. */
	cacheTools: CacheTools;
	/** Tests can fill the real caches' bounds with small files. */
	cacheMaxBytes?: number;
	log(message: string, details: Record<string, unknown>): void;
	broadcast(state: DiskCareState): void;
	/** Runs by itself (a packaged app outside tests); the button and agent work either way. */
	automatic: boolean;
	/**
	 * Worktree steps run. Only where the open tabs this process sees are the app's (the packaged app outside tests,
	 * or a test that owns its worktrees): a dev or test instance would take the real app's worktrees for orphans.
	 */
	worktrees: boolean;
	now?: () => number;
	/** Test seams. */
	processFolders?: () => Promise<string[] | null>;
}

/** What the artifacts step read of a worktree before any claim. */
interface PreRead {
	files: WorktreeFiles;
	/** Days idle, when read and nothing was dropped since. */
	idleDays?: number;
}

const errorText = (error: unknown): string => (error instanceof Error ? error.message : String(error));

class RunTally {
	readonly actions = new Map<DiskCareActionKind, { count: number; bytes: number }>();
	kept = 0;
	failed = 0;

	add(kind: DiskCareActionKind, bytes: number): void {
		const total = this.actions.get(kind) ?? { count: 0, bytes: 0 };
		total.count++;
		total.bytes += bytes;
		this.actions.set(kind, total);
	}
}

export class DiskCare {
	readonly #deps: DiskCareDeps;
	readonly #now: () => number;
	#timer: NodeJS.Timeout | undefined;
	#running: Promise<DiskCareState> | null = null;
	#stopped = false;
	#usage: DiskUsage | null = null;
	#lastRun: DiskCareRunSummary | null = null;

	constructor(deps: DiskCareDeps) {
		this.#deps = deps;
		this.#now = deps.now ?? Date.now;
	}

	state(): DiskCareState {
		return {
			running: this.#running !== null,
			usage: this.#usage,
			lastRun: this.#lastRun,
			automatic: this.#deps.automatic,
		};
	}

	/**
	 * What the storage panel measures (read only): each repository this computer knows (the ones Disk care reads and
	 * the sidebar's projects) as its main checkout and every linked worktree git lists for it, then the sidebar's
	 * project folders that are no repository. A repository whose listing fails still gives its main checkout.
	 */
	async spaceTargets(): Promise<SpaceTarget[]> {
		const found = await orphanRepositories(this.#deps).catch(() => ({
			repos: [] as string[],
			known: [] as string[],
		}));
		const targets: SpaceTarget[] = [];
		const seen = new Set<string>();
		const add = (target: SpaceTarget): void => {
			const key = path.resolve(target.path).toLowerCase();
			if (seen.has(key)) return;
			seen.add(key);
			targets.push(target);
		};
		for (const repo of new Set([...found.repos, ...found.known])) {
			const primary = await primaryRoot(repo).catch(() => null);
			if (!primary) continue;
			const repoName = path.basename(primary);
			add({ id: primary, path: primary, repo: primary, repoName, main: true });
			// Every linked worktree, open ones too (they are measured, and the cleanup scan reads why they stay).
			const linked = (await linkedWorktrees(primary).catch(() => null)) ?? [];
			for (const worktree of linked)
				add({
					id: worktree.path,
					path: worktree.path,
					repo: primary,
					repoName,
					...(worktree.branch ? { branch: worktree.branch } : {}),
					main: false,
				});
		}
		for (const folder of this.#deps.projects?.() ?? []) {
			const inside = targets.some(target => {
				const relative = path.relative(target.path, folder);
				return relative === "" || (!relative.startsWith("..") && !path.isAbsolute(relative));
			});
			if (!inside) add({ id: folder, path: folder, main: true });
		}
		return targets;
	}

	/** Where removals in flight are written (`disk/removal.rs`). */
	get removalLedger(): string {
		return path.join(this.#deps.userData, "disk-care", "removals.json");
	}

	/**
	 * Removes one workspace for real (Orca's workspace removal; nothing is saved: a removed workspace cannot be brought
	 * back, the owner's rule). `blocked` names what keeps it now (the cleanup scan of this one workspace), read under
	 * the repository lock and the removal claim right before the core moves the folder aside, unregisters it and
	 * deletes it (`disk.removeWorkspace`). A merged branch goes with it when `deleteBranch`; any other branch stays.
	 * Unless `force` (the person's second confirm), git status must be empty right before. Anything found keeps it.
	 */
	async removeWorkspace(
		target: { path: string; primary: string; branch: string | null; deleteBranch: boolean; force: boolean },
		blocked: () => Promise<string[]>,
	): Promise<RemovedWorkspace> {
		return withRepoLock(target.primary, () =>
			withRemovalClaim(target.path, this.#deps.openFolders, async () => {
				const now = await blocked();
				if (now.length > 0) throw new KeepWorktree(`kept by ${now.join(", ")}`);
				try {
					return await coreGit<RemovedWorkspace>(
						"disk.removeWorkspace",
						{ ledger: this.removalLedger, ...target, branch: target.branch ?? undefined },
						1,
						SLOW_REMOVAL_MS,
					);
				} catch (error) {
					if (error instanceof CoreError && (error.code === "dirty" || error.code === "busy"))
						throw new KeepWorktree(error.message);
					throw error;
				}
			}),
		);
	}

	/** Finishes removals an ended app left half done (`disk.finishRemovals`): at start and before each cleanup run. */
	async finishRemovals(): Promise<number> {
		return coreGit<number>("disk.finishRemovals", { ledger: this.removalLedger }, 1, SLOW_REMOVAL_MS).catch(() => 0);
	}

	/** Reads the last run and measurement an earlier launch kept; then the first run, unless one ran lately. */
	async start(): Promise<void> {
		this.#stopped = false;
		await this.finishRemovals();
		const kept = await coreHeld<Pick<DiskCareState, "usage" | "lastRun">>(
			"disk.readRunState",
			{ profile: this.#deps.userData },
			60_000,
		).catch(() => ({ usage: null, lastRun: null }));
		this.#usage = kept.usage;
		this.#lastRun = kept.lastRun;
		if (!this.#deps.automatic) return;
		const since = this.#lastRun ? this.#now() - this.#lastRun.endedAt : Number.POSITIVE_INFINITY;
		const recent = since < LAUNCH_THROTTLE_MS;
		this.#schedule(
			recent ? Math.max(DISK_CARE_FIRST_DELAY_MS, DISK_CARE_INTERVAL_MS - since) : DISK_CARE_FIRST_DELAY_MS,
			recent ? "daily" : "launch",
		);
	}

	stop(): void {
		this.#stopped = true;
		clearTimeout(this.#timer);
		this.#timer = undefined;
	}

	/** One run now; joins one already going. Resolves with the state once it ended. */
	run(trigger: DiskCareTrigger): Promise<DiskCareState> {
		if (this.#running) return this.#running;
		const running = this.#run(trigger).finally(() => {
			this.#running = null;
			this.#deps.broadcast(this.state());
		});
		this.#running = running;
		this.#deps.broadcast(this.state());
		return running;
	}

	#schedule(ms: number, trigger: DiskCareTrigger): void {
		clearTimeout(this.#timer);
		if (this.#stopped) return;
		this.#timer = setTimeout(() => {
			// The next run is due whatever became of this one.
			const next = () => this.#schedule(DISK_CARE_INTERVAL_MS, "daily");
			this.run(trigger).then(next, next);
		}, ms);
		this.#timer.unref?.();
	}

	async #run(trigger: DiskCareTrigger): Promise<DiskCareState> {
		const startedAt = this.#now();
		const tally = new RunTally();
		const step = async (name: string, work: () => Promise<void>): Promise<void> => {
			try {
				await work();
			} catch (error) {
				tally.failed++;
				this.#deps.log("failed", { step: name, error: errorText(error) });
			}
		};
		const folders = await (this.#deps.processFolders ?? processWorkingFolders)();
		let worktreeRoot: string | null = null;
		await step("worktrees", async () => {
			const { root, repos, known } = await orphanRepositories(this.#deps);
			worktreeRoot = root;
			if (!this.#deps.worktrees) return;
			const preRead = await this.#artifacts(known, folders, tally);
			// One reading of every orphan's state for both steps after the artifacts went (dropping them can leave a
			// worktree clean): it only picks candidates, each removal reads its worktree again under its locks.
			const listed = await listAllOrphans(this.#deps, { root, repos });
			const removed = await this.#landed(listed, folders, tally);
			const left = listed.repos.flatMap(entry => entry.worktrees).filter(orphan => !removed.has(orphan.path));
			await this.#saveIdle(left, preRead, folders, tally);
		});
		await step("worktree-left-behind", async () => {
			if (!this.#deps.worktrees) return;
			for (const swept of await sweepLeftBehind(this.#deps.openFolders)) {
				if (swept.outcome === "removed") this.#deps.log("worktree-left-behind", { path: swept.path });
				else if (swept.outcome === "kept") this.#kept(tally, swept.path, swept.reason);
			}
		});
		await step("scratch", async () => {
			// As the worktree steps: only where the tabs this process sees are the app's.
			if (!this.#deps.scratch || !this.#deps.worktrees) return;
			const swept = await this.#deps.scratch.sweep();
			for (const bytes of swept.removed) tally.add("scratch", bytes);
			tally.kept += swept.kept;
			tally.failed += swept.failed;
		});
		if (this.#deps.checkInputs) {
			await step("check-inputs", async () => {
				const bytes = await coreHeld<number>("disk.pruneCheckInputs", {}, 60 * 60_000);
				if (bytes > 0) {
					tally.add("check-inputs", bytes);
					this.#deps.log("check-inputs", { bytes });
				}
			});
		}
		// One reading of the measured folders per run, kept for the next: what did not change is not read again.
		const sizes = new TreeSizes(path.join(this.#deps.userData, "disk-care", "sizes.json"), this.#now);
		await sizes.load();
		await step("http-cache", () => this.#httpCache(sizes, tally));
		let caches: LocatedCache[] = [];
		await step("caches", async () => {
			caches = await locateCaches(this.#deps.cacheTools);
			await this.#caches(caches, sizes, tally);
		});
		await step("usage", async () => {
			const started = performance.now();
			this.#usage = await sizes.usage({
				userData: this.#deps.userData,
				worktreeRoot: worktreeRoot ?? path.join(this.#deps.userData, "no-worktrees"),
				caches,
				checks: this.#deps.checkInputs,
				...(this.#deps.scratch ? { scratchRoot: this.#deps.scratch.root } : {}),
			});
			await sizes.save();
			this.#deps.log("usage", {
				ms: Math.round(performance.now() - started),
				reused: sizes.reused,
				lstat: sizes.work.lstat,
				readdir: sizes.work.readdir,
			});
		});
		const actions = [...tally.actions].map(([kind, total]) => ({ kind, ...total }));
		this.#lastRun = {
			trigger,
			startedAt,
			endedAt: this.#now(),
			freedBytes: actions.reduce((sum, action) => sum + action.bytes, 0),
			actions,
			kept: tally.kept,
			failed: tally.failed,
		};
		this.#deps.log("run", {
			...this.#lastRun,
			actions: actions.map(a => `${a.kind}:${a.count}:${a.bytes}`).join(" "),
		});
		await coreHeld<void>(
			"disk.saveRunState",
			{ profile: this.#deps.userData, state: { usage: this.#usage, lastRun: this.#lastRun } },
			60_000,
		);
		return { ...this.state(), running: false };
	}

	/** A worktree or a cache that would have gone stays: counted in the run's summary, its reason in the log. */
	#kept(tally: RunTally, target: string, reason: string): void {
		tally.kept++;
		this.#deps.log("kept", { path: target, reason });
	}

	/** Days since anyone changed anything in the worktree. */
	async #idleDays(worktree: string, files: WorktreeFiles): Promise<number> {
		return (this.#now() - (await lastActivity(worktree, files))) / DAY_MS;
	}

	/**
	 * Drops the regenerable output of idle linked worktrees of `repos`, Momo's or not. Returns what it read of each worktree before any claim, for the save step's
	 * pre-filter: the files, and the idle days when nothing was dropped (a drop writes the worktree's folder).
	 */
	async #artifacts(
		repos: readonly string[],
		folders: string[] | null,
		tally: RunTally,
	): Promise<Map<string, PreRead>> {
		const preRead = new Map<string, PreRead>();
		const paths: string[] = [];
		for (const repo of repos) paths.push(...((await linkedWorktreePaths(repo, this.#deps).catch(() => null)) ?? []));
		for (const worktree of paths) {
			// A worktree git cannot read (a broken checkout) is left alone, as the orphan listing leaves it out.
			const files = await readWorktreeFiles(worktree).catch(() => null);
			if (!files) continue;
			const read: PreRead = { files };
			preRead.set(worktree, read);
			try {
				if (![...files.ignored, ...files.untracked].some(entry => entry.regenerable)) continue;
				read.idleDays = await this.#idleDays(worktree, files);
				if (read.idleDays < DISK_CARE_ARTIFACT_IDLE_DAYS) continue;
				if (processInside(worktree, folders)) {
					this.#kept(tally, worktree, folders === null ? "process check unavailable" : "a process works in it");
					continue;
				}
				const dropped = await withRemovalClaim(worktree, this.#deps.openFolders, async () => {
					// Read again under the claim: what a tab or tool changed since is judged afresh.
					const operation = await inProgressOperation(worktree);
					if (operation) throw new KeepWorktree(`a git operation is half done (${operation})`);
					const fresh = await readWorktreeFiles(worktree);
					if ((await this.#idleDays(worktree, fresh)) < DISK_CARE_ARTIFACT_IDLE_DAYS) return [];
					return dropArtifacts(worktree, fresh);
				});
				if (dropped.length === 0) continue;
				read.idleDays = undefined;
				const bytes = dropped.reduce((sum, entry) => sum + entry.bytes, 0);
				tally.add("artifacts", bytes);
				this.#deps.log("artifacts", {
					path: worktree,
					bytes,
					entries: dropped.map(entry => `${entry.path} (${entry.reason})`).join(", "),
				});
			} catch (error) {
				read.idleDays = undefined;
				if (error instanceof KeepWorktree) {
					this.#kept(tally, worktree, error.message);
					continue;
				}
				tally.failed++;
				this.#deps.log("failed", { step: "artifacts", path: worktree, error: errorText(error) });
			}
		}
		return preRead;
	}

	/** The landed sweep over `listed`; returns the paths it removed. */
	async #landed(listed: OrphanListing, folders: string[] | null, tally: RunTally): Promise<Set<string>> {
		const bytesByPath = new Map<string, number>();
		// The landed sweep keeps its shipped rule where processes cannot be told (Windows); git never forces it.
		const prepare = archiveBeforeRemove(this.#deps.saved, folders, bytesByPath);
		const report = await sweepLandedWorktrees(this.#deps, { prepare, listed });
		for (const worktree of report.removed) {
			const bytes = bytesByPath.get(worktree.path) ?? 0;
			tally.add("worktree-landed", bytes);
			this.#deps.log("worktree-landed", { ...worktree, bytes, branchKept: true });
		}
		for (const worktree of report.kept) if (worktree.reason) this.#kept(tally, worktree.path, worktree.reason);
		for (const failure of report.failed) {
			tally.failed++;
			this.#deps.log("failed", { step: "worktree-landed", ...failure });
		}
		return new Set(report.removed.map(worktree => worktree.path));
	}

	async #saveIdle(
		orphans: readonly RpcOrphanWorktree[],
		preRead: ReadonlyMap<string, PreRead>,
		folders: string[] | null,
		tally: RunTally,
	): Promise<void> {
		for (const orphan of orphans) {
			if (orphan.state !== "unlanded" && orphan.state !== "dirty") continue;
			try {
				// A pre-filter only: the claimed read below judges again.
				const read = preRead.get(orphan.path);
				const idleDays =
					read?.idleDays ??
					(await this.#idleDays(orphan.path, read?.files ?? (await readWorktreeFiles(orphan.path))));
				if (idleDays < DISK_CARE_REMOVE_IDLE_DAYS) continue;
				if (processInside(orphan.path, folders)) {
					this.#kept(tally, orphan.path, folders === null ? "process check unavailable" : "a process works in it");
					continue;
				}
				const operation = await inProgressOperation(orphan.path);
				if (operation) {
					this.#kept(tally, orphan.path, `a git operation is half done (${operation})`);
					continue;
				}
				const bytes = await diskBytes(orphan.path);
				const record = await withRepoLock(orphan.repo, () =>
					withRemovalClaim(orphan.path, this.#deps.openFolders, async () => {
						const fresh = await readWorktreeFiles(orphan.path);
						const stamp = await lastActivity(orphan.path, fresh);
						if ((this.#now() - stamp) / DAY_MS < DISK_CARE_REMOVE_IDLE_DAYS)
							throw new KeepWorktree("it changed since it was judged idle");
						const head = await worktreeHead(orphan.path);
						// Right before the folder goes: the same status, HEAD and operation state, no process inside, and
						// no file (tracked, untracked or an archived ignored one), index, reflog or session written since
						// the save read it. The status alone misses a second edit of an already modified file.
						// The slow process read first, the file stamps last, closest to the removal.
						const stillSame = async (): Promise<boolean> => {
							if (processInside(orphan.path, await (this.#deps.processFolders ?? processWorkingFolders)()))
								return false;
							if ((await inProgressOperation(orphan.path)) !== null) return false;
							if ((await worktreeHead(orphan.path)) !== head) return false;
							const now = await readWorktreeFiles(orphan.path);
							return now.fingerprint === fresh.fingerprint && (await lastActivity(orphan.path, now)) <= stamp;
						};
						return saveAndRemoveWorktree(
							{
								path: orphan.path,
								primary: orphan.repo,
								branch: orphan.branch,
								unlanded: orphan.commitsAhead > 0 || orphan.state === "unlanded",
							},
							fresh,
							this.#deps.saved,
							stillSame,
						);
					}),
				);
				tally.add("worktree-saved", bytes);
				this.#deps.log("worktree-saved", {
					path: record.path,
					branch: record.branch,
					savedBranch: record.savedBranch,
					head: record.head,
					archivedFiles: record.archivedFiles,
					bytes,
					restore: `git worktree add ${record.path} ${record.savedBranch ?? record.branch ?? record.head}`,
				});
			} catch (error) {
				if (error instanceof KeepWorktree) this.#kept(tally, orphan.path, error.message);
				else {
					tally.failed++;
					this.#deps.log("failed", { step: "worktree-saved", path: orphan.path, error: errorText(error) });
				}
			}
		}
	}

	async #httpCache(sizes: TreeSizes, tally: RunTally): Promise<void> {
		// Chromium rewrites its cache index in place: read in full (it is inside userData, which is too).
		const bytes = await sizes.bytes(this.#deps.httpCachePath(), { reuse: false });
		if (bytes <= HTTP_CACHE_MAX_BYTES) return;
		await this.#deps.clearHttpCache();
		tally.add("http-cache", bytes);
		this.#deps.log("http-cache", { bytes });
	}

	/** Each cache past its bound is cleared, unless a process that needs it runs; one that fails stops no other. */
	async #caches(caches: readonly LocatedCache[], sizes: TreeSizes, tally: RunTally): Promise<void> {
		// Listed once, and only when a cache past its bound asks.
		let listed: Promise<CacheHolds> | undefined;
		for (const located of caches) {
			const { cache, dir } = located;
			try {
				const bytes = await sizes.bytes(dir);
				if (bytes <= (this.#deps.cacheMaxBytes ?? cache.maxBytes)) continue;
				if (cache.checkProcesses) listed ??= cacheHolds(this.#deps.cacheTools);
				const reason =
					(cache.checkProcesses && listed ? (await listed)[cache.part] : null) ??
					(await clearCache(located, this.#deps.cacheTools));
				if (reason !== null) {
					this.#kept(tally, dir, reason);
					continue;
				}
				// What a running process held open stayed: the bytes that went, not the bytes there were.
				const freed = Math.max(0, bytes - (await diskBytes(dir)));
				tally.add(cache.action, freed);
				this.#deps.log(cache.action, { path: dir, bytes: freed });
			} catch (error) {
				tally.failed++;
				this.#deps.log("failed", { step: cache.action, path: dir, error: errorText(error) });
			}
		}
	}
}

/** IPC for the renderer: `disk-care:get-state` and `disk-care:run` route directly from tauri-shell to momo-core. */
export function registerDiskCareIpc(care: Pick<DiskCare, "state" | "run">): void {
	const port = new CorePort({
		getState: () => care.state(),
		run: () => care.run("user"),
	});
	const connect = () => {
		void core()
			.call("disk.carePort", { port: port.id })
			.catch(() => {});
	};
	connect();
	core().on("ready", connect);
}
