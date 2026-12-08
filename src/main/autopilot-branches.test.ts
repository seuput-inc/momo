import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { coreGit } from "./local/git/exec";
import { gitSync, initRepo } from "./local/git/test-repos";

// The branch reads are the core's (`crates/autopilot/src/autopilot/branches.rs`: `autopilot.branchEntries`,
// `autopilot.branchInfo`); the rules over them (what a run may take, the picker's order) are pinned there against the
// tables captured from the TypeScript they replaced.
interface Entry {
	name: string;
	local: boolean;
	remote: boolean;
	default: boolean;
	current: boolean;
	checkedOutAt?: string;
}

const readBranchEntries = (cwd: string, remote: string) =>
	coreGit<{ entries: Entry[]; defaultBranch: string | null }>("autopilot.branchEntries", { cwd, remote }, 2);
const readBranchInfo = (cwd: string, input: { toplevel: string; remote: string }) =>
	coreGit<{ repo: string; remote: string; defaultBranch: string | null; current: string | null }>(
		"autopilot.branchInfo",
		{ cwd, ...input },
		2,
	);

let tmp: string;
let main: string;
let bare: string;

beforeEach(async () => {
	tmp = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-ap-branches-")));
	main = path.join(tmp, "app");
	bare = path.join(tmp, "remote.git");
	await initRepo(main);
	gitSync(tmp, "init", "-q", "--bare", bare);
	gitSync(main, "remote", "add", "origin", bare);
	gitSync(main, "push", "-q", "origin", "main");
	gitSync(main, "remote", "set-head", "origin", "main");
});

afterEach(async () => {
	await fs.rm(tmp, { recursive: true, force: true });
});

describe("the repository's branches as the picker sees them", () => {
	it("lists local and remote branches once each, the default first, with where each is checked out", async () => {
		gitSync(main, "branch", "feature/a");
		gitSync(main, "branch", "feature/b");
		gitSync(main, "push", "-q", "origin", "feature/b", "feature/a:remote-only");
		gitSync(main, "branch", "-D", "feature/b");
		gitSync(main, "fetch", "-q", "origin");
		gitSync(main, "switch", "-q", "-c", "dev");
		const work = path.join(tmp, "wt-a");
		gitSync(main, "worktree", "add", "-q", work, "feature/a");

		const { entries, defaultBranch } = await readBranchEntries(main, "origin");
		expect(defaultBranch).toBe("main");
		// The default branch first, then the folder's own branch, then the rest in git's order.
		expect(entries.slice(0, 2).map(entry => entry.name)).toEqual(["main", "dev"]);
		const byName = Object.fromEntries(entries.map(entry => [entry.name, entry]));
		expect(byName.main).toMatchObject({ local: true, remote: true, default: true, current: false });
		expect(byName.main).not.toHaveProperty("checkedOutAt");
		expect(byName.dev).toMatchObject({ local: true, remote: false, current: true, checkedOutAt: main });
		expect(byName["feature/a"]).toMatchObject({ local: true, remote: false, checkedOutAt: work });
		expect(byName["feature/b"]).toMatchObject({ local: false, remote: true });
		expect(entries.map(entry => entry.name).sort()).toEqual(["dev", "feature/a", "feature/b", "main", "remote-only"]);
		expect(entries).toHaveLength(5);
	});

	it("reports where a branch is checked out (the user's folder, a run's worktree) and leaves a free one unmarked", async () => {
		gitSync(main, "branch", "free");
		gitSync(main, "branch", "held");
		gitSync(main, "worktree", "add", "-q", path.join(tmp, "wt-held"), "held");
		const { entries } = await readBranchEntries(main, "origin");
		const at = (name: string) => entries.find(entry => entry.name === name)?.checkedOutAt;
		expect(at("main")).toBe(main);
		expect(at("held")).toBe(path.join(tmp, "wt-held"));
		expect(at("free")).toBeUndefined();
	});

	it("allows the default branch once the folder has moved off it", async () => {
		gitSync(main, "switch", "-q", "-c", "dev");
		const { entries } = await readBranchEntries(main, "origin");
		expect(entries.find(entry => entry.name === "main")).toMatchObject({ current: false });
		expect(entries.find(entry => entry.name === "main")).not.toHaveProperty("checkedOutAt");
	});

	it("finds the default branch without a remote HEAD, and none in a repository without main or master", async () => {
		gitSync(main, "remote", "set-head", "origin", "--delete");
		expect((await readBranchEntries(main, "origin")).defaultBranch).toBe("main");
		gitSync(main, "branch", "-m", "trunk");
		const none = await readBranchEntries(main, "nowhere");
		expect(none.defaultBranch).toBeNull();
		expect(none.entries.map(entry => entry.name)).toEqual(["trunk"]);
	});

	it("hands the sheet the folder's own branch and no other name: no other local, remote or earlier run's branch", async () => {
		gitSync(main, "switch", "-q", "-c", "dev");
		gitSync(main, "branch", "feature/a");
		gitSync(main, "branch", "autopilot/2026-10-18");
		gitSync(main, "push", "-q", "origin", "feature/a:remote-only");
		gitSync(main, "fetch", "-q", "origin");
		const info = await readBranchInfo(main, { toplevel: main, remote: "origin" });
		expect(info).toEqual({ repo: main, remote: "origin", defaultBranch: "main", current: "dev" });
		// A detached folder has no branch to show.
		gitSync(main, "switch", "-q", "--detach");
		expect((await readBranchInfo(main, { toplevel: main, remote: "origin" })).current).toBeNull();
	});
});
