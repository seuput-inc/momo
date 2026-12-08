import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { timeoutForCommand } from "../../../shared/rpc-client";
import type { RpcCommand, WorktreeWaitFrame } from "../../../shared/rpc-types";
import { nativeBinPath } from "../../native-bin";
import { handlers } from "../git";
import type { LocalCommandContext } from "../types";
import { coreGit, withRepoLock } from "./exec";
import { GITHUB_COMMAND_BUDGET_MS } from "./github";
import { PR_COMMAND_BUDGETS_MS } from "./pr";
import { SCM_COMMAND_BUDGETS_MS } from "./scm";
import { gitSync, initRepo, initRepoWithRemote, pathExists, stockShapedWorktree } from "./test-repos";
import { createWorktree, previewWorktreeRemoval, removeWorktree, WORKTREE_COMMAND_BUDGETS_MS } from "./worktree";
import { describePreparation } from "./worktree-seed";

let scratch: string;
/** An older Momo's worktrees folder (`~/.omp/wt`), still Momo's to remove from. */
let root: string;
/** `~/momo/workspaces/app`: where the worktrees of the `app` repository below go. */
let workspace: string;
let outside: string;
const savedMomoHome = process.env.MOMO_TEST_MOMO_HOME;

beforeEach(async () => {
	scratch = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-wt-guard-")));
	root = path.join(scratch, ".omp", "wt");
	workspace = path.join(scratch, "momo", "workspaces", "app");
	outside = path.join(scratch, "projects", "app");
	await fs.mkdir(path.join(root, "gui-fix-1234567"), { recursive: true });
	await fs.mkdir(outside, { recursive: true });
	process.env.MOMO_TEST_MOMO_HOME = scratch;
});

afterEach(async () => {
	if (savedMomoHome === undefined) delete process.env.MOMO_TEST_MOMO_HOME;
	else process.env.MOMO_TEST_MOMO_HOME = savedMomoHome;
	await fs.rm(scratch, { recursive: true, force: true });
});

/** `workspace` as the repository at `outside` claims it (the core's `.momo-repo` mark). */
async function claimWorkspace(): Promise<void> {
	await fs.mkdir(workspace, { recursive: true });
	await fs.writeFile(path.join(workspace, ".momo-repo"), `${outside}\n`);
}

describe("worktree removal confinement", () => {
	it("refuses the root, relative and missing paths, and a symlink to an outside directory", async () => {
		const link = path.join(root, "gui-link-1234567");
		await fs.symlink(outside, link, "junction");
		const workspaces = path.dirname(workspace);
		for (const target of [root, workspaces, "", "wt/gui-fix-1234567", path.join(root, "gone"), link]) {
			await expect(removeWorktree({ path: target, force: true })).rejects.toMatchObject({
				code: "worktree_outside_root",
			});
		}
		expect(await pathExists(outside)).toBe(true);
	});
});

describe("removeWorktree", () => {
	it("refuses a force removal outside the worktree root and leaves the directory alone", async () => {
		await fs.writeFile(path.join(outside, "keep.txt"), "user work");

		await expect(removeWorktree({ path: outside, force: true })).rejects.toMatchObject({
			code: "worktree_outside_root",
		});
		expect(await fs.readFile(path.join(outside, "keep.txt"), "utf8")).toBe("user work");
	});
	it("creates in ~/momo/workspaces/<repo> without omp, removes linked checkouts there and in ~/.omp/wt, and retains their branches", async () => {
		await initRepo(outside);
		const created = await createWorktree(outside, { name: "feature" });
		expect(created.path).toBe(path.join(workspace, "feature"));
		expect(await fs.readFile(path.join(workspace, ".momo-repo"), "utf8")).toBe(`${outside}\n`);
		await removeWorktree({ path: created.path });
		expect(await pathExists(created.path)).toBe(false);
		expect(gitSync(outside, "branch", "--list", created.branch)).toContain(created.branch);
		const old = await stockShapedWorktree(outside, root, "legacy-sha-name");
		await removeWorktree({ path: old.path });
		expect(await pathExists(old.path)).toBe(false);
	});
	it("uses an explicit slashless CLI branch verbatim", async () => {
		await initRepo(outside);
		for (const name of ["probe", "Release.v2"]) {
			const made = await createWorktree(outside, { name, branchPrefix: "", prepare: false });
			expect(gitSync(made.path, "branch", "--show-current")).toBe(name);
		}
	});
	it("gives a second repository of the same folder name its own <repo>-<hash7> folder", async () => {
		await initRepo(outside);
		const twin = path.join(scratch, "elsewhere", "app");
		await initRepo(twin);
		const mine = await createWorktree(outside, { name: "topic" });
		const theirs = await createWorktree(twin, { name: "topic" });
		expect(mine.path).toBe(path.join(workspace, "topic"));
		expect(path.dirname(path.dirname(theirs.path))).toBe(path.dirname(workspace));
		expect(path.basename(path.dirname(theirs.path))).toMatch(/^app-[0-9a-f]{7}$/);
		expect(path.basename(theirs.path)).toBe("topic");
		expect(await createWorktree(twin, { name: "next" })).toMatchObject({
			path: path.join(path.dirname(theirs.path), "next"),
		});
	});
	it("refuses an unforced delete that would lose an ignored file, and deletes once the main checkout has its copy", async () => {
		await initRepo(outside);
		await fs.writeFile(path.join(outside, ".gitignore"), ".env.local\n");
		gitSync(outside, "add", ".gitignore");
		gitSync(outside, "commit", "-q", "-m", "ignore");
		const wt = await stockShapedWorktree(outside, root, "local-files");
		await fs.writeFile(path.join(wt.path, ".env.local"), "TOKEN=mine\n");
		await expect(removeWorktree({ path: wt.path })).rejects.toMatchObject({
			code: "worktree_dirty",
			message: expect.stringContaining(".env.local"),
		});
		expect(await fs.readFile(path.join(wt.path, ".env.local"), "utf8")).toBe("TOKEN=mine\n");
		// The same bytes in the main checkout, as worktree seeding copies them: nothing is lost.
		await fs.writeFile(path.join(outside, ".env.local"), "TOKEN=mine\n");
		await removeWorktree({ path: wt.path });
		expect(await pathExists(wt.path)).toBe(false);
	});
	it("re-review B1: a forced close never deletes an ignored file no other copy has, nor a checkout on another branch", async () => {
		await initRepo(outside);
		await fs.writeFile(path.join(outside, ".gitignore"), ".env.local\n");
		gitSync(outside, "add", ".gitignore");
		gitSync(outside, "commit", "-q", "-m", "ignore");
		const wt = await stockShapedWorktree(outside, root, "forced-local");
		await fs.writeFile(path.join(wt.path, ".env.local"), "TOKEN=mine\n");
		await expect(removeWorktree({ path: wt.path, force: true })).rejects.toMatchObject({
			code: "worktree_remove_failed",
		});
		expect(await fs.readFile(path.join(wt.path, ".env.local"), "utf8")).toBe("TOKEN=mine\n");
		const moved = await stockShapedWorktree(outside, root, "switched");
		await fs.writeFile(path.join(moved.path, "draft.md"), "draft\n");
		gitSync(moved.path, "switch", "-q", "-c", "elsewhere");
		await expect(
			removeWorktree({ path: moved.path, force: true, branch: moved.branch } as never),
		).rejects.toMatchObject({ code: "worktree_remove_failed" });
		expect(await fs.readFile(path.join(moved.path, "draft.md"), "utf8")).toBe("draft\n");
	});
	it("delta review blocker 2: a forced close deletes only the work its dialog pinned, never a file saved after it opened", async () => {
		await initRepo(outside);
		const wt = await stockShapedWorktree(outside, root, "pinned");
		await fs.writeFile(path.join(wt.path, "first"), "first\n");
		// The close dialog pins who the checkout is and its work when it opens.
		const pinned = await coreGit<{ identity: unknown; work: unknown }>(
			"disk.removalWork",
			{ path: wt.path, keepBranch: true },
			1,
		);
		await fs.writeFile(path.join(wt.path, "later"), "saved in another editor\n");
		const forced = (approval: { identity: unknown; work: unknown }) =>
			removeWorktree({
				path: wt.path,
				force: true,
				branch: wt.branch,
				approvedIdentity: approval.identity,
				approvedWork: approval.work,
			} as never);
		await expect(forced(pinned)).rejects.toMatchObject({ code: "approval_changed" });
		expect(await fs.readFile(path.join(wt.path, "later"), "utf8")).toBe("saved in another editor\n");
		// A force that carries no pinned work approves nothing.
		await expect(removeWorktree({ path: wt.path, force: true, branch: wt.branch })).rejects.toMatchObject({
			code: "approval_changed",
		});
		expect(await pathExists(path.join(wt.path, "later"))).toBe(true);
		// The dialog reads again and lists `later` too: approving that removes the checkout.
		const again = await previewWorktreeRemoval({ path: wt.path, branch: wt.branch });
		expect(again.work.dirty.map(mark => mark.path).sort()).toEqual(["first", "later"]);
		await forced(again);
		expect(await pathExists(wt.path)).toBe(false);
	});
	it("refuses an unforced delete of a submodule checkout whose edits the person's ignore setting hides", async () => {
		const sub = path.join(scratch, "projects", "lib");
		await initRepo(sub);
		await initRepo(outside);
		gitSync(outside, "-c", "protocol.file.allow=always", "submodule", "--quiet", "add", sub, "lib");
		gitSync(outside, "commit", "-q", "-m", "submodule");
		const wt = await stockShapedWorktree(outside, root, "with-sub");
		gitSync(wt.path, "-c", "protocol.file.allow=always", "submodule", "--quiet", "update", "--init");
		gitSync(wt.path, "config", "submodule.lib.ignore", "all");
		await fs.writeFile(path.join(wt.path, "lib", "wip.txt"), "submodule work\n");
		await expect(removeWorktree({ path: wt.path })).rejects.toMatchObject({
			code: "worktree_dirty",
			message: expect.stringContaining("submodule"),
		});
		expect(await fs.readFile(path.join(wt.path, "lib", "wip.txt"), "utf8")).toBe("submodule work\n");
		// Re-review B1: forced too.
		await expect(removeWorktree({ path: wt.path, force: true })).rejects.toMatchObject({
			code: "worktree_remove_failed",
		});
		expect(await fs.readFile(path.join(wt.path, "lib", "wip.txt"), "utf8")).toBe("submodule work\n");
	});
	// A hosted runner's TEMP is an 8.3 short path (C:\Users\RUNNER~1\…); git answers with the long one. The caller's
	// spelling of the main checkout is the one its tabs and sessions use, so it comes back as given.
	it.skipIf(process.platform !== "win32")(
		"keeps the caller's spelling of the main checkout (a Windows short path)",
		async () => {
			await initRepo(outside);
			// Verbatim: Node's quoting would wrap the `for` loop's own quotes and cmd would name a path that does not exist.
			const short = spawnSync("cmd", ["/d", "/s", "/c", `"for %I in ("${outside}") do @echo %~sI"`], {
				encoding: "utf8",
				windowsVerbatimArguments: true,
			}).stdout.trim();
			if (!short || short.toLowerCase() === outside.toLowerCase()) return; // no 8.3 names on this volume
			const created = await createWorktree(short, { name: "short" });
			expect(created.baseCwd).toBe(short);
		},
	);
	it("names the branch with the user's prefix, keeps the folder name, and refuses a prefix git would reject", async () => {
		await initRepo(outside);
		const plain = await createWorktree(outside, { name: "plain" });
		expect(plain.branch).toBe("momo/plain");
		const created = await createWorktree(outside, { name: "login", branchPrefix: "alice/" });
		expect(created.branch).toBe("alice/login");
		expect(created.path).toBe(path.join(workspace, "login"));
		expect(gitSync(outside, "branch", "--list", "alice/login")).toContain("alice/login");
		await expect(createWorktree(outside, { name: "x", branchPrefix: "../evil/" })).rejects.toMatchObject({
			code: "invalid_name",
		});
	});
	it("skips an occupied folder and a taken generated branch without changing either", async () => {
		await initRepo(outside);
		await claimWorkspace();
		const first = path.join(workspace, "topic");
		await fs.mkdir(first);
		const taken = "alice/topic-2";
		const oldTip = gitSync(outside, "rev-parse", "HEAD");
		gitSync(outside, "branch", taken);
		gitSync(outside, "commit", "-q", "--allow-empty", "-m", "next");

		const made = await createWorktree(outside, { name: "Topic", branchPrefix: "alice/" });
		expect(made.path).toBe(path.join(workspace, "topic-3"));
		expect(made.branch).toBe("alice/topic-3");
		expect(gitSync(made.path, "branch", "--show-current")).toBe(made.branch);
		expect(gitSync(made.path, "rev-parse", "HEAD")).toBe(gitSync(outside, "rev-parse", "HEAD"));
		expect(await fs.readdir(first)).toEqual([]);
		expect(gitSync(outside, "branch", "--list", "alice/topic")).toBe("");
		expect(gitSync(outside, "rev-parse", taken)).toBe(oldTip);
		expect(await pathExists(path.join(workspace, "topic-2"))).toBe(false);
	});
	it("uses the last free folder for an exact branch and refuses a 101st attempt", async () => {
		await initRepo(outside);
		await claimWorkspace();
		for (let n = 1; n < 100; n++) {
			await fs.mkdir(path.join(workspace, n === 1 ? "x" : `x-${n}`));
		}
		const made = await createWorktree(outside, { name: "x", branch: { mode: "new", name: "work/mine" } });
		expect(made.path).toBe(path.join(workspace, "x-100"));
		expect(made.branch).toBe("work/mine");
		expect(gitSync(made.path, "branch", "--show-current")).toBe("work/mine");
		await expect(createWorktree(outside, { name: "x" })).rejects.toMatchObject({
			code: "worktree_create_failed",
			message: "No available worktree name after 100 attempts",
		});
		expect(gitSync(outside, "branch", "--list", "momo/*")).toBe("");
		expect(await pathExists(path.join(workspace, "x-101"))).toBe(false);
	});
	it("creates a missing worktree root and refuses a blocked mkdir before creating a branch", async () => {
		await initRepo(outside);
		const parent = path.join(scratch, "momo");
		await fs.writeFile(parent, "keep");
		await expect(createWorktree(outside, { name: "topic" })).rejects.toMatchObject({
			code: "worktree_create_failed",
		});
		expect(await fs.readFile(parent, "utf8")).toBe("keep");
		expect(gitSync(outside, "branch", "--list", "momo/topic")).toBe("");

		await fs.unlink(parent);
		const made = await createWorktree(outside, { name: "topic" });
		expect(made.path).toBe(path.join(workspace, "topic"));
		expect(gitSync(made.path, "branch", "--show-current")).toBe("momo/topic");
	});
	it("refuses a base folder that does not exist by naming it, never as a missing git", async () => {
		const gone = path.join(scratch, "projects", "gone");
		await expect(createWorktree(outside, { name: "x", baseCwd: gone })).rejects.toMatchObject({
			code: "file_not_found",
			message: `The folder "${gone}" does not exist.`,
		});
	});
	it("starts the worktree's branch at the branch, tag or commit baseRef names, and refuses one that is no commit or reads as an option", async () => {
		await initRepo(outside);
		const mainTip = gitSync(outside, "rev-parse", "HEAD");
		gitSync(outside, "switch", "-q", "-c", "release");
		gitSync(outside, "commit", "-q", "--allow-empty", "-m", "release work");
		const releaseTip = gitSync(outside, "rev-parse", "HEAD");
		gitSync(outside, "tag", "v1");
		gitSync(outside, "switch", "-q", "main");
		const startOf = async (name: string, baseRef?: string) =>
			gitSync((await createWorktree(outside, { name, ...(baseRef ? { baseRef } : {}) })).path, "rev-parse", "HEAD");
		expect(await startOf("by-default")).toBe(mainTip);
		expect(await startOf("by-head", "HEAD")).toBe(mainTip);
		expect(await startOf("by-branch", "release")).toBe(releaseTip);
		expect(await startOf("by-tag", "v1")).toBe(releaseTip);
		expect(await startOf("by-sha", releaseTip)).toBe(releaseTip);
		for (const baseRef of ["no-such-ref", "--upload-pack=x", "-b"])
			await expect(createWorktree(outside, { name: "bad", baseRef })).rejects.toMatchObject({
				code: "invalid_base",
			});
		// A refused base created nothing: no branch, no folder.
		expect(gitSync(outside, "branch", "--list", "momo/bad")).toBe("");
		expect(await pathExists(path.join(workspace, "bad"))).toBe(false);
	});
	it("checks out the exact branch the caller names: a new one, an existing local one, a remote one it then tracks", async () => {
		await initRepo(outside);
		const bare = path.join(scratch, "remote.git");
		gitSync(scratch, "init", "-q", "--bare", bare);
		gitSync(outside, "remote", "add", "origin", bare);
		gitSync(outside, "push", "-q", "origin", "main");
		gitSync(outside, "branch", "feature/local");
		gitSync(outside, "branch", "feature/remote");
		gitSync(outside, "push", "-q", "origin", "feature/remote");
		gitSync(outside, "branch", "-D", "feature/remote");

		const fresh = await createWorktree(outside, { name: "mine", branch: { name: "work/mine", mode: "new" } });
		expect(fresh.branch).toBe("work/mine");
		expect(gitSync(fresh.path, "rev-parse", "--abbrev-ref", "HEAD")).toBe("work/mine");
		expect(gitSync(fresh.path, "rev-parse", "HEAD")).toBe(gitSync(outside, "rev-parse", "main"));

		const local = await createWorktree(outside, { name: "local", branch: { name: "feature/local", mode: "local" } });
		expect(local.branch).toBe("feature/local");
		expect(gitSync(local.path, "rev-parse", "--abbrev-ref", "HEAD")).toBe("feature/local");

		const remote = await createWorktree(outside, {
			name: "remote",
			branch: { name: "feature/remote", mode: "remote", remote: "origin" },
		});
		expect(remote.branch).toBe("feature/remote");
		expect(gitSync(remote.path, "rev-parse", "--abbrev-ref", "feature/remote@{upstream}")).toBe(
			"origin/feature/remote",
		);
	});
	it("never renames a named branch: a taken, checked-out, missing or invalid name fails and leaves nothing behind", async () => {
		await initRepo(outside);
		const input = (branch: { name: string; mode: "new" | "local" | "remote"; remote?: string }) =>
			createWorktree(outside, { name: "x", branch });
		await expect(input({ name: "main", mode: "new" })).rejects.toThrow(/already exists/);
		// `main` is checked out in the user's own folder.
		await expect(input({ name: "main", mode: "local" })).rejects.toThrow(
			/already checked out|already used by worktree/,
		);
		await expect(input({ name: "ghost", mode: "local" })).rejects.toThrow(/does not exist/);
		await expect(input({ name: "ghost", mode: "remote", remote: "origin" })).rejects.toThrow(/does not exist/);
		await expect(input({ name: "bad name", mode: "new" })).rejects.toMatchObject({ code: "invalid_name" });
		expect(gitSync(outside, "branch", "--list")).toBe("* main");
		expect(gitSync(outside, "worktree", "list", "--porcelain").match(/^worktree /gm)).toHaveLength(1);
	});
	it("cuts a default-based worktree from the freshly fetched remote tip and says what the fetch brought", async () => {
		const bare = path.join(scratch, "remote.git");
		await initRepoWithRemote(outside, bare);
		gitSync(outside, "remote", "set-head", "origin", "main");
		gitSync(outside, "commit", "-q", "--allow-empty", "-m", "remote work");
		gitSync(outside, "push", "-q", "origin", "main");
		const remoteTip = gitSync(outside, "rev-parse", "HEAD");
		// This checkout has not seen the pushed commit: its main and origin/main stay one behind.
		gitSync(outside, "reset", "-q", "--hard", "HEAD~1");
		gitSync(outside, "update-ref", "refs/remotes/origin/main", "HEAD");

		const made = await createWorktree(outside, { name: "fresh", baseRef: "default" });
		expect(gitSync(made.path, "rev-parse", "HEAD")).toBe(remoteTip);
		expect(made.base).toEqual({ ref: "origin/main", fetched: true, behind: 1, subjects: ["remote work"] });
		expect(describePreparation(made)).toBe("origin/main fetched: 1 new commit(s) (remote work)");
		expect(gitSync(outside, "rev-parse", "main")).not.toBe(remoteTip);

		const head = await createWorktree(outside, { name: "head", baseRef: "HEAD" });
		expect(head.base).toBeUndefined();
	});
	it("leaves the repository lock free while a checkout waits for capacity, then creates it once", async () => {
		await initRepo(outside);
		const pool = process.env.MOMO_HEAVY_DIR;
		if (!pool) throw new Error("The test needs an isolated heavy pool");
		// Checkout admission uses `Pool::light` (`<MOMO_HEAVY_DIR>/light`, `cores()` slots) so heavy builds do not
		// hold checkouts; saturate that light pool here to test waiting while keeping the repository lock free.
		const env: NodeJS.ProcessEnv = {
			...process.env,
			MOMO_HEAVY_DIR: path.join(pool, "light"),
			MOMO_HEAVY_MIN_FREE_GB: "0",
		};
		delete env.MOMO_HEAVY_HELD;
		delete env.MOMO_HEAVY_SLOTS;
		const holder = spawn(nativeBinPath("momo"), ["heavy", "hold", "--all"], { env, stdio: "pipe" });
		const exited = once(holder, "exit");
		try {
			const held = await Promise.race([once(holder.stdout, "data"), exited]);
			expect(String(held[0])).toMatch(/^held \d/);
			const frames: WorktreeWaitFrame[] = [];
			const unused = async (): Promise<never> => {
				throw new Error("unexpected stock command");
			};
			const ctx: LocalCommandContext = {
				cwd: outside,
				bridge: { connected: true, request: unused },
				omp: { bin: "omp", version: "", run: unused },
				send: unused,
				worktreeWait: frame => frames.push(frame),
			};
			const seed = await stockShapedWorktree(outside, root, "seed");
			await fs.writeFile(path.join(outside, ".worktreeinclude"), ".env\n");
			const create = { type: "worktree_create", name: "queued", prepare: false, requestId: "creation-row" };
			const prepare = { type: "worktree_prepare", path: seed.path, requestId: "seed-row" };
			const opening = Promise.all([
				handlers.worktree_create!(create, ctx),
				handlers.worktree_create!(create, ctx),
				handlers.worktree_prepare!(prepare, ctx),
			]);
			await expect
				.poll(() => frames.map(f => [f.requestId, f.step]), { timeout: 10_000 })
				.toEqual(
					expect.arrayContaining([
						["creation-row", "create"],
						["seed-row", "prepare"],
					]),
				);
			for (const frame of frames) expect(["slots", "reservedVolume", "queue"]).toContain(frame.wait?.reason);
			await withRepoLock(outside, async () => {
				expect(await pathExists(path.join(workspace, "queued"))).toBe(false);
				expect(gitSync(outside, "branch", "--list", "momo/queued")).toBe("");
			});
			holder.stdin.end();
			const [first, again] = await opening;
			expect(first).toEqual(again);
			expect(gitSync(outside, "worktree", "list", "--porcelain").match(/^worktree /gm)).toHaveLength(3);
			for (const id of ["creation-row", "seed-row"]) {
				expect(frames.findLast(f => f.requestId === id)?.wait).toBeNull();
			}
		} finally {
			holder.stdin.end();
			await exited;
		}
	}, 30_000);
	it("refuses an unmeasurable destination before creating its branch, checking out files or running setup", async () => {
		await initRepo(outside);
		const missing = path.join(scratch, "missing-volume");
		await fs.symlink(missing, path.join(scratch, "momo"), "junction");
		await expect(createWorktree(outside, { name: "refused" })).rejects.toMatchObject({
			code: "worktree_admission",
		});
		expect(await pathExists(missing)).toBe(false);
		expect(gitSync(outside, "branch", "--list")).toBe("* main");
		expect(gitSync(outside, "worktree", "list", "--porcelain").match(/^worktree /gm)).toHaveLength(1);
	});
	it("answers a repeated request id with the same worktree, refuses it with other arguments, and leaves calls without one alone", async () => {
		await initRepo(outside);
		const request = { caller: "local", id: "6f9c1c1e-6d1b-4d1a-9f3e-0c3b8d1e2a11" };
		const [first, again] = await Promise.all([
			createWorktree(outside, { name: "same", request }),
			createWorktree(outside, { name: "same", request }),
		]);
		expect(again).toEqual(first);
		expect(await createWorktree(outside, { name: "same", request })).toEqual(first);
		expect(gitSync(outside, "worktree", "list", "--porcelain").match(/^worktree /gm)).toHaveLength(2);
		await expect(createWorktree(outside, { name: "other", request })).rejects.toMatchObject({
			code: "invalid_request",
		});
		const other = { caller: "phone-1", id: request.id };
		expect((await createWorktree(outside, { name: "same", request: other })).path).not.toBe(first.path);
		const plain = await createWorktree(outside, { name: "same" });
		expect(plain.path).not.toBe(first.path);
	});
	it("refuses a primary checkout under the root and a linked checkout subdirectory", async () => {
		const primary = path.join(root, "user-clone");
		await initRepo(primary);
		await expect(removeWorktree({ path: primary, force: true })).rejects.toMatchObject({
			code: "not_a_worktree",
		});
		const linked = await stockShapedWorktree(primary, root, "linked");
		const nested = path.join(linked.path, "nested");
		await fs.mkdir(nested);
		await expect(removeWorktree({ path: nested, force: true })).rejects.toMatchObject({
			code: "not_a_worktree",
		});
		expect(await pathExists(linked.path)).toBe(true);
	});
});

describe("renderer RPC timeouts", () => {
	it("wait at least as long as main can take to answer each worktree, PR and source-control command", () => {
		const budgets: Record<string, number> = {
			...WORKTREE_COMMAND_BUDGETS_MS,
			...PR_COMMAND_BUDGETS_MS,
			...SCM_COMMAND_BUDGETS_MS,
			github: GITHUB_COMMAND_BUDGET_MS,
		};
		for (const [type, budget] of Object.entries(budgets)) {
			// Only the type selects the timeout; the rest of the command is irrelevant here.
			const command = { type } as RpcCommand;
			expect(timeoutForCommand(command), type).toBeGreaterThanOrEqual(budget);
		}
	});
});
