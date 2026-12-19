import { describe, expect, it } from "vitest";
import {
	isMomoWorktreeFolder,
	type ProjectOrigin,
	pathBaseName,
	projectDisplayName,
	worktreeFolderSlug,
	worktreeKindOf,
	worktreeLabel,
} from "./project-origin";

const agentLabel = "병렬 작업";

describe("worktreeKindOf", () => {
	it("recognizes a parallel child from the branch", () => {
		expect(worktreeKindOf("momo/agent/agent-5wxp8i")).toBe("agent");
		// An older Momo's agent branch is still an agent's; a worktree tab's branch, old or new, is not.
		expect(worktreeKindOf("omp/agent/agent-5wxp8i")).toBe("agent");
		expect(worktreeKindOf("momo/feature")).toBe("other");
		expect(worktreeKindOf("omp/gui/feature")).toBe("other");
		expect(worktreeKindOf(null)).toBe("other");
	});
});

describe("isMomoWorktreeFolder", () => {
	it("knows a worktree in ~/momo/workspaces/<repo> and an older Momo's gui-<name>-<hash7>, nothing else", () => {
		expect(isMomoWorktreeFolder("/Users/me/momo/workspaces/app/fix-login")).toBe(true);
		expect(isMomoWorktreeFolder("C:\\Users\\me\\Momo\\Workspaces\\app-1a2b3c4\\fix\\")).toBe(true);
		expect(isMomoWorktreeFolder("/Users/me/.omp/wt/gui-fix-login-1234567")).toBe(true);
		expect(isMomoWorktreeFolder("/Users/me/momo/workspaces/app")).toBe(false);
		expect(isMomoWorktreeFolder("/Users/me/momo/workspaces/app/fix/src")).toBe(false);
		expect(isMomoWorktreeFolder("/Users/me/momo/chats")).toBe(false);
		expect(isMomoWorktreeFolder("/work/acme-web")).toBe(false);
		expect(worktreeFolderSlug("/Users/me/momo/workspaces/app/fix-login")).toBe("fix-login");
	});
});

describe("worktreeFolderSlug / pathBaseName", () => {
	it("strips Momo's gui-<name>-<hash7> dressing and nothing else", () => {
		expect(worktreeFolderSlug("/Users/me/.omp/wt/abc/gui-2026-10-17-1ccaba4")).toBe("2026-10-17");
		expect(worktreeFolderSlug("/Users/me/.omp/wt/abc/gui-agent-5wxp8i-23abcde")).toBe("agent-5wxp8i");
		expect(worktreeFolderSlug("/work/acme-web")).toBe("acme-web");
		expect(worktreeFolderSlug("C:\\work\\gui-x-0123456\\")).toBe("x");
	});

	it("reads either separator and ignores trailing ones", () => {
		expect(pathBaseName("/a/b/")).toBe("b");
		expect(pathBaseName("C:\\a\\b")).toBe("b");
		expect(pathBaseName("")).toBe("");
	});
});

describe("labels", () => {
	const main: ProjectOrigin = { project: "acme-web", root: "/repo/acme-web", worktree: null };
	const linked = (branch: string | null): ProjectOrigin => ({
		...main,
		worktree: { kind: worktreeKindOf(branch), branch, slug: "w" },
	});

	it("a child reads as its title (else its kind), another worktree as its branch", () => {
		expect(projectDisplayName(linked("omp/agent/agent-1"), "gui-x", agentLabel, "Approach A")).toBe(
			"acme-web · Approach A",
		);
		expect(projectDisplayName(linked("omp/agent/agent-1"), "gui-x", agentLabel, "  ")).toBe("acme-web · 병렬 작업");
		expect(projectDisplayName(linked("omp/gui/feature"), "gui-x", agentLabel)).toBe("acme-web · omp/gui/feature");
		expect(worktreeLabel(linked(null), agentLabel)).toBe("w");
	});

	it("a main checkout and an unknown folder keep the fallback", () => {
		expect(projectDisplayName(main, "acme-web", agentLabel)).toBe("acme-web");
		expect(projectDisplayName(null, "gone", agentLabel)).toBe("gone");
	});
});
