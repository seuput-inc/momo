/**
 * Deleting a workspace by hand (`ResourceUsageService.act` › `DiskCare.removeWorkspace` › the core's
 * `disk.removeWorkspace`), as Orca lets a person delete one: really deleted, nothing saved; never past a protection
 * that guards something running or the main checkout; past one that guards work (uncommitted, unpushed, ignored files)
 * only once the person approved exactly that work in a second confirm; an unmerged branch stays and a merged one goes;
 * a removal the app ended in the middle of is finished at the next start, never left half.
 */
import { promises as fs } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import type { CleanupBlocker, ResourcesActionResult } from "../../shared/ipc-types";
import { gitSync } from "../local/git/test-repos";
import { type CleanupFacts, ResourceUsageService } from "../resource-usage";
import { diskCareWorld, exists, SLOW, write } from "./disk-care-fixture";
import { listSavedWorktrees } from "./saved-worktrees";

const w = diskCareWorld();

const NONE: CleanupFacts = { live: [], open: [], recent: [], pinned: [] };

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

async function worktree(name: string): Promise<{ path: string; branch: string }> {
	return { path: await w.worktree(name), branch: `omp/agent/${name}` };
}

function kept(result: ResourcesActionResult, blocker: CleanupBlocker): void {
	expect(result.kind, JSON.stringify(result)).toBe("kept");
	if (result.kind === "kept") expect(result.blockers).toContain(blocker);
}

const branches = () => gitSync(w.repo, "branch", "--list", "--format=%(refname:short)").split("\n");

/** Nothing saved anywhere: no `momo/saved` branch, no record, no archive folder. */
async function nothingSaved(): Promise<void> {
	expect(w.savedRefs()).toEqual([]);
	expect(await listSavedWorktrees(w.repo, w.saved)).toEqual([]);
	expect(await fs.readdir(path.join(w.userData, "disk-care", "saved")).catch(() => [])).toEqual([]);
}

describe("Delete workspace by hand", () => {
	it(
		"never deletes past what guards something running, open or shown, or the main checkout",
		async () => {
			const one = await worktree("guarded");
			const inside = path.join(one.path, "src");
			const cases: Array<[CleanupBlocker, Partial<CleanupFacts>, { visible?: string[]; dirtyEditors?: string[] }]> =
				[
					["open-tab", { open: [one.path] }, {}],
					["live-agent", { live: [{ cwd: inside, terminal: false }] }, {}],
					["running-terminal", { live: [{ cwd: one.path, terminal: true }] }, {}],
					["active-workspace", {}, { visible: [one.path] }],
					["dirty-editor-buffer", {}, { dirtyEditors: [one.path] }],
				];
			for (const [blocker, facts, window] of cases) {
				// Approving every work blocker changes nothing here: these are never approvable.
				const result = await service([one], facts).act({
					kind: "remove",
					path: one.path,
					approved: ["dirty-files", "unpushed-commits", "ignored-files", "unknown-base", "git-status-error"],
					...window,
				});
				kept(result, blocker);
				expect(w.listed()).toContain(one.path);
			}
			kept(await service([one]).act({ kind: "remove", path: w.repo }), "main-worktree");
			expect(await exists(path.join(w.repo, "package.json"))).toBe(true);
		},
		SLOW,
	);

	it(
		"asks a second time before deleting work, and deletes only what the person approved",
		async () => {
			const dirty = await worktree("dirty");
			await write(dirty.path, "notes.md", "draft\n");
			const first = await service([dirty]).act({ kind: "remove", path: dirty.path });
			kept(first, "dirty-files");
			if (first.kind === "kept") expect(first.needsApproval).toEqual(["dirty-files"]);
			expect(await fs.readFile(path.join(dirty.path, "notes.md"), "utf8")).toBe("draft\n");
			const approved = await service([dirty]).act({ kind: "remove", path: dirty.path, approved: ["dirty-files"] });
			expect(approved.kind, JSON.stringify(approved)).toBe("removed");
			expect(await exists(dirty.path)).toBe(false);

			const secret = await worktree("secret");
			await write(secret.path, ".env", "API_KEY=local\n");
			kept(await service([secret]).act({ kind: "remove", path: secret.path }), "ignored-files");
			// Approving other work does not approve this.
			kept(
				await service([secret]).act({ kind: "remove", path: secret.path, approved: ["dirty-files"] }),
				"ignored-files",
			);
			expect(await fs.readFile(path.join(secret.path, ".env"), "utf8")).toBe("API_KEY=local\n");
			const gone = await service([secret]).act({ kind: "remove", path: secret.path, approved: ["ignored-files"] });
			expect(gone.kind).toBe("removed");
			expect(await exists(secret.path)).toBe(false);
			await nothingSaved();
		},
		SLOW,
	);

	it(
		"deletes the folder for real, saves nothing, and keeps an unmerged branch",
		async () => {
			const ahead = await worktree("ahead");
			await write(ahead.path, "feature.ts", "export const x = 1;\n");
			gitSync(ahead.path, "add", "feature.ts");
			gitSync(ahead.path, "commit", "-q", "-m", "own work");
			kept(await service([ahead]).act({ kind: "remove", path: ahead.path }), "unpushed-commits");
			const result = await service([ahead]).act({
				kind: "remove",
				path: ahead.path,
				approved: ["unpushed-commits"],
			});
			expect(result).toEqual({ kind: "removed", path: ahead.path, branch: ahead.branch, branchDeleted: false });
			expect(await exists(ahead.path)).toBe(false);
			expect(w.listed()).not.toContain(ahead.path);
			expect(branches()).toContain(ahead.branch);
			expect(gitSync(w.repo, "log", "-1", "--format=%s", ahead.branch)).toBe("own work");
			await nothingSaved();
		},
		SLOW,
	);

	it(
		"deletes a merged branch with its workspace, and a pinned or recently used one only by hand",
		async () => {
			const merged = await worktree("merged");
			await write(merged.path, "done.ts", "export const done = true;\n");
			gitSync(merged.path, "add", "done.ts");
			gitSync(merged.path, "commit", "-q", "-m", "done");
			gitSync(w.repo, "merge", "-q", "--ff-only", merged.branch);
			// Pinned and used in the last hour keep it from the automatic runner, not from the person.
			const result = await service([merged], { pinned: [merged.path], recent: [merged.path] }).act({
				kind: "remove",
				path: merged.path,
			});
			expect(result).toEqual({ kind: "removed", path: merged.path, branch: merged.branch, branchDeleted: true });
			expect(branches()).not.toContain(merged.branch);
			expect(gitSync(w.repo, "log", "-1", "--format=%s")).toBe("done");
			await nothingSaved();
		},
		SLOW,
	);

	it(
		"finishes at the next start a removal the app ended after moving the folder aside",
		async () => {
			const one = await worktree("ended");
			const admin = gitSync(one.path, "rev-parse", "--path-format=absolute", "--git-dir");
			const trash = path.join(path.dirname(one.path), `.${path.basename(one.path)}.momo-deleting-1`);
			await fs.rename(one.path, trash);
			const care = w.care();
			await fs.mkdir(path.dirname(care.removalLedger), { recursive: true });
			await fs.writeFile(
				care.removalLedger,
				JSON.stringify({ pending: [{ path: one.path, trash, admin, primary: w.repo, branch: one.branch }] }),
			);
			expect(await care.finishRemovals()).toBe(1);
			expect(w.listed()).not.toContain(one.path);
			expect(await exists(trash)).toBe(false);
			expect(branches()).toContain(one.branch);
		},
		SLOW,
	);
});
