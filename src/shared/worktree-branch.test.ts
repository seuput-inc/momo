import { describe, expect, it } from "vitest";
import { GUI_WORKTREE_BRANCH_PREFIX, worktreeBranchPrefix } from "./worktree-branch";

describe("worktreeBranchPrefix", () => {
	it("defaults a worktree tab's branch to momo/, and keeps the older omp/gui/ as a prefix the person may set", () => {
		expect(GUI_WORKTREE_BRANCH_PREFIX).toBe("momo/");
		expect(worktreeBranchPrefix(GUI_WORKTREE_BRANCH_PREFIX)).toBe("momo/");
		expect(worktreeBranchPrefix("omp/gui/")).toBe("omp/gui/");
	});

	it("keeps prefixes git accepts before a branch name", () => {
		for (const prefix of ["alice/", "feat-", "team/alice/", "wip_", "v1.2/", " alice/ "]) {
			expect(worktreeBranchPrefix(prefix)).toBe(prefix.trim());
		}
	});

	it("refuses what git would reject or what would run into the name", () => {
		for (const prefix of [
			"",
			"alice",
			"/alice/",
			"-alice/",
			"a//b/",
			"a/../b/",
			".hidden/",
			"a/.x-",
			"x.lock/",
			"has space/",
			"a~b/",
			"a:b/",
			"x".repeat(40).concat("/"),
			42,
			null,
		]) {
			expect(worktreeBranchPrefix(prefix)).toBeNull();
		}
	});
});
