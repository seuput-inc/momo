import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { removeSessionWorktree, snapshotSessionWorktree } from "./session-worktree";
import { pathExists as exists, gitSync as git, initRepo, stockShapedWorktree } from "./test-repos";

let scratch: string;
let repo: string;
let root: string;

beforeEach(async () => {
	scratch = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-session-wt-")));
	repo = path.join(scratch, "repo");
	root = path.join(scratch, "wt");
	await initRepo(repo);
});

afterEach(async () => {
	await fs.rm(scratch, { recursive: true, force: true });
});

describe("snapshotSessionWorktree", () => {
	it("reports a fresh worktree clean, on its branch, not moved", async () => {
		const wt = await stockShapedWorktree(repo, root, "clean");
		const snapshot = await snapshotSessionWorktree(wt, "remove");
		expect(snapshot.action).toBe("remove");
		expect((await snapshotSessionWorktree(wt, "ask")).action).toBe("prompt");
		expect((await snapshotSessionWorktree(wt, "keep")).action).toBe("keep");
		expect(snapshot.present).toBe(true);
		expect(snapshot.state).toEqual({ dirty: false, moved: false, offBranch: false });
	});

	it("does not count gitignored files as dirty", async () => {
		const wt = await stockShapedWorktree(repo, root, "ignored");
		await fs.writeFile(path.join(wt.path, ".env"), "SECRET=1\n");
		expect((await snapshotSessionWorktree(wt, "remove")).action).toBe("remove");
	});

	it("flags untracked and modified files, new commits, and a detached HEAD", async () => {
		const wt = await stockShapedWorktree(repo, root, "busy");
		await fs.writeFile(path.join(wt.path, "new.txt"), "x");
		expect(await snapshotSessionWorktree(wt, "remove")).toMatchObject({
			action: "prompt",
			state: { dirty: true, moved: false, offBranch: false },
		});

		git(wt.path, "add", ".");
		git(wt.path, "commit", "-q", "-m", "work");
		expect(await snapshotSessionWorktree(wt, "remove")).toMatchObject({
			action: "prompt",
			state: { dirty: false, moved: true, offBranch: false },
		});

		const tip = git(wt.path, "rev-parse", "HEAD");
		git(wt.path, "checkout", "-q", "--detach", "HEAD~1");
		expect((await snapshotSessionWorktree(wt, "remove")).state.offBranch).toBe(true);
		git(repo, "branch", "-f", wt.branch, wt.baseCommit);
		git(wt.path, "checkout", "-q", "--detach", tip);
		// Off the session's branch (detached here): not the checkout the session made, so it is kept without a prompt
		// (delta review blocker 1).
		expect(await snapshotSessionWorktree(wt, "remove")).toMatchObject({
			action: "keep",
			state: { dirty: false, moved: false, offBranch: true },
		});
	});

	it("changes its fingerprint when an already-modified file is edited again", async () => {
		const wt = await stockShapedWorktree(repo, root, "edit");
		await fs.writeFile(path.join(wt.path, "README.md"), "one\n");
		const first = await snapshotSessionWorktree(wt, "remove");
		await fs.writeFile(path.join(wt.path, "README.md"), "one more line\n");
		const second = await snapshotSessionWorktree(wt, "remove");
		expect(second.state).toEqual(first.state);
		expect(second.fingerprint).not.toBe(first.fingerprint);
		expect((await snapshotSessionWorktree(wt, "remove")).fingerprint).toBe(second.fingerprint);
	});

	it("treats a vanished worktree as absent and a missing source repository as moved", async () => {
		const wt = await stockShapedWorktree(repo, root, "gone");
		await fs.rm(wt.path, { recursive: true, force: true });
		const snapshot = await snapshotSessionWorktree(wt, "remove");
		expect(snapshot.present).toBe(false);
		expect(snapshot.state).toEqual({ dirty: false, moved: false, offBranch: false });
		const missing = await snapshotSessionWorktree({ ...wt, sourceCwd: path.join(scratch, "no-repo") }, "remove");
		expect(missing.state.moved).toBe(true);
		expect(missing.action).toBe("prompt");
	});
});

describe("removeSessionWorktree", () => {
	it("removes a clean checkout and deletes its unmoved branch", async () => {
		const wt = await stockShapedWorktree(repo, root, "bye");
		const decided = await snapshotSessionWorktree(wt, "remove");
		await removeSessionWorktree(wt, false, { expect: decided.expect });
		expect(await exists(wt.path)).toBe(false);
		expect(git(repo, "branch", "--list", wt.branch)).toBe("");
		expect(git(repo, "worktree", "list")).not.toContain(wt.path);
	});

	it("re-review B1: keeps a checkout holding an ignored file no other copy has, and its branch", async () => {
		const wt = await stockShapedWorktree(repo, root, "secret");
		await fs.writeFile(path.join(wt.path, ".env"), "SECRET=1\n");
		const decided = await snapshotSessionWorktree(wt, "remove");
		await expect(removeSessionWorktree(wt, false, { expect: decided.expect })).rejects.toMatchObject({
			code: "worktree_remove_failed",
		});
		expect(await fs.readFile(path.join(wt.path, ".env"), "utf8")).toBe("SECRET=1\n");
		expect(git(repo, "branch", "--list", wt.branch)).toContain(wt.branch);
	});

	it("keeps a moved branch", async () => {
		const wt = await stockShapedWorktree(repo, root, "kept-branch");
		const decided = await snapshotSessionWorktree(wt, "remove");
		await removeSessionWorktree(wt, true, { expect: decided.expect });
		expect(await exists(wt.path)).toBe(false);
		expect(git(repo, "branch", "--list", wt.branch)).toContain(wt.branch);
	});

	it("only prunes a worktree that already vanished", async () => {
		const wt = await stockShapedWorktree(repo, root, "vanished");
		await fs.rm(wt.path, { recursive: true, force: true });
		await removeSessionWorktree(wt, false, {});
		expect(git(repo, "worktree", "list")).not.toContain(wt.path);
		expect(git(repo, "branch", "--list", wt.branch)).toBe("");
	});

	it("refuses a checkout outside the root it was created under and leaves it alone", async () => {
		const wt = await stockShapedWorktree(repo, root, "elsewhere");
		await expect(
			removeSessionWorktree({ ...wt, root: path.join(scratch, "other-root") }, false, {}),
		).rejects.toMatchObject({
			code: "worktree_outside_root",
		});
		await expect(removeSessionWorktree({ ...wt, path: repo }, false, {})).rejects.toMatchObject({
			code: "worktree_outside_root",
		});
		expect(await exists(wt.path)).toBe(true);
		expect(await exists(path.join(repo, "README.md"))).toBe(true);
	});
});
