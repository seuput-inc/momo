/**
 * The automatic cleanup runner over a real repository and the real core (`disk.cleanupPlan`, `disk.removeWorkspace`):
 * the first run after the upgrade only previews, activity counts from no earlier than the upgrade, a match goes for
 * real once the preview was seen (a merged branch with it, nothing saved), every protection and a project's override
 * keep it, the re-check right before the removal catches what changed, and the main checkout, a pinned workspace and
 * an earlier Momo's saved branches and archives are never touched. The schedule runs on a fake clock.
 */
import { execFileSync } from "node:child_process";
import { promises as fs } from "node:fs";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
	AUTO_CLEANUP_INTERVAL_MS,
	AUTO_CLEANUP_SETTINGS_DEBOUNCE_MS,
	AUTO_CLEANUP_STARTUP_DELAY_MS,
	type AutoCleanupRun,
	defaultAutoCleanupRules,
} from "../../shared/auto-cleanup";
import type { SpaceTarget } from "../../shared/disk-care";
import { coreGit, coreHeld } from "../local/git/exec";
import { gitSync } from "../local/git/test-repos";
import { CleanupRunner, type CleanupRunnerDeps } from "./cleanup-runner";
import { DAY_MS, diskCareWorld, exists, SLOW, write } from "./disk-care-fixture";

const w = diskCareWorld();
const HOUR_MS = 60 * 60_000;

/** A commit dated `at` (epoch ms). */
function commitAt(dir: string, message: string, at: number): void {
	const date = new Date(at).toISOString();
	execFileSync("git", ["commit", "-q", "-m", message], {
		cwd: dir,
		env: { ...process.env, GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date },
	});
}

/** Everything the core reads as the worktree's activity, set back to `at`. */
async function age(dir: string, at: number): Promise<void> {
	const admin = gitSync(dir, "rev-parse", "--path-format=absolute", "--git-dir");
	const when = new Date(at);
	for (const file of [
		path.join(admin, "logs", "HEAD"),
		path.join(admin, "HEAD"),
		path.join(admin, "index"),
		admin,
		dir,
	])
		await fs.utimes(file, when, when).catch(() => {});
}

/** A worktree whose one commit landed on main by a squash merge (Orca's `merged`), all of it two days old. */
async function mergedWorktree(name: string): Promise<{ path: string; branch: string }> {
	const dir = await w.worktree(name);
	const old = Date.now() - 2 * DAY_MS;
	await write(dir, `${name}.ts`, "export const done = true;\n");
	gitSync(dir, "add", `${name}.ts`);
	commitAt(dir, name, old);
	gitSync(w.repo, "merge", "-q", "--squash", `omp/agent/${name}`);
	commitAt(w.repo, `squash ${name}`, old);
	await age(dir, old);
	return { path: dir, branch: `omp/agent/${name}` };
}

/**
 * Where this computer cannot tell which programs work in a folder (Windows), the rules keep every workspace: a match
 * there reads `process-unknown`, never a removal. Elsewhere it is removed.
 */
const PROCESSES_KNOWN = process.platform !== "win32";
const REMOVED_OR_UNKNOWN = PROCESSES_KNOWN ? { outcome: "removed" } : { outcome: "kept", keepCause: "process-unknown" };

const stateFile = () => path.join(w.userData, "disk-care", "cleanup.json");

/** The rules' state as an upgrade `upgradedAgo` ago left it, the preview seen or not. */
async function upgraded(upgradedAgo: number, seen: boolean, extra: Record<string, unknown> = {}): Promise<void> {
	await fs.mkdir(path.dirname(stateFile()), { recursive: true });
	const runs = seen
		? [
				{
					id: "p0",
					trigger: "startup",
					startedAt: 1,
					finishedAt: 2,
					preview: true,
					counts: {},
					freedBytes: 0,
					rows: [],
				},
			]
		: [];
	await fs.writeFile(
		stateFile(),
		JSON.stringify({
			version: 1,
			upgradeAt: Date.now() - upgradedAgo,
			...(seen ? { previewSeen: "p0" } : {}),
			rules: defaultAutoCleanupRules(),
			projects: {},
			runs,
			...extra,
		}),
	);
}

interface Context {
	open?: string[];
	pinned?: string[];
	recent?: string[];
	live?: Array<{ cwd: string; terminal: boolean }>;
	sessionsKnown?: boolean;
}

function runner(
	worktrees: Array<{ path: string; branch: string }>,
	context: () => Context = () => ({}),
	extra: Partial<CleanupRunnerDeps> = {},
) {
	const care = w.care(Date.now());
	const targets: SpaceTarget[] = [
		{ id: w.repo, path: w.repo, repo: w.repo, repoName: "repo", main: true },
		...worktrees.map(worktree => ({
			id: worktree.path,
			path: worktree.path,
			repo: w.repo,
			repoName: "repo",
			branch: worktree.branch,
			main: false,
		})),
	];
	const notices: AutoCleanupRun[] = [];
	const instance = new CleanupRunner({
		file: stateFile(),
		git: (method, params, timeoutMs) => coreGit(method, params, 1, timeoutMs),
		held: (method, params, timeoutMs) => coreHeld(method, params, timeoutMs),
		targets: async () => targets,
		context: async () => ({
			live: [],
			open: [],
			recent: [],
			pinned: [],
			terminalsKnown: true,
			visible: [],
			dirtyEditors: [],
			dismissed: [],
			keepIgnored: true,
			sessionsKnown: true,
			...context(),
		}),
		facts: async () => ({ activity: {}, automationRuns: [] }),
		sizes: () => new Map(),
		remove: (request, blocked) => care.removeWorkspace(request, blocked),
		knownProjects: async () => [],
		log: (message, details) => w.logs.push([message, details]),
		changed: () => {},
		previewReady: run => notices.push(run),
		automatic: false,
		...extra,
	});
	return { instance, notices };
}

const rowOf = (run: AutoCleanupRun | null, dir: string) => run?.rows.find(row => row.path === dir);

/** Nothing saved anywhere: no `momo/saved` branch made, no record added. */
async function nothingSavedSince(refs: string[]): Promise<void> {
	expect(w.savedRefs()).toEqual(refs);
	expect(await w.saved.list(w.repo)).toEqual([]);
}

describe("automatic cleanup runner", () => {
	it(
		"previews on the first run after the upgrade and deletes only once the person has seen it",
		async () => {
			const merged = await mergedWorktree("merged");
			await upgraded(2 * DAY_MS, false);
			const { instance, notices } = runner([merged]);
			const preview = await instance.run("startup");
			expect(preview?.preview).toBe(true);
			expect(rowOf(preview, merged.path)).toMatchObject(
				PROCESSES_KNOWN
					? { outcome: "would-remove", reason: "merged" }
					: { outcome: "kept", keepCause: "process-unknown" },
			);
			expect(await exists(merged.path)).toBe(true);
			expect(notices).toHaveLength(PROCESSES_KNOWN ? 1 : 0);
			// Another run before the person looked: still a preview.
			expect((await instance.run("hourly"))?.preview).toBe(true);
			expect(await exists(merged.path)).toBe(true);
			const report = await instance.report();
			expect(report.previewPending?.preview).toBe(true);
			await instance.previewSeen(report.previewPending?.id ?? "");
			expect((await instance.report()).previewPending).toBeNull();
			const run = await instance.run("hourly");
			expect(run?.preview).toBe(false);
			expect(rowOf(run, merged.path)).toMatchObject({ ...REMOVED_OR_UNKNOWN, reason: "merged" });
			expect(await exists(merged.path)).toBe(!PROCESSES_KNOWN);
			if (PROCESSES_KNOWN) expect(w.listed()).not.toContain(merged.path);
			// A merged branch goes with its workspace; nothing is saved.
			if (PROCESSES_KNOWN) expect(gitSync(w.repo, "branch", "--list", merged.branch)).toBe("");
			await nothingSavedSince([]);
		},
		SLOW,
	);

	it(
		"counts activity from no earlier than the upgrade: nothing goes in its first hour, idle-only worktrees stay",
		async () => {
			const merged = await mergedWorktree("old-merged");
			// The first launch with the rules: the state starts now.
			const { instance } = runner([merged]);
			await instance.run("startup");
			await instance.previewSeen((await instance.report()).previewPending?.id ?? "none");
			const run = await instance.run("hourly");
			expect(rowOf(run, merged.path)).toMatchObject({ outcome: "kept", keepCause: "recently-active" });
			expect(await exists(merged.path)).toBe(true);

			// A workspace made a minute ago and one made 23 hours ago, unchanged: both wait out `afterDays` (1).
			await upgraded(3 * DAY_MS, true);
			const fresh = await w.worktree("fresh");
			const dayOld = await w.worktree("day-old");
			await age(dayOld, Date.now() - 23 * HOUR_MS);
			const second = runner([
				{ path: fresh, branch: "omp/agent/fresh" },
				{ path: dayOld, branch: "omp/agent/day-old" },
			]).instance;
			const kept = await second.run("hourly");
			expect(rowOf(kept, fresh)).toMatchObject({ outcome: "kept", keepCause: "waiting" });
			expect(rowOf(kept, dayOld)).toMatchObject({ outcome: "kept", keepCause: "waiting" });
			expect(await exists(fresh)).toBe(true);
			expect(await exists(dayOld)).toBe(true);
		},
		SLOW,
	);

	it(
		"keeps a match a protection holds and never touches the main checkout, a pinned workspace or saved branches",
		async () => {
			await upgraded(3 * DAY_MS, true);
			const pinned = await mergedWorktree("pinned");
			const open = await mergedWorktree("open");
			const dirty = await mergedWorktree("dirty");
			await write(dirty.path, "draft.md", "unsaved\n");
			const secret = await mergedWorktree("secret");
			await write(secret.path, ".env", "TOKEN=local\n");
			// Written two days ago: the grace has passed, so the protection is what keeps them.
			for (const dir of [dirty.path, secret.path]) await age(dir, Date.now() - 2 * DAY_MS);
			const ahead = await w.worktree("ahead");
			await write(ahead, "own.ts", "export const own = 1;\n");
			gitSync(ahead, "add", "own.ts");
			commitAt(ahead, "own", Date.now() - 3 * DAY_MS);
			await age(ahead, Date.now() - 3 * DAY_MS);
			// What an earlier Momo saved stays: its branch and its archive.
			gitSync(w.repo, "branch", "momo/saved/earlier-2026-11-01");
			const archive = path.join(w.userData, "disk-care", "saved", "earlier");
			await write(archive, "files/.env", "OLD=1\n");
			const { instance } = runner([pinned, open, dirty, secret, { path: ahead, branch: "omp/agent/ahead" }], () => ({
				pinned: [pinned.path],
				open: [open.path],
			}));
			const run = await instance.run("hourly");
			expect(rowOf(run, pinned.path)).toMatchObject({ outcome: "kept", keepCause: "pinned" });
			expect(rowOf(run, open.path)).toMatchObject({ outcome: "kept", keepCause: "open-tab" });
			expect(rowOf(run, dirty.path)).toMatchObject({ outcome: "kept", keepCause: "uncommitted-changes" });
			expect(rowOf(run, secret.path)).toMatchObject({ outcome: "kept", keepCause: "ignored-files" });
			// Unmerged work matches no rule while inactive is off.
			expect(rowOf(run, ahead)).toBeUndefined();
			expect(rowOf(run, w.repo)).toBeUndefined();
			for (const dir of [pinned.path, open.path, dirty.path, secret.path, ahead, w.repo])
				expect(await exists(dir)).toBe(true);
			expect(w.savedRefs()).toEqual(["momo/saved/earlier-2026-11-01"]);
			expect(await fs.readFile(path.join(archive, "files/.env"), "utf8")).toBe("OLD=1\n");
		},
		SLOW,
	);

	it(
		"keeps every workspace while the session list cannot be read, and one used inside its folder (rows 11, 15, 30)",
		async () => {
			await upgraded(3 * DAY_MS, true);
			const merged = await mergedWorktree("unknown-sessions");
			const blind = await runner([merged], () => ({ sessionsKnown: false })).instance.run("hourly");
			expect(rowOf(blind, merged.path)).toMatchObject({ outcome: "kept" });
			expect(["sessions-unknown", "process-unknown"]).toContain(rowOf(blind, merged.path)?.keepCause);
			const inside = await runner([merged], () => ({
				recent: [path.join(merged.path, "src", "deep")],
			})).instance.run("hourly");
			expect(rowOf(inside, merged.path)).toMatchObject({ outcome: "kept", keepCause: "recently-active" });
			expect(await exists(merged.path)).toBe(true);
		},
		SLOW,
	);

	it(
		"runs nothing while every global rule is off, a project's own rules included (row 17)",
		async () => {
			const off = {
				...defaultAutoCleanupRules(),
				merged: { enabled: false },
				unchanged: { enabled: false, afterDays: 1 },
				automationRuns: { enabled: false },
				orchestrationWorkers: { enabled: false },
			};
			await upgraded(3 * DAY_MS, true, { rules: off });
			const merged = await mergedWorktree("all-off");
			const { instance } = runner([merged]);
			await instance.setProject(w.repo, { mode: "custom", rules: defaultAutoCleanupRules() });
			expect(await instance.run("run-now")).toBeNull();
			expect(await exists(merged.path)).toBe(true);
			expect((await instance.report()).nextRunAt).toBeNull();
		},
		SLOW,
	);

	it(
		"keeps a workspace a tab opened between the plan and the removal",
		async () => {
			await upgraded(3 * DAY_MS, true);
			const merged = await mergedWorktree("raced");
			let reads = 0;
			const { instance } = runner([merged], () => {
				reads++;
				// The first read plans the run; the re-check right before the removal sees the tab.
				return reads > 1 ? { open: [merged.path] } : {};
			});
			const run = await instance.run("run-now");
			expect(rowOf(run, merged.path)).toMatchObject(
				PROCESSES_KNOWN
					? { outcome: "kept", keptOnRecheck: true, keepCause: "open-tab" }
					: { outcome: "kept", keepCause: "process-unknown" },
			);
			expect(await exists(merged.path)).toBe(true);
			expect(gitSync(w.repo, "branch", "--list", merged.branch)).toContain(merged.branch);
		},
		SLOW,
	);

	it(
		"follows a project's override: off keeps every workspace, custom uses its own rules",
		async () => {
			await upgraded(3 * DAY_MS, true, { projects: {} });
			const merged = await mergedWorktree("override");
			const { instance } = runner([merged]);
			await instance.setProject(w.repo, { mode: "off" });
			const off = await instance.run("hourly");
			expect(rowOf(off, merged.path)).toBeUndefined();
			expect(await exists(merged.path)).toBe(true);
			const custom = { ...defaultAutoCleanupRules(), merged: { enabled: false } };
			await instance.setProject(w.repo, { mode: "custom", rules: custom });
			expect((await instance.report()).projects[w.repo]).toEqual({ mode: "custom", rules: custom });
			await instance.run("hourly");
			expect(await exists(merged.path)).toBe(true);
			await instance.setProject(w.repo, null);
			await instance.run("hourly");
			expect(await exists(merged.path)).toBe(!PROCESSES_KNOWN);
		},
		SLOW,
	);

	it(
		"re-review B9/B10: deletes a finished run's and a released worker's worktree by its maker's token, never one made later at that path",
		async () => {
			const onlyMakers = {
				...defaultAutoCleanupRules(),
				merged: { enabled: false },
				unchanged: { enabled: false, afterDays: 1 },
			};
			await upgraded(3 * DAY_MS, true, { rules: onlyMakers });
			const ledger = path.join(w.userData, "disk-care", "provenance.json");
			const mark = (dir: string, kind: string, owner: string) =>
				coreGit("disk.provenanceMark", { file: ledger, path: dir, kind, owner }, 1, 30_000);
			// Their work landed two days ago; only the makers' rules are on.
			const routine = (await mergedWorktree("routine")).path;
			const worker = (await mergedWorktree("worker")).path;
			const reused = await w.worktree("reused");
			await mark(routine, "automation-run", "schedule-1");
			await mark(worker, "orchestration-worker", "tab-1");
			await mark(reused, "automation-run", "schedule-2");
			await coreHeld(
				"disk.provenanceRelease",
				{ file: ledger, kind: "orchestration-worker", owner: "tab-1" },
				30_000,
			);
			// The second run's worktree went; a person made one of their own at the same path.
			gitSync(w.repo, "worktree", "remove", reused);
			gitSync(w.repo, "worktree", "add", "-q", "-b", "personal", reused, "main");
			// Made two days ago: the maker's token was written then too.
			for (const dir of [routine, worker, reused]) await age(dir, Date.now() - 2 * DAY_MS);
			const { instance } = runner(
				[
					{ path: routine, branch: "omp/agent/routine" },
					{ path: worker, branch: "omp/agent/worker" },
					{ path: reused, branch: "personal" },
				],
				() => ({}),
				{ facts: async () => ({ activity: {}, automationRuns: [routine, reused], provenance: ledger }) },
			);
			const run = await instance.run("hourly");
			expect(rowOf(run, routine)).toMatchObject({ ...REMOVED_OR_UNKNOWN, reason: "automation-run" });
			expect(rowOf(run, worker)).toMatchObject({ ...REMOVED_OR_UNKNOWN, reason: "orchestration-worker" });
			expect(rowOf(run, reused)?.outcome).not.toBe("removed");
			expect(rowOf(run, reused)?.reason).not.toBe("automation-run");
			expect(await exists(path.join(reused, "package.json"))).toBe(true);
			expect(gitSync(w.repo, "branch", "--list", "personal")).toContain("personal");
		},
		SLOW,
	);
});

describe("automatic cleanup schedule", () => {
	afterEach(() => {
		vi.useRealTimers();
	});

	function scheduled() {
		const triggers: string[] = [];
		const held = vi.fn(async (method: string) => {
			if (method === "disk.cleanupState")
				return { upgradeAt: 0, rules: defaultAutoCleanupRules(), projects: {}, runs: [] };
			return {};
		});
		const instance = new CleanupRunner({
			file: "cleanup.json",
			git: async <T>() => ({ evaluatedAt: 0, preview: true, rows: [] }) as T,
			held: held as unknown as CleanupRunnerDeps["held"],
			targets: async () => [],
			context: async () => ({}),
			facts: async () => ({ activity: {}, automationRuns: [] }),
			sizes: () => new Map(),
			remove: async () => {
				throw new Error("nothing to remove");
			},
			knownProjects: async () => [],
			log: (message, details) => {
				if (message === "auto-cleanup run") triggers.push(String(details.trigger));
			},
			changed: () => {},
			previewReady: () => {},
			automatic: true,
		});
		return { instance, triggers };
	}

	it("runs 2 minutes after start, then hourly; a settings change runs 10 seconds later; Run rules now joins", async () => {
		vi.useFakeTimers();
		const { instance, triggers } = scheduled();
		instance.start();
		await vi.advanceTimersByTimeAsync(AUTO_CLEANUP_STARTUP_DELAY_MS - 1);
		expect(triggers).toEqual([]);
		await vi.advanceTimersByTimeAsync(1);
		expect(triggers).toEqual(["startup"]);
		expect((await instance.report()).nextRunAt).toBe(Date.now() + AUTO_CLEANUP_INTERVAL_MS);
		await vi.advanceTimersByTimeAsync(AUTO_CLEANUP_INTERVAL_MS);
		expect(triggers.at(-1)).toBe("hourly");
		instance.settingsChanged();
		instance.settingsChanged();
		await vi.advanceTimersByTimeAsync(AUTO_CLEANUP_SETTINGS_DEBOUNCE_MS - 1);
		expect(triggers.filter(trigger => trigger === "settings")).toEqual([]);
		await vi.advanceTimersByTimeAsync(1);
		expect(triggers.filter(trigger => trigger === "settings")).toEqual(["settings"]);
		const [a, b] = [instance.run("run-now"), instance.run("run-now")];
		expect(await a).toBe(await b);
		instance.stop();
		const before = triggers.length;
		await vi.advanceTimersByTimeAsync(3 * AUTO_CLEANUP_INTERVAL_MS);
		expect(triggers.length).toBe(before);
	});

	it("does not run while no rule is on", async () => {
		const { triggers } = scheduled();
		const off = new CleanupRunner({
			file: "cleanup.json",
			git: async <T>() => ({}) as T,
			held: (async () => ({
				upgradeAt: 0,
				rules: {
					...defaultAutoCleanupRules(),
					merged: { enabled: false },
					unchanged: { enabled: false, afterDays: 1 },
					automationRuns: { enabled: false },
					orchestrationWorkers: { enabled: false },
				},
				projects: {},
				runs: [],
			})) as unknown as CleanupRunnerDeps["held"],
			targets: async () => [],
			context: async () => ({}),
			facts: async () => ({ activity: {}, automationRuns: [] }),
			sizes: () => new Map(),
			remove: async () => {
				throw new Error("never");
			},
			knownProjects: async () => [],
			log: () => {},
			changed: () => {},
			previewReady: () => {},
			automatic: true,
		});
		expect(await off.run("run-now")).toBeNull();
		expect((await off.report()).nextRunAt).toBeNull();
		expect(triggers).toEqual([]);
	});
});
