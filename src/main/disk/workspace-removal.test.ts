/**
 * Wave 2's Remove of a workspace, through the status bar's action (`ResourceUsageService.act`), the cleanup scan of the
 * real core (`disk.cleanupScan`) and Disk care's save-then-remove: every protection keeps the workspace and says which
 * one, a removal is always saved first and the Work tree's restore brings it back (uncommitted and untracked files
 * too), and a removal stopped half way leaves the workspace either whole or restorable.
 */
import { closeSync, promises as fs, openSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import type { CleanupBlocker, ResourcesActionResult } from "../../shared/ipc-types";
import { gitSync } from "../local/git/test-repos";
import { type CleanupFacts, ResourceUsageService } from "../resource-usage";
import { diskCareWorld, exists, SLOW, write } from "./disk-care-fixture";
import { KeepWorktree, listSavedWorktrees, restoreSavedWorktree } from "./saved-worktrees";

const w = diskCareWorld();

const NONE: CleanupFacts = { live: [], open: [], recent: [], pinned: [] };

/** The status bar's service over this world: its repository's main checkout and the worktrees made in a test. */
function service(worktrees: Array<{ path: string; branch: string }>, facts: Partial<CleanupFacts> = {}) {
	const care = w.care();
	return new ResourceUsageService({
		userData: w.userData,
		ompSessions: () => path.join(w.root, "sessions"),
		sessions: () => [],
		tabs: () => [],
		projects: () => [],
		spaceTargets: async () => [
			{ id: w.repo, path: w.repo, repo: w.repo, repoName: "repo", main: true },
			...worktrees.map(worktree => ({
				id: worktree.path,
				path: worktree.path,
				repo: w.repo,
				repoName: "repo",
				branch: worktree.branch,
				main: false,
			})),
		],
		appPid: () => process.pid,
		log: (message, details) => w.logs.push([message, details]),
		cleanupFacts: async () => ({ ...NONE, ...facts }),
		removeWorkspace: (target, blocked) => care.removeWorkspace(target, blocked),
		sleepWorkspace: async () => ({ kind: "slept", slept: [], kept: [] }),
		liveTags: () => [],
	});
}

/** A worktree whose branch holds no work of its own: nothing would keep it but the protection a test adds. */
async function cleanWorktree(name: string): Promise<{ path: string; branch: string }> {
	return { path: await w.worktree(name), branch: `omp/agent/${name}` };
}

function kept(result: ResourcesActionResult, blocker: CleanupBlocker): void {
	expect(result.kind, JSON.stringify(result)).toBe("kept");
	if (result.kind === "kept") expect(result.blockers).toContain(blocker);
}

describe("Remove workspace (Wave 2)", () => {
	it(
		"keeps a workspace for each protection, naming it, and never touches its folder",
		async () => {
			const one = await cleanWorktree("guarded");
			const inside = path.join(one.path, "src");
			const cases: Array<[CleanupBlocker, Partial<CleanupFacts>, { visible?: string[]; dirtyEditors?: string[] }]> =
				[
					["open-tab", { open: [one.path] }, {}],
					["live-agent", { live: [{ cwd: inside, terminal: false }] }, {}],
					["running-terminal", { live: [{ cwd: one.path, terminal: true }] }, {}],
					["pinned", { pinned: [one.path] }, {}],
					["recent-visible-context", { recent: [inside] }, {}],
					["active-workspace", {}, { visible: [one.path] }],
					["dirty-editor-buffer", {}, { dirtyEditors: [one.path] }],
				];
			for (const [blocker, facts, window] of cases) {
				kept(await service([one], facts).act({ kind: "remove", path: one.path, ...window }), blocker);
				expect(w.listed()).toContain(one.path);
			}
			// The main checkout never goes.
			kept(await service([one]).act({ kind: "remove", path: w.repo }), "main-worktree");
			// Ignored (Stop suggesting it) keeps it until the person lets it go again.
			const usage = service([one]);
			await usage.act({ kind: "dismiss", path: one.path, dismissed: true });
			kept(await usage.act({ kind: "remove", path: one.path }), "dismissed");
			await usage.act({ kind: "dismiss", path: one.path, dismissed: false });
			expect(w.listed()).toContain(one.path);
			expect(w.savedRefs()).toEqual([]);
		},
		SLOW,
	);

	it(
		"keeps uncommitted files, unpushed commits and ignored files no tool makes again",
		async () => {
			const dirty = await cleanWorktree("dirty");
			await write(dirty.path, "notes.md", "draft\n");
			kept(await service([dirty]).act({ kind: "remove", path: dirty.path }), "dirty-files");

			const ahead = await cleanWorktree("ahead");
			await write(ahead.path, "feature.ts", "export const x = 1;\n");
			gitSync(ahead.path, "add", "feature.ts");
			gitSync(ahead.path, "commit", "-q", "-m", "own work");
			kept(await service([ahead]).act({ kind: "remove", path: ahead.path }), "unpushed-commits");

			const secret = await cleanWorktree("secret");
			await write(secret.path, ".env", "API_KEY=local\n");
			kept(await service([secret]).act({ kind: "remove", path: secret.path }), "ignored-files");
			for (const one of [dirty, ahead, secret]) expect(w.listed()).toContain(one.path);
			expect(await fs.readFile(path.join(secret.path, ".env"), "utf8")).toBe("API_KEY=local\n");
		},
		SLOW,
	);

	it(
		"saves then removes a workspace nothing keeps, and the Work tree's restore brings it back",
		async () => {
			const one = await cleanWorktree("landed");
			// With the person's keep-ignored option off, the .env goes into the private archive, not lost.
			await write(one.path, ".env", "API_KEY=keep-me\n");
			const result = await service([one]).act({ kind: "remove", path: one.path, keepIgnored: false });
			expect(result.kind, JSON.stringify(result)).toBe("removed");
			if (result.kind !== "removed") return;
			expect(w.listed()).not.toContain(one.path);
			expect(await exists(one.path)).toBe(false);
			expect(result.branch).toBe(one.branch);
			const [record] = await listSavedWorktrees(w.repo, w.saved);
			expect(record?.id).toBe(result.savedId);
			await restoreSavedWorktree(result.savedId, w.saved);
			expect(w.listed()).toContain(one.path);
			expect(gitSync(one.path, "rev-parse", "--abbrev-ref", "HEAD")).toBe(one.branch);
			expect(await fs.readFile(path.join(one.path, ".env"), "utf8")).toBe("API_KEY=keep-me\n");
		},
		SLOW,
	);

	it(
		"round-trips uncommitted and untracked files through the same save-then-remove",
		async () => {
			const dir = await w.busyWorktree("roundtrip");
			await write(dir, "untracked/new-file.txt", "made in the worktree\n");
			// The path Remove takes, past the protections (each is proven above), to show what a save keeps.
			await w
				.care()
				.removeWorkspace(
					{ path: dir, primary: w.repo, branch: "omp/agent/roundtrip", unlanded: true },
					async () => [],
				);
			expect(w.listed()).not.toContain(dir);
			const [record] = await listSavedWorktrees(w.repo, w.saved);
			await restoreSavedWorktree(record?.id ?? "", w.saved);
			expect(await fs.readFile(path.join(dir, "README.md"), "utf8")).toBe("hello, edited\n");
			expect(await fs.readFile(path.join(dir, "notes/todo.md"), "utf8")).toBe("next: tests\n");
			expect(await fs.readFile(path.join(dir, "untracked/new-file.txt"), "utf8")).toBe("made in the worktree\n");
			expect(await fs.readFile(path.join(dir, ".env"), "utf8")).toBe("API_KEY=edited-in-worktree\n");
			expect(gitSync(dir, "log", "-1", "--format=%s")).toBe("feature");
		},
		SLOW,
	);

	it(
		"stopped before the folder goes (a protection appears, or the app ends): the workspace stays whole",
		async () => {
			const dir = await w.busyWorktree("stopped");
			let reads = 0;
			// The recheck right before the folder goes finds a tab opened meanwhile.
			const blocked = async (): Promise<string[]> => (++reads > 1 ? ["open-tab"] : []);
			await expect(
				w
					.care()
					.removeWorkspace({ path: dir, primary: w.repo, branch: "omp/agent/stopped", unlanded: true }, blocked),
			).rejects.toBeInstanceOf(KeepWorktree);
			expect(w.listed()).toContain(dir);
			expect(await fs.readFile(path.join(dir, "notes/todo.md"), "utf8")).toBe("next: tests\n");
			expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
			expect(w.savedRefs()).toEqual([]);
			// The app ending during the recheck (its read throws) leaves the same.
			const crashing = async (): Promise<string[]> => {
				if (++reads > 3) throw new Error("the app ended");
				return [];
			};
			reads = 2;
			await expect(
				w
					.care()
					.removeWorkspace({ path: dir, primary: w.repo, branch: "omp/agent/stopped", unlanded: true }, crashing),
			).rejects.toThrow("the app ended");
			// The folder is whole. When the outcome is unknown the save core keeps its recovery copy on purpose (never
			// takes back what it cannot prove is still there), so a saved copy may stand beside the whole workspace.
			expect(w.listed()).toContain(dir);
			expect(await fs.readFile(path.join(dir, "notes/todo.md"), "utf8")).toBe("next: tests\n");
			expect((await listSavedWorktrees(w.repo, w.saved)).length).toBeLessThanOrEqual(1);
		},
		SLOW,
	);

	it(
		"stopped while the folder goes (a file held open): the workspace is whole, or saved and restorable",
		async () => {
			const dir = await w.busyWorktree("held");
			const heldFile = path.join(dir, "notes/todo.md");
			// Windows: opened without delete sharing (libuv's exclusive open), so the removal cannot finish. POSIX: a
			// folder whose entries cannot be removed.
			let handle: number | null = null;
			const lockedDir = path.join(dir, "notes");
			if (process.platform === "win32") handle = openSync(heldFile, 0x10000000);
			else await fs.chmod(lockedDir, 0o555);
			let failed = false;
			try {
				await w
					.care()
					.removeWorkspace(
						{ path: dir, primary: w.repo, branch: "omp/agent/held", unlanded: true },
						async () => [],
					);
			} catch {
				failed = true;
			} finally {
				if (handle !== null) closeSync(handle);
				else await fs.chmod(lockedDir, 0o755).catch(() => {});
			}
			const records = await listSavedWorktrees(w.repo, w.saved);
			const whole =
				w.listed().includes(dir) && (await exists(heldFile)) && (await exists(path.join(dir, "README.md")));
			expect(failed || records.length === 1).toBe(true);
			if (whole && records.length === 0) return;
			// Saved: the record and its branch hold everything; once what was left is cleared, restore brings it back.
			expect(records).toHaveLength(1);
			await fs.rm(dir, { recursive: true, force: true, maxRetries: 5 });
			gitSync(w.repo, "worktree", "prune");
			await restoreSavedWorktree(records[0]?.id ?? "", w.saved);
			expect(await fs.readFile(heldFile, "utf8")).toBe("next: tests\n");
			expect(await fs.readFile(path.join(dir, "README.md"), "utf8")).toBe("hello, edited\n");
			expect(await fs.readFile(path.join(dir, ".env"), "utf8")).toBe("API_KEY=edited-in-worktree\n");
		},
		SLOW,
	);
});
