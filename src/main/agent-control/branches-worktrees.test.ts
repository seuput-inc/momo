import * as fs from "node:fs/promises";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import { discardOpenedWorktree, guardBeforeRemove } from "../disk/saved-worktrees";
import { gitSync } from "../local/git/test-repos";
import { noteOmpExit } from "../omp-exits";
import type { BeforeRemove } from "../worktree-orphans";
import { removalHolds } from "../worktree-removals";
import {
	branchEvidence,
	branchFacts,
	discardNewWorktree,
	landingFacts,
	predictMerge,
	removeSafeWorktree,
} from "./branches";

import {
	agentWorktree,
	commitIn,
	installBranchesRig,
	repo,
	root,
	squashMerge,
	staleParentMain,
} from "./branches-test-rig";

installBranchesRig();

describe("discardNewWorktree", () => {
	// Which programs work in a folder is known here and none does: an unknown keeps the worktree (re-review B8).
	const guard = () => guardBeforeRemove([]);

	it("re-review B8: keeps a worktree when which programs use it cannot be read (Windows), however it is discarded", async () => {
		const blind = await agentWorktree("blind");
		const removal = await discardOpenedWorktree(blind, {
			openFolders: () => [],
			processes: async () => null,
			ompsExited: async () => true,
		});
		expect(removal).toBeNull();
		await fs.stat(blind.path);
		expect(await discardNewWorktree(blind, guardBeforeRemove(null))).toBeNull();
		await fs.stat(blind.path);
		expect(gitSync(repo, "branch", "--list", blind.branch)).toContain(blind.branch);
	});

	it("takes back a worktree and branch nobody used, even when the parent's main is behind the branch's base", async () => {
		await staleParentMain();
		// What `worktree_create` with base "default" makes: a branch off origin/main, which the parent's main lacks.
		const branch = "omp/agent/fresh";
		const target = path.join(root, "wt-fresh");
		gitSync(repo, "branch", "--no-track", branch, "origin/main");
		gitSync(repo, "worktree", "add", "-q", target, branch);
		const wt = { path: target, branch, baseCwd: repo };
		expect(await discardNewWorktree(wt, guard())).toBe("removed");
		await expect(fs.stat(target)).rejects.toThrow();
		expect(gitSync(repo, "branch", "--list", branch)).toBe("");
	});

	it("keeps a worktree with files in it and a branch that moved since it was made", async () => {
		const dirty = await agentWorktree("busy");
		await fs.writeFile(path.join(dirty.path, "scratch.txt"), "unsaved");
		expect(await discardNewWorktree(dirty, guard())).toBeNull();
		expect(await fs.readFile(path.join(dirty.path, "scratch.txt"), "utf8")).toBe("unsaved");

		const moved = await agentWorktree("moved");
		await commitIn(moved.path, "a.ts", "a\n");
		expect(await discardNewWorktree(moved, guard())).toBeNull();
		await fs.stat(moved.path);
		expect(gitSync(repo, "branch", "--list", moved.branch)).toContain(moved.branch);

		expect(await discardNewWorktree({ path: repo, branch: "main", baseCwd: repo }, guard())).toBeNull();
	});

	it("keeps a worktree holding an ignored file no other copy has, saving nothing, and keeps it when the guard refuses", async () => {
		const wt = await agentWorktree("seeded");
		// A seeded `.env` the setup edited: ignored, so `git worktree remove` would delete it without asking.
		await fs.writeFile(path.join(wt.path, ".env"), "TOKEN=edited\n");
		expect(await discardNewWorktree(wt, guard())).toBeNull();
		expect(await fs.readFile(path.join(wt.path, ".env"), "utf8")).toBe("TOKEN=edited\n");
		expect(gitSync(repo, "branch", "--list", wt.branch)).toContain(wt.branch);
		expect(gitSync(repo, "for-each-ref", "refs/heads/momo/saved")).toBe("");

		const kept = await agentWorktree("kept");
		const refusing: BeforeRemove = async () => {
			throw new Error("keep it");
		};
		expect(await discardNewWorktree(kept, refusing)).toBeNull();
		await fs.stat(kept.path);
		expect(gitSync(repo, "branch", "--list", kept.branch)).toContain(kept.branch);
	});

	it("holds the removal claim while it removes, so no session starts there, and keeps a worktree something uses", async () => {
		const wt = await agentWorktree("claimed");
		const asked = Promise.withResolvers<void>();
		const listing = Promise.withResolvers<string[]>();
		const discarding = discardOpenedWorktree(wt, {
			openFolders: () => [],
			processes: () => {
				asked.resolve();
				return listing.promise;
			},
		});
		await asked.promise;
		// Mid-discard a tab cannot open there (SidecarPool.acquire and a device's tab.open ask this).
		expect(removalHolds(wt.path)).toBe(true);
		listing.resolve([]);
		expect(await discarding).toBe("removed");
		expect(removalHolds(wt.path)).toBe(false);

		// A session of this computer still has it open: refused, nothing removed.
		const open = await agentWorktree("open");
		await expect(
			discardOpenedWorktree(open, { openFolders: () => [open.path], processes: async () => [] }),
		).rejects.toThrow("in use");
		await fs.stat(open.path);

		// A process still works in it (a job the closed omp left): kept after the wait.
		const busy = await agentWorktree("busy-omp");
		const real = await fs.realpath(busy.path);
		const pauses: number[] = [];
		const kept = await discardOpenedWorktree(busy, {
			openFolders: () => [],
			processes: async () => [real],
			pause: async ms => {
				pauses.push(ms);
			},
		});
		expect(kept).toBeNull();
		expect(pauses.length).toBeGreaterThan(0);
		await fs.stat(busy.path);
	});

	it("on Windows, where no process folder can be read, keeps it whether or not the closed omp's exit is confirmed", async () => {
		const windows = { openFolders: () => [], processes: async () => null };

		// The closed tab's omp is still running there: kept.
		const running = await agentWorktree("win-running");
		const { promise: never } = Promise.withResolvers<void>();
		noteOmpExit(running.path, never);
		expect(await discardOpenedWorktree(running, { ...windows, ompsExited: async () => false })).toBeNull();
		await fs.stat(running.path);

		// Its exit noted and settled: still kept, since another program may work in it (re-review B8); the person
		// deletes it from Resources › Storage, which asks about that by name.
		const exited = await agentWorktree("win-exited");
		const gone = Promise.withResolvers<void>();
		noteOmpExit(exited.path, gone.promise);
		const discarding = discardOpenedWorktree(exited, windows);
		gone.resolve();
		expect(await discarding).toBeNull();
		await fs.stat(exited.path);
		expect(gitSync(repo, "branch", "--list", exited.branch)).toContain(exited.branch);
	});
});

describe("branchEvidence", () => {
	it("carries the child's diff against where it lands, cut to the budget, and the merge prediction", async () => {
		const wt = await agentWorktree("ev");
		await commitIn(wt.path, "feature.ts", "export const added = 1;\n");
		await fs.writeFile(path.join(wt.path, "README.md"), "hello\nuncommitted line\n");
		const evidence = await branchEvidence(wt, 10_000);
		expect(evidence.diff).toContain("+export const added = 1;");
		expect(evidence.diff).toContain("+uncommitted line");
		expect(evidence.diffOmitted).toBe(0);
		expect(evidence.merge).toEqual({ kind: "clean" });
	});

	it("skips the diff at a budget of 0 and reports a cut one", async () => {
		const wt = await agentWorktree("ev0");
		await commitIn(wt.path, "feature.ts", `${"x".repeat(80)}\n`.repeat(50));
		expect(await branchEvidence(wt, 0)).toMatchObject({ diff: "", diffOmitted: 0 });
		expect(await branchEvidence(wt, -1)).toMatchObject({ diff: "", diffOmitted: 0 });
		const cut = await branchEvidence(wt, 400.75);
		expect(cut.diff.length).toBeLessThanOrEqual(400);
		expect(cut.diffOmitted).toBeGreaterThan(0);
	});
});

describe("predictMerge", () => {
	it("names the file two branches changed on the same lines, and calls disjoint work clean", async () => {
		const clashing = await agentWorktree("clash");
		await commitIn(clashing.path, "README.md", "from the agent\n");
		const disjoint = await agentWorktree("apart");
		await commitIn(disjoint.path, "feature.ts", "x\n");
		await commitIn(repo, "README.md", "from the parent\n");
		expect(await predictMerge(clashing)).toEqual({ kind: "conflict", files: ["README.md"] });
		expect(await predictMerge(disjoint)).toEqual({ kind: "clean" });
	});

	it("says unknown for a branch that no longer exists", async () => {
		const wt = await agentWorktree("gone");
		const result = await predictMerge({ ...wt, branch: "omp/agent/missing" });
		expect(result.kind).toBe("unknown");
	});

	it("writes its merged tree to a scratch store: the repo's object counts, status and HEAD stay as they were", async () => {
		const wt = await agentWorktree("quiet");
		await commitIn(wt.path, "feature.ts", "from the agent\n");
		await commitIn(repo, "other.ts", "from the parent\n");
		const counts = () =>
			gitSync(repo, "count-objects", "-v")
				.split("\n")
				.filter(line => /^(count|in-pack):/.test(line));
		const head = gitSync(repo, "rev-parse", "HEAD");
		const before = counts();
		expect(before).toHaveLength(2);
		expect(await predictMerge(wt)).toEqual({ kind: "clean" });
		expect(counts()).toEqual(before);
		expect(gitSync(repo, "status", "--porcelain")).toBe("");
		expect(gitSync(repo, "rev-parse", "HEAD")).toBe(head);
	});
});

describe("a branch squash-merged into the parent's main", () => {
	it("counts as landed by content in landingFacts and branchFacts, with nothing of its own left", async () => {
		const wt = await agentWorktree("sq1");
		await commitIn(wt.path, "a.ts", "a\n");
		await commitIn(wt.path, "b.ts", "b\n");
		expect(await landingFacts(wt)).toEqual({ hasWork: true, landed: false, clean: true });
		squashMerge(wt);
		expect(await landingFacts(wt)).toEqual({ hasWork: true, landed: true, squashed: true, clean: true });
		expect(await branchFacts(wt)).toMatchObject({
			merged: true,
			commitsAhead: 0,
			files: [],
			uncommitted: 0,
			untracked: 0,
		});
	});

	it("writes no object into the repository while judging landing by content", async () => {
		const wt = await agentWorktree("sq0");
		await commitIn(wt.path, "a.ts", "a\n");
		await commitIn(repo, "unrelated.ts", "u\n");
		// A merge of the two would be a new tree: `merge-tree --write-tree` has to build it somewhere.
		const objects = () => gitSync(repo, "count-objects", "-v");
		const before = objects();
		expect((await landingFacts(wt)).landed).toBe(false);
		expect(objects()).toBe(before);
	});

	it("lists only the work left in the worktree after the squash", async () => {
		const wt = await agentWorktree("sq2");
		await commitIn(wt.path, "a.ts", "a\n");
		squashMerge(wt);
		await fs.writeFile(path.join(wt.path, "a.ts"), "a\nmore\n");
		await fs.writeFile(path.join(wt.path, "scratch.txt"), "x");
		expect(await branchFacts(wt)).toMatchObject({
			merged: true,
			commitsAhead: 0,
			files: [{ path: "a.ts", added: 1, removed: 0 }],
			uncommitted: 1,
			untracked: 1,
		});
		expect(await landingFacts(wt)).toMatchObject({ landed: true, squashed: true, clean: false });
	});

	it("counts a cherry-pick as landed by content until main edits the same lines", async () => {
		const wt = await agentWorktree("sq3");
		await commitIn(wt.path, "a.ts", "a\n");
		await commitIn(repo, "unrelated.ts", "u\n");
		gitSync(repo, "cherry-pick", wt.branch);
		expect(await landingFacts(wt)).toMatchObject({ landed: true, squashed: true });
		// Only merging tells: a patch id is the same for the same change at another place, so once merging conflicts
		// the branch is kept as not landed.
		await commitIn(repo, "a.ts", "a\nlater\n");
		expect((await landingFacts(wt)).landed).toBe(false);
	});

	it("keeps a branch with real unmerged work unlanded, even when part of it was squashed", async () => {
		const wt = await agentWorktree("sq4");
		await commitIn(wt.path, "a.ts", "a\n");
		squashMerge(wt);
		await commitIn(wt.path, "b.ts", "b\n");
		expect(await landingFacts(wt)).toEqual({ hasWork: true, landed: false, clean: true });
		expect(await branchFacts(wt)).toMatchObject({ merged: false, commitsAhead: 2 });

		const other = await agentWorktree("sq5");
		await commitIn(other.path, "c.ts", "c\n");
		await commitIn(repo, "unrelated.ts", "u\n");
		expect((await landingFacts(other)).landed).toBe(false);
	});

	it("keeps a squash unlanded after main edited the same lines (only merge-tree proves content, never a patch id)", async () => {
		const wt = await agentWorktree("sq8");
		await commitIn(wt.path, "a.ts", "a\n");
		await commitIn(wt.path, "a.ts", "a\nb\n");
		squashMerge(wt);
		await commitIn(repo, "a.ts", "a\nb\nlater\n");
		expect((await landingFacts(wt)).landed).toBe(false);
		expect(await removeSafeWorktree(wt)).toBeNull();
		expect(gitSync(repo, "branch", "--list", wt.branch)).not.toBe("");
	});

	it("keeps a squash unlanded when its content was changed during the squash", async () => {
		const wt = await agentWorktree("sq9");
		await commitIn(wt.path, "a.ts", "a\n");
		await commitIn(wt.path, "a.ts", "a\nb\n");
		gitSync(repo, "merge", "--squash", wt.branch);
		await fs.writeFile(path.join(repo, "a.ts"), "a\nb\nextra\n");
		gitSync(repo, "add", "a.ts");
		gitSync(repo, "commit", "-q", "-m", "squash with edits");
		await commitIn(repo, "a.ts", "a\nb\nextra\nlater\n");
		expect((await landingFacts(wt)).landed).toBe(false);
	});

	it("removes a squash-landed worktree and its branch, and keeps one with unsaved files", async () => {
		const wt = await agentWorktree("sq6");
		await commitIn(wt.path, "a.ts", "a\n");
		squashMerge(wt);
		expect(await removeSafeWorktree(wt)).toEqual({ removal: "removed" });
		await expect(fs.stat(wt.path)).rejects.toThrow();
		expect(gitSync(repo, "branch", "--list", wt.branch)).toBe("");

		const left = await agentWorktree("sq7");
		await commitIn(left.path, "d.ts", "d\n");
		squashMerge(left);
		await fs.writeFile(path.join(left.path, "scratch.txt"), "unsaved");
		expect(await removeSafeWorktree(left)).toBeNull();
		expect(await fs.readFile(path.join(left.path, "scratch.txt"), "utf8")).toBe("unsaved");
	});
});
