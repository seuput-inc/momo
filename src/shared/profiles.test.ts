import { describe, expect, it } from "vitest";
import { DEFAULT_PROFILE_ID, parseProfilesState } from "./profiles";
import {
	inForeignProject,
	parseSidebarProjects,
	profileScopedProjects,
	profileScopedSessions,
	type SidebarProjectsState,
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
