import { describe, expect, it } from "vitest";
import { botFolderOf, botRowOwners, inBotRoot, orphanBotRow } from "./bot-row-owners";
import { chatWorkspaces, isChatWorkspace, managedBotRoots, workspaceRepoName } from "./momo-paths";
import { isChatSession, workspaceProjectOf } from "./sidebar-rows";

describe("Momo's own folders", () => {
	it("manage an older Momo's ~/.omp/bots beside the canonical ~/.momo/bots", () => {
		expect(managedBotRoots("/home/ada/.momo/bots")).toEqual(["/home/ada/.momo/bots", "/home/ada/.omp/bots"]);
		expect(managedBotRoots("C:\\Users\\ada\\.momo\\bots")).toEqual([
			"C:\\Users\\ada\\.momo\\bots",
			"C:\\Users\\ada\\.omp\\bots",
		]);
		// An older host names its legacy root alone; any other root is the only one.
		expect(managedBotRoots("/home/ada/.omp/bots")).toEqual(["/home/ada/.omp/bots"]);
		expect(managedBotRoots("/tmp/bots")).toEqual(["/tmp/bots"]);
	});

	it("keep a legacy bot's chats under it and hide an orphan there", () => {
		const root = "/home/ada/.momo/bots";
		const owners = botRowOwners([{ folder: "/home/ada/.omp/bots/old", home: null, sessions: [] }]);
		expect(inBotRoot("/home/ada/.omp/bots/old/sub", root)).toBe(true);
		expect(inBotRoot("/home/ada/.omp/work", root)).toBe(false);
		expect(botFolderOf(owners, { path: "/s/a.jsonl", cwd: "/home/ada/.omp/bots/old/sub" }, root)).toBe(
			"/home/ada/.omp/bots/old",
		);
		expect(orphanBotRow(owners, { path: "/s/b.jsonl", cwd: "/home/ada/.omp/bots/gone" }, root)).toBe(true);
		expect(orphanBotRow(owners, { path: "/s/c.jsonl", cwd: "/home/ada/.momo/bots/gone" }, root)).toBe(true);
	});

	it("count sessions in ~/momo/chats and an older Momo's ~/.omp/work as chats", () => {
		expect(chatWorkspaces("/home/ada/momo/chats")).toEqual(["/home/ada/momo/chats", "/home/ada/.omp/work"]);
		expect(chatWorkspaces("C:\\Users\\ada\\momo\\chats")).toEqual([
			"C:\\Users\\ada\\momo\\chats",
			"C:\\Users\\ada\\.omp\\work",
		]);
		expect(isChatWorkspace("/home/ada/.omp/work", "/home/ada/momo/chats")).toBe(true);
		expect(isChatWorkspace("/home/ada/project", "/home/ada/momo/chats")).toBe(false);
		expect(isChatWorkspace("/home/ada/momo/chats", null)).toBe(false);
		expect(isChatSession({ cwd: "/home/ada/.omp/work" }, "/home/ada/momo/chats")).toBe(true);
		// A Windows path is one whatever its case and slashes; a POSIX one keeps its case.
		expect(isChatWorkspace("c:/users/ada/MOMO/Chats/", "C:\\Users\\Ada\\momo\\chats")).toBe(true);
		expect(isChatWorkspace("C:/Users/Ada/.OMP/Work", "C:\\Users\\Ada\\Momo\\Chats")).toBe(true);
		expect(managedBotRoots("C:\\Users\\Ada\\.Momo\\Bots")).toEqual([
			"C:\\Users\\Ada\\.Momo\\Bots",
			"C:\\Users\\Ada\\.omp\\bots",
		]);
		expect(isChatWorkspace("/home/ada/Momo/Chats", "/home/ada/momo/chats")).toBe(false);
		// An older host names `~/.omp/work` itself.
		expect(isChatSession({ cwd: "/home/ada/.omp/work" }, "/home/ada/.omp/work")).toBe(true);
	});
});

describe("a worktree Momo put in ~/momo/workspaces", () => {
	it("names its <repo> folder, in either slash style, and nothing for any other folder", () => {
		expect(workspaceRepoName("/Users/ada/momo/workspaces/momo/agent-32822818")).toBe("momo");
		expect(workspaceRepoName("C:\\Users\\ada\\Momo\\Workspaces\\app-1a2b3c4\\agent-1")).toBe("app-1a2b3c4");
		expect(workspaceRepoName("/Users/ada/momo/workspaces/momo")).toBeNull();
		expect(workspaceRepoName("/Users/ada/code/momo")).toBeNull();
	});

	it("is the one listed project its <repo> folder names", () => {
		const projects = ["/Volumes/BACKUP/github/momo", "/Users/ada/code/app"];
		expect(workspaceProjectOf("/Users/ada/momo/workspaces/momo/agent-1", projects)).toBe(projects[0]);
		expect(workspaceProjectOf("/Users/ada/momo/workspaces/app-1a2b3c4/agent-1", projects)).toBe(projects[1]);
		expect(workspaceProjectOf("/Users/ada/momo/workspaces/other/agent-1", projects)).toBeUndefined();
		expect(workspaceProjectOf("/Users/ada/momo/workspaces/momo/agent-1", [...projects, "/x/momo"])).toBeUndefined();
		expect(workspaceProjectOf("/Users/ada/code/momo", projects)).toBeUndefined();
	});
});
