/**
 * Deleting a workspace by hand (`resources:act` › `DiskCare.removeWorkspace` › the core's one removal,
 * `disk.removeWorkspace`), as Orca lets a person delete one: really deleted, nothing saved; never past a protection that
 * guards something running, the main checkout, submodules or a saved branch; past work that exists nowhere else only
 * once the person approved exactly that work in a second confirm, and never what appeared after; an unmerged branch
 * stays and a merged one goes, at the tip that was judged; the repository's archive hook can refuse.
 */
import { promises as fs } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import type { CleanupBlocker, ResourcesAction, ResourcesActionResult } from "../../shared/ipc-types";
import { CorePort } from "../core/ports";
import { core } from "../core/process";
import { gitSync } from "../local/git/test-repos";
import { type CleanupFacts, ResourceUsageService } from "../resource-usage";
import { IPC_POLICY } from "../web/ipc-policy";
import { diskCareWorld, exists, SLOW, write } from "./disk-care-fixture";
import { listSavedWorktrees } from "./saved-worktrees";

const w = diskCareWorld();

const NONE: CleanupFacts = { live: [], open: [], recent: [], pinned: [] };

function service(
	worktrees: Array<{ path: string; branch: string }>,
	facts: Partial<CleanupFacts> = {},
	hook: string | null = null,
) {
	const care = w.care();
	const usage = new ResourceUsageService({
		userData: w.userData,
		ompSessions: () => path.join(w.root, "sessions"),
		sessions: () => [],
		hostedTabs: () => [],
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
		removeWorkspace: (request, blocked) => care.removeWorkspace(request, blocked),
		archiveHookRefusal: async () => hook,
		savedDir: () => w.saved.dir,
	});
	return {
		async act(action: ResourcesAction): Promise<ResourcesActionResult> {
			const port = new CorePort(usage.diskHandlers());
			try {
				await core().call("ipc.start", { policy: IPC_POLICY, userData: w.userData });
				await core().call("disk.carePort", { port: port.id, state: {}, now: Date.now() });
				return (
					await core().call<{ value: ResourcesActionResult }>("ipc.call", {
						caller: { key: "w1", window: 1 },
						dir: "invoke",
						channel: "resources:act",
						args: [action],
					})
				).result.value;
			} finally {
				port.close();
			}
		},
	};
}

async function worktree(name: string): Promise<{ path: string; branch: string }> {
	return { path: await w.worktree(name), branch: `omp/agent/${name}` };
}

function kept(result: ResourcesActionResult, blocker: CleanupBlocker): void {
	expect(result.kind, JSON.stringify(result)).toBe("kept");
	if (result.kind === "kept") expect(result.blockers).toContain(blocker);
}

/** The person's two steps: Delete, then (when work exists nowhere else) Delete anyway on exactly what was listed. */
async function deleteByHand(
	one: { path: string; branch: string },
	edit?: () => Promise<void>,
): Promise<ResourcesActionResult> {
	const first = await service([one]).act({ kind: "remove", path: one.path });
	if (first.kind !== "kept" || !first.work) return first;
	await edit?.();
	// The second confirm carries who the first one read (re-review B4).
	const approvedIdentity = (first as { identity?: unknown }).identity;
	return service([one]).act({
		kind: "remove",
		path: one.path,
		approved: first.needsApproval ?? [],
		approvedWork: first.work,
		...(approvedIdentity ? { approvedIdentity } : {}),
	} as ResourcesAction);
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
				const result = await service([one], facts).act({
					kind: "remove",
					path: one.path,
					approved: ["dirty-files", "unpushed-commits", "ignored-files", "unknown-base", "process-unknown"],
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
		"lists the exact work in the second confirm and deletes only that, never a file saved after it (review row 09)",
		async () => {
			const dirty = await worktree("dirty");
			await write(dirty.path, "notes.md", "draft\n");
			const first = await service([dirty]).act({ kind: "remove", path: dirty.path });
			expect(first.kind).toBe("kept");
			if (first.kind !== "kept") return;
			expect(first.work?.dirty.map(mark => mark.path)).toEqual(["notes.md"]);
			// Another editor saves a second file while the dialog is open: Delete anyway on the old list keeps it.
			await write(dirty.path, "later.md", "saved after the dialog listed the work\n");
			const stale = await service([dirty]).act({
				kind: "remove",
				path: dirty.path,
				approved: first.needsApproval ?? [],
				approvedWork: first.work,
			});
			expect(stale.kind, JSON.stringify(stale)).toBe("kept");
			expect(await fs.readFile(path.join(dirty.path, "later.md"), "utf8")).toContain("after the dialog");
			// Approving what is there now deletes it.
			const removed = await deleteByHand(dirty);
			expect(removed.kind, JSON.stringify(removed)).toBe("removed");
			expect(await exists(dirty.path)).toBe(false);
			await nothingSaved();
		},
		SLOW,
	);

	it(
		"deletes the folder for real, saves nothing, and keeps an unmerged branch with its commits",
		async () => {
			const ahead = await worktree("ahead");
			await write(ahead.path, "feature.ts", "export const x = 1;\n");
			gitSync(ahead.path, "add", "feature.ts");
			gitSync(ahead.path, "commit", "-q", "-m", "own work");
			const result = await deleteByHand(ahead);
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
		"deletes a branch only when its work is in the default branch, and a pinned or recent one only by hand",
		async () => {
			const squashed = await worktree("squashed");
			await write(squashed.path, "done.ts", "export const done = true;\n");
			gitSync(squashed.path, "add", "done.ts");
			gitSync(squashed.path, "commit", "-q", "-m", "done");
			gitSync(w.repo, "merge", "-q", "--squash", squashed.branch);
			gitSync(w.repo, "commit", "-q", "-m", "squash done");
			const result = await deleteByHand(squashed);
			expect(result).toEqual({ kind: "removed", path: squashed.path, branch: squashed.branch, branchDeleted: true });
			expect(branches()).not.toContain(squashed.branch);
			// Fast-forwarded: nothing of its own ahead of the default branch, so by Orca's rule it is "unchanged", and
			// its branch is not deleted as merged.
			const fast = await worktree("fast");
			await write(fast.path, "fast.ts", "export const fast = 1;\n");
			gitSync(fast.path, "add", "fast.ts");
			gitSync(fast.path, "commit", "-q", "-m", "fast");
			gitSync(w.repo, "merge", "-q", "--ff-only", fast.branch);
			const facts = { pinned: [fast.path], recent: [fast.path] };
			const first = await service([fast], facts).act({ kind: "remove", path: fast.path });
			const done =
				first.kind === "kept" && first.work
					? await service([fast], facts).act({
							kind: "remove",
							path: fast.path,
							approved: first.needsApproval ?? [],
							approvedWork: first.work,
							...(first.identity ? { approvedIdentity: first.identity } : {}),
						})
					: first;
			expect(done.kind, JSON.stringify(done)).toBe("removed");
			expect(branches()).toContain(fast.branch);
			await nothingSaved();
		},
		SLOW,
	);

	it(
		"keeps a workspace with submodules or on a saved branch, and one its repository's archive hook refuses (rows 04, 05, 14)",
		async () => {
			const lib = path.join(w.root, "lib");
			await fs.mkdir(lib, { recursive: true });
			gitSync(lib, "init", "-q", "-b", "main");
			gitSync(lib, "config", "user.name", "t");
			gitSync(lib, "config", "user.email", "t@t");
			await write(lib, "lib.txt", "lib\n");
			gitSync(lib, "add", "lib.txt");
			gitSync(lib, "commit", "-q", "-m", "lib");
			const sub = await worktree("sub");
			gitSync(sub.path, "-c", "protocol.file.allow=always", "submodule", "add", "-q", lib, "lib");
			gitSync(sub.path, "commit", "-q", "-m", "submodule");
			await write(sub.path, "lib/.env", "ONLY=here\n");
			kept(await service([sub]).act({ kind: "remove", path: sub.path }), "submodules");
			expect(await fs.readFile(path.join(sub.path, "lib/.env"), "utf8")).toBe("ONLY=here\n");

			const savedPath = path.join(path.dirname(sub.path), "saved-wt");
			gitSync(w.repo, "worktree", "add", "-q", "-b", "momo/saved/saved-wt-2026-11-01", savedPath, "main");
			const saved = { path: await fs.realpath(savedPath), branch: "momo/saved/saved-wt-2026-11-01" };
			kept(await service([saved]).act({ kind: "remove", path: saved.path }), "saved-ref");
			expect(branches()).toContain(saved.branch);

			const hooked = await worktree("hooked");
			const hookedService = service([hooked], {}, "its .momo/worktree-archive failed (exit 1)");
			// Where programs in it cannot be told (Windows), the second confirm approves that first; either way the hook
			// keeps it.
			const asked = await hookedService.act({ kind: "remove", path: hooked.path });
			const refused =
				asked.kind === "kept" && asked.work
					? await hookedService.act({
							kind: "remove",
							path: hooked.path,
							approved: asked.needsApproval ?? [],
							approvedWork: asked.work,
							...(asked.identity ? { approvedIdentity: asked.identity } : {}),
						})
					: asked;
			kept(refused, "archive-hook");
			expect(await exists(hooked.path)).toBe(true);
		},
		SLOW,
	);

	it(
		"re-review B4: keeps a workspace whose branch switched while Delete anyway was open",
		async () => {
			const one = await worktree("before");
			await write(one.path, "notes.md", "unique draft");
			const result = await deleteByHand(one, async () => {
				gitSync(one.path, "switch", "-q", "-c", "after");
			});
			expect(result.kind, JSON.stringify(result)).toBe("kept");
			expect(await fs.readFile(path.join(one.path, "notes.md"), "utf8")).toBe("unique draft");
		},
		SLOW,
	);

	it(
		"delta review blocker 4: the confirm of A never deletes the clean B the checkout switched to meanwhile",
		async () => {
			const one = await worktree("switched");
			await write(one.path, "notes.md", "draft\n");
			const first = await service([one]).act({ kind: "remove", path: one.path });
			expect(first.kind, JSON.stringify(first)).toBe("kept");
			if (first.kind !== "kept" || !first.work) return;
			// While the confirm is open the person stashes the draft and switches to a new branch: B has nothing to warn of.
			gitSync(one.path, "stash", "push", "-u", "-q");
			gitSync(one.path, "switch", "-q", "-c", "b");
			const second = await service([one]).act({
				kind: "remove",
				path: one.path,
				approved: first.needsApproval ?? [],
				approvedWork: first.work,
				approvedIdentity: (first as { identity?: unknown }).identity,
			} as ResourcesAction);
			expect(second.kind, JSON.stringify(second)).toBe("kept");
			if (second.kind === "kept") expect((second as { identity?: { branch?: string } }).identity?.branch).toBe("b");
			expect(await exists(one.path)).toBe(true);
			expect(branches()).toContain("b");
		},
		SLOW,
	);

	it(
		"re-review B8: deletes while the session list cannot be read only after a confirm that names it",
		async () => {
			const one = await worktree("unavailable");
			const blind = { sessionsKnown: false } as Partial<CleanupFacts>;
			const first = await service([one], blind).act({ kind: "remove", path: one.path });
			expect(first.kind, JSON.stringify(first)).toBe("kept");
			if (first.kind === "kept") expect(first.needsApproval).toContain("sessions-unknown");
			expect(await exists(one.path)).toBe(true);
			if (first.kind !== "kept" || !first.work) return;
			const second = await service([one], blind).act({
				kind: "remove",
				path: one.path,
				approved: first.needsApproval ?? [],
				approvedWork: first.work,
				approvedIdentity: (first as { identity?: unknown }).identity,
			} as ResourcesAction);
			expect(second.kind, JSON.stringify(second)).toBe("removed");
			expect(await exists(one.path)).toBe(false);
		},
		SLOW,
	);
});
