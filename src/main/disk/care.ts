/**
 * Disk care: Momo keeps the disk it fills in check by itself. One run, at launch (2 minutes in, unless a run ended
 * within the last 20 hours) and then daily, or when the person presses Clean up / an agent asks:
 *
 * 1. Build output and dependencies of idle worktrees: a linked worktree (no open tab on any device) that no one
 *    changed for `DISK_CARE_ARTIFACT_IDLE_DAYS` and no running process works in loses every ignored entry its project
 *    makes again (the core's rule table, `crates/base/src/disk/regenerable.rs`: a Rust `target/` by its
 *    `CACHEDIR.TAG`). Only those entries go; tracked, uncommitted and hand-made files never do. This is most of `~/.omp/wt`, and of
 *    the worktrees agents make with a plain `git worktree add` anywhere else: every linked worktree git lists for a
 *    repository this computer knows (the sidebar's projects, the repositories of the `gui-` folders) is read, wherever
 *    its folder is. The main checkout is never touched.
 * 2. Folders an omp left behind (`sweepLeftBehind`): an empty `gui-` folder stock wrote down, while still empty.
 * 3. The app's HTTP cache past `HTTP_CACHE_MAX_BYTES` (update downloads filled it) is cleared through Electron.
 * 4. Closed sessions' scratch folders (`scratch.ts`): whole once their sessions are gone, else what no reply shows
 *    once idle `DISK_CARE_ARTIFACT_IDLE_DAYS` with no tab on their tag and no process carrying it.
 * 5. The tools' caches (`disk/cache_policy.rs`: Bun's install cache, Bun's runtime transpiler cache, npm's cache), each
 *    cleared past its own bound while no process that needs it runs.
 * 6. Generated input lists and hash caches of idle checks. Their verdicts and diagnostics stay.
 * 7. Saved terminal scrollback (`termhistory.rs`) of a session that no longer exists, and any not saved for 30 days.
 * 8. What Momo left in the system's temp folder (`disk/temp_sweep.rs`: a session dump folder an hour old, an isolated
 *    setup command's log a day old), by the exact names Momo makes.
 *
 * Disk pressure: while free space on Momo's volume is under `DISK_CARE_PRESSURE_FREE_BYTES` (checked every
 * `PRESSURE_CHECK_MS`), a `pressure` run starts at once (at most one per `PRESSURE_RERUN_MS`), and any run that starts
 * under it treats a worktree idle `DISK_CARE_PRESSURE_IDLE_MS` as idle. Parallel builds' `target/` folders otherwise
 * filled a small disk for days and held every heavy command under its free-space floor.
 *
 * Whole workspaces go only by the automatic cleanup rules (`cleanup-runner.ts`, the core's `disk/rules.rs`) or the
 * person's Delete, both a real deletion (`removeWorkspace`): nothing is saved or archived on the way (the owner's
 * rule, 1 Dec 2026). Worktrees an earlier Momo saved stay restorable from the Work tree view.
 *
 * Left to stock or alone, by measurement: omp logs (stock prunes to one per process and day over five days), sessions
 * (never deleted, stock has no compressed form), the stats database (stock has no retention). Where this platform
 * cannot tell which processes work in a folder (Windows), step 1 keeps everything. Every action is one `disk-care`
 * line in gui-runtime.jsonl.
 */

import { statfs } from "node:fs/promises";
import * as path from "node:path";
import {
	DISK_CARE_ARTIFACT_IDLE_DAYS,
	DISK_CARE_PRESSURE_FREE_BYTES,
	DISK_CARE_PRESSURE_IDLE_MS,
	type DiskCareActionKind,
	type DiskCareRunSummary,
	type DiskCareState,
	type DiskCareTrigger,
	type DiskUsage,
	type SpaceTarget,
} from "../../shared/disk-care";
import type { RemovalIdentity, RemovalWork } from "../../shared/ipc-types";
import { CorePort } from "../core/ports";
import { CoreError, core } from "../core/process";
import { primaryRoot } from "../local/git/changes";
import { coreGit, coreHeld, withRepoLock } from "../local/git/exec";
import { LocalCommandError } from "../local/types";
import {
	linkedWorktreePaths,
	linkedWorktrees,
	type OrphanDeps,
	orphanRepositories,
	sweepLeftBehind,
} from "../worktree-orphans";
import { withRemovalClaim } from "../worktree-removals";
import { type CacheHolds, type CacheTools, cacheHolds, clearCache, type LocatedCache, locateCaches } from "./caches";
import { dropArtifacts, KeepWorktree } from "./saved-worktrees";
import type { ScratchCare } from "./scratch";
import { diskBytes, TreeSizes } from "./tree-sizes";
import {
	inProgressOperation,
	lastActivity,
	processInside,
	processWorkingFolders,
	readWorktreeFiles,
	type WorktreeFiles,
} from "./worktree-facts";

const DAY_MS = 24 * 60 * 60_000;
export const DISK_CARE_FIRST_DELAY_MS = 2 * 60_000;
export const DISK_CARE_INTERVAL_MS = DAY_MS;
/** A launch within this long of the last run's end does not run again; the daily timer comes due instead. */
const LAUNCH_THROTTLE_MS = 20 * 60 * 60_000;
export const HTTP_CACHE_MAX_BYTES = 256 * 1024 * 1024;
/** How often free space is read for a `pressure` run. */
export const PRESSURE_CHECK_MS = 5 * 60_000;
/** A `pressure` run waits this long after the end of the last run of any kind. */
export const PRESSURE_RERUN_MS = 30 * 60_000;
/** A removal's whole move-aside, unregister and delete (a big `node_modules` takes a while to delete). */
const SLOW_REMOVAL_MS = 10 * 60_000;

/** One removal (`disk/removal.rs` `Request`). */
export interface RemovalRequest {
	/** Who the decision judged; the removal refuses anything else. */
	expect: RemovalIdentity;
	/** Delete the branch with it, at `expect.tip` and only while its work is in the default branch. */
	deleteBranch: boolean;
	/** The person set `keepWhen: uncommitted`: ignored files do not keep it. */
	ignoredOk?: boolean;
	/** Delete anyway: exactly this work. */
	approved?: Pick<RemovalWork, "dirty" | "ignored" | "commits">;
	/** The saved records of an earlier Momo: a worktree one names is never removed. */
	savedDir?: string;
	/** The token its maker left in its git dir when the rules judged it (`disk/provenance.rs`): it must still be there. */
	makerToken?: string;
}

/** What `disk.removeWorkspace` answers. */
export interface RemovedWorkspace {
	path: string;
	branch: string | null;
	branchDeleted: boolean;
}

export interface DiskCareDeps extends OrphanDeps {
	userData: string;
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
	/** Every session file this computer has (the session index); null when it cannot be read. Absent: no step 7. */
	sessionFiles?: () => Promise<string[] | null>;
	/** Sweep the system's temp folder (step 8): the packaged app only, as a test must not touch the real one. */
	tempSweep?: boolean;
	/** Steps 7 and 8 run only once the person has seen the automatic cleanup's first preview (nothing on upgrade). */
	sweepsAllowed?: () => Promise<boolean>;
	/** Free bytes on the volume of Momo's worktrees and data; null when it cannot be read. Absent: no pressure runs. */
	freeBytes?: () => Promise<number | null>;
	/** Test seams. */
	processFolders?: () => Promise<string[] | null>;
}

/** The least free space (bytes an unprivileged process may write) of the volumes holding `folders`; null if none reads. */
export async function volumeFreeBytes(folders: readonly string[]): Promise<number | null> {
	let least: number | null = null;
	for (const folder of folders) {
		const stats = await statfs(folder).catch(() => null);
		if (!stats) continue;
		const free = Number(stats.bavail) * Number(stats.bsize);
		if (least === null || free < least) least = free;
	}
	return least;
}

const errorText = (error: unknown): string => (error instanceof Error ? error.message : String(error));

class RunTally {
	readonly actions = new Map<DiskCareActionKind, { count: number; bytes: number }>();
	kept = 0;
	failed = 0;

	add(kind: DiskCareActionKind, bytes: number, count = 1): void {
		const total = this.actions.get(kind) ?? { count: 0, bytes: 0 };
		total.count += count;
		total.bytes += bytes;
		this.actions.set(kind, total);
	}
}

export class DiskCare {
	readonly #deps: DiskCareDeps;
	readonly #now: () => number;
	#timer: NodeJS.Timeout | undefined;
	#pressureTimer: NodeJS.Timeout | undefined;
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

	/**
	 * Removes one workspace for real, the one way every removal goes (`disk/removal.rs`; nothing is saved: a removed
	 * workspace cannot be brought back, the owner's rule). `blocked` names what keeps it now (the cleanup scan of this
	 * one workspace), read under the repository lock and the removal claim right before; then the core checks the
	 * workspace is still exactly `request.expect` (path, git dir, HEAD, branch tip), reads its work again, and lets git
	 * remove it (`git worktree remove`, forced only for an exact approval). Anything found or changed keeps it
	 * (`KeepWorktree`, with the core's reason).
	 */
	async removeWorkspace(request: RemovalRequest, blocked: () => Promise<string[]>): Promise<RemovedWorkspace> {
		return withRepoLock(request.expect.primary, () =>
			withRemovalClaim(request.expect.path, this.#deps.openFolders, async () => {
				const now = await blocked();
				if (now.length > 0) throw new KeepWorktree(`kept by ${now.join(", ")}`);
				try {
					return await coreGit<RemovedWorkspace>("disk.removeWorkspace", { ...request }, 1, SLOW_REMOVAL_MS);
				} catch (error) {
					if (
						error instanceof CoreError &&
						(error.code === "kept" || error.code === "approval_changed" || error.code === "not_a_worktree")
					)
						throw new KeepWorktree(error.message, error.code);
					throw error;
				}
			}),
		);
	}

	/** Who a workspace is and the work a removal would lose, read now (`disk.removalWork`). */
	removalWork(path: string, keepBranch: boolean): Promise<{ identity: RemovalIdentity; work: RemovalWork }> {
		return coreGit("disk.removalWork", { path, keepBranch }, 1, SLOW_REMOVAL_MS);
	}

	/** Reads the last run and measurement an earlier launch kept; then the first run, unless one ran lately. */
	async start(): Promise<void> {
		this.#stopped = false;
		const kept = await coreHeld<Pick<DiskCareState, "usage" | "lastRun">>(
			"disk.readRunState",
			{ profile: this.#deps.userData },
			60_000,
		).catch(() => ({ usage: null, lastRun: null }));
		this.#usage = kept.usage;
		this.#lastRun = kept.lastRun;
		if (!this.#deps.automatic) return;
		if (this.#deps.freeBytes) {
			clearInterval(this.#pressureTimer);
			this.#pressureTimer = setInterval(() => void this.checkPressure(), PRESSURE_CHECK_MS);
			this.#pressureTimer.unref?.();
		}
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
		clearInterval(this.#pressureTimer);
		this.#pressureTimer = undefined;
	}

	/**
	 * Starts a `pressure` run when free space is under `DISK_CARE_PRESSURE_FREE_BYTES`, no run is going and the last
	 * ended over `PRESSURE_RERUN_MS` ago. Resolves with that run's state, or null when none started.
	 */
	async checkPressure(): Promise<DiskCareState | null> {
		if (this.#stopped || this.#running || !this.#deps.freeBytes) return null;
		if (this.#lastRun && this.#now() - this.#lastRun.endedAt < PRESSURE_RERUN_MS) return null;
		const free = await this.#deps.freeBytes().catch(() => null);
		if (free === null || free >= DISK_CARE_PRESSURE_FREE_BYTES || this.#running) return null;
		this.#deps.log("pressure", { freeBytes: free });
		return this.run("pressure");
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
		const free = (await this.#deps.freeBytes?.().catch(() => null)) ?? null;
		const idleMs =
			free !== null && free < DISK_CARE_PRESSURE_FREE_BYTES
				? DISK_CARE_PRESSURE_IDLE_MS
				: DISK_CARE_ARTIFACT_IDLE_DAYS * DAY_MS;
		let worktreeRoot: string | null = null;
		await step("worktrees", async () => {
			const { root, known } = await orphanRepositories(this.#deps);
			worktreeRoot = root;
			if (!this.#deps.worktrees) return;
			await this.#artifacts(known, folders, idleMs, tally);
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
		const sweepsAllowed = (await this.#deps.sweepsAllowed?.().catch(() => false)) ?? true;
		await step("terminal-history", async () => {
			if (!this.#deps.sessionFiles || !sweepsAllowed) return;
			const sessions = await this.#deps.sessionFiles();
			const swept = await coreHeld<{ removed: number; bytes: number }>(
				"terminalHistory.sweep",
				{ userData: this.#deps.userData, sessions },
				60_000,
			);
			if (swept.removed === 0) return;
			tally.add("terminal-history", swept.bytes, swept.removed);
			this.#deps.log("terminal-history", { ...swept, sessionsKnown: sessions !== null });
		});
		await step("app-temp", async () => {
			if (!this.#deps.tempSweep || !sweepsAllowed) return;
			const swept = await coreHeld<{ removed: number; bytes: number }>("disk.sweepTemp", {}, 10 * 60_000);
			if (swept.removed === 0) return;
			tally.add("app-temp", swept.bytes, swept.removed);
			this.#deps.log("app-temp", swept);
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

	/** Milliseconds since anyone changed anything in the worktree (its regenerable output aside). */
	async #idleMs(worktree: string, files: WorktreeFiles): Promise<number> {
		return this.#now() - (await lastActivity(worktree, files));
	}

	/** Drops the regenerable output of linked worktrees of `repos` idle `idleMs`, Momo's or not. */
	async #artifacts(
		repos: readonly string[],
		folders: string[] | null,
		idleMs: number,
		tally: RunTally,
	): Promise<void> {
		const paths: string[] = [];
		for (const repo of repos) paths.push(...((await linkedWorktreePaths(repo, this.#deps).catch(() => null)) ?? []));
		for (const worktree of paths) {
			// A worktree git cannot read (a broken checkout) is left alone, as the orphan listing leaves it out.
			const files = await readWorktreeFiles(worktree).catch(() => null);
			if (!files) continue;
			try {
				if (![...files.ignored, ...files.untracked].some(entry => entry.regenerable)) continue;
				if ((await this.#idleMs(worktree, files)) < idleMs) continue;
				if (processInside(worktree, folders)) {
					this.#kept(tally, worktree, folders === null ? "process check unavailable" : "a process works in it");
					continue;
				}
				const dropped = await withRemovalClaim(worktree, this.#deps.openFolders, async () => {
					// Read again under the claim: what a tab or tool changed since is judged afresh.
					const operation = await inProgressOperation(worktree);
					if (operation) throw new KeepWorktree(`a git operation is half done (${operation})`);
					const fresh = await readWorktreeFiles(worktree);
					if ((await this.#idleMs(worktree, fresh)) < idleMs) return [];
					return dropArtifacts(worktree, fresh);
				});
				if (dropped.length === 0) continue;
				const bytes = dropped.reduce((sum, entry) => sum + entry.bytes, 0);
				tally.add("artifacts", bytes);
				this.#deps.log("artifacts", {
					path: worktree,
					bytes,
					entries: dropped.map(entry => `${entry.path} (${entry.reason})`).join(", "),
				});
			} catch (error) {
				// An open tab (or a session not yet confirmed gone) keeps it: kept, not failed.
				if (error instanceof KeepWorktree || (error instanceof LocalCommandError && error.code === "in_use")) {
					this.#kept(tally, worktree, error.message);
					continue;
				}
				tally.failed++;
				this.#deps.log("failed", { step: "artifacts", path: worktree, error: errorText(error) });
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
