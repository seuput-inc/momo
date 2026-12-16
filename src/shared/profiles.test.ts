import { describe, expect, it } from "vitest";
import { DEFAULT_PROFILE_ID, parseProfilesState } from "./profiles";
import {
	inForeignProject,
	parseSidebarProjects,
	profileScopedProjects,
	profileScopedSessions,
	type SidebarProjectsState,
	tabInForeignProject,
} from "./sidebar-projects";

const state: SidebarProjectsState = {
	projects: [
		{ path: "/work/app", addedAt: 1 },
		{ path: "/clients/app", addedAt: 2 },
		{ path: "C:\\work\\site", addedAt: 3 },
	],
	removed: [],
	worktrees: { "/home/me/.omp/wt/gui-app-1234567": "/clients/app" },
	foreign: ["/clients/app", "C:\\work\\site"],
};

describe("local profiles in the sidebar list", () => {
	it("leaves another profile's projects out, keeping a project with the same folder name", () => {
		expect(profileScopedProjects(state).projects.map(entry => entry.path)).toEqual(["/work/app"]);
		const none = { ...state, foreign: undefined };
		expect(profileScopedProjects(none)).toBe(none);
	});

	it("hides the sessions of another profile's project: its folder, a subfolder and a worktree cut from it", () => {
		const sessions = [
			{ cwd: "/work/app" },
			{ cwd: "/work/application" },
			{ cwd: "/clients/app" },
			{ cwd: "/clients/app/packages/ui" },
			{ cwd: "/home/me/.omp/wt/gui-app-1234567" },
			{ cwd: "C:\\work\\site\\docs" },
			{ cwd: "/clients/application" },
		];
		expect(profileScopedSessions(sessions, state).map(session => session.cwd)).toEqual([
			"/work/app",
			"/work/application",
			"/clients/application",
		]);
		expect(inForeignProject(state, "")).toBe(false);
		const none = { foreign: [], worktrees: {} };
		expect(profileScopedSessions(sessions, none)).toBe(sessions);
	});

	it("matches a Windows project by any spelling: either slash, drive case, a trailing separator", () => {
		for (const cwd of ["c:\\work\\site\\docs", "C:/work/site", "c:/WORK/Site/", "C:\\work\\site\\"])
			expect(inForeignProject(state, cwd), cwd).toBe(true);
		expect(inForeignProject(state, "C:\\work\\sites")).toBe(false);
		const spelled = { ...state, foreign: ["c:/WORK/site/"] };
		expect(inForeignProject(spelled, "C:\\work\\site\\docs")).toBe(true);
		expect(profileScopedProjects(spelled).projects.map(entry => entry.path)).toEqual(["/work/app", "/clients/app"]);
		// A POSIX folder keeps its case.
		expect(inForeignProject(state, "/Clients/app")).toBe(false);
		expect(inForeignProject(state, "/clients/app/")).toBe(true);
		// A backslash there is a letter of a name, never the end of a folder's.
		const odd = { ...state, foreign: ["/clients/a\\b"] };
		expect(inForeignProject(odd, "/clients/a\\b/src")).toBe(true);
		expect(inForeignProject(odd, "/clients/a\\b\\copy")).toBe(false);
	});

	it("hides an open tab of another profile's project by its folder or the checkout its worktree was cut from", () => {
		expect(tabInForeignProject(state, { cwd: "/work/app" })).toBe(false);
		expect(tabInForeignProject(state, { cwd: "/clients/app/src" })).toBe(true);
		// A worktree being made that no list names yet: its binding names the main checkout.
		expect(
			tabInForeignProject(state, {
				cwd: "/tmp/wt/fresh",
				worktree: { path: "/tmp/wt/fresh", baseCwd: "C:/work/site" },
			}),
		).toBe(true);
		expect(tabInForeignProject({ foreign: [], worktrees: {} }, { cwd: "/clients/app" })).toBe(false);
	});

	it("reads `foreign` back from a push and drops anything malformed", () => {
		const parsed = parseSidebarProjects({ ...state, foreign: ["/clients/app", 3, "", "/clients/app"] });
		expect(parsed.foreign).toEqual(["/clients/app"]);
		expect(parseSidebarProjects({ projects: [], removed: [] }).foreign).toBeUndefined();
	});
});

describe("parseProfilesState", () => {
	it("keeps well-formed profiles and falls back to the default profile", () => {
		expect(
			parseProfilesState({
				active: "p-1",
				profiles: [
					{ id: "default", name: "", createdAt: 1, projects: ["/a"] },
					{ id: "p-1", name: "Work", createdAt: 2, projects: ["/b", 4] },
					{ name: "no id" },
					null,
				],
			}),
		).toEqual({
			active: "p-1",
			profiles: [
				{ id: "default", name: "", createdAt: 1, projects: ["/a"] },
				{ id: "p-1", name: "Work", createdAt: 2, projects: ["/b"] },
			],
		});
		expect(parseProfilesState(undefined)).toEqual({ active: DEFAULT_PROFILE_ID, profiles: [] });
	});
});
