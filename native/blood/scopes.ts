import { isPathWithin } from "../../src/shared/session-path-match";
import {
	inForeignProject,
	profileScopedProjects,
	profileScopedSessions,
	tabInForeignProject,
} from "../../src/shared/sidebar-projects";
import type { Compare } from "./verify";

export function verifyScopes(compare: Compare) {
	const windows = process.platform === "win32";
	const roots = [
		"",
		"/",
		"/tmp/p",
		"/private/tmp/p",
		"/tmp/q",
		"/tmp/p/../q",
		"C:/",
		"C:\\P",
		"c:/q",
		"\\\\host\\share",
		"//host/share/p",
		"relative",
		"wsl://host/p",
		"x://path",
	];
	const paths = roots.flatMap(root =>
		["", "/", "/child", "/한/🌱", "/./a", "/../q", "/a/../../p", "/..x", "x", "\\child", "\\..\\q"].map(
			tail => root + tail,
		),
	);
	const pairs = roots.flatMap(root => paths.map(folder => ({ root, folder, windows })));
	compare("scope_within", pairs, ({ folder, root }) => isPathWithin(folder, root));
	const mappings: Record<string, string>[] = [
		{},
		{ "/wt": "/tmp/p", "/tmp/p": "/local", "C:/P": "/tmp/q", "/nested": "/wt" },
	];
	const states = [
		[],
		["/tmp/p"],
		["C:/p", "/tmp/q"],
		["\\\\host\\share", "relative"],
		["/tmp/p", "/tmp/p", "C:/q"],
	].flatMap(foreign =>
		mappings.map(worktrees => ({
			foreign,
			worktrees,
			windows,
		})),
	);
	const folders = [...paths, "/wt", "/wt/child", "/nested", "C:/P", "c:/p", "/local", "/tmp/p/../local"];
	const locations = states.flatMap(state => folders.map(cwd => ({ state, cwd })));
	compare("scope_foreign", locations, ({ state, cwd }) => inForeignProject(state, cwd));
	const candidates = [undefined, "", "/tmp/p/child", "/wt", "/local", "c:/p", "/tmp/p/../q"];
	const tabs = states.flatMap(state =>
		candidates.flatMap(cwd => candidates.flatMap(path => candidates.map(baseCwd => ({ state, cwd, path, baseCwd })))),
	);
	compare("scope_tab", tabs, ({ state, cwd, path, baseCwd }) =>
		tabInForeignProject(state, {
			cwd,
			worktree: path === undefined && baseCwd === undefined ? undefined : { path, baseCwd },
		}),
	);
	const lists = states.flatMap(state =>
		[
			[],
			folders,
			...roots.map(root => [root, "/tmp/p", root, "/wt", root + "/child", "c:/p", "/private/tmp/p", "/tmp/p/../q"]),
		].map(items => ({ state, items })),
	);
	compare("scope_projects", lists, ({ state, items }) => {
		const projects = items.map((path, addedAt) => ({ path, addedAt }));
		const input = { ...state, projects, removed: [] };
		const output = profileScopedProjects(input);
		return { reuse: input === output, indices: output.projects.map(entry => projects.indexOf(entry)) };
	});
	compare("scope_sessions", lists, ({ state, items }) => {
		const sessions = items.map(cwd => ({ cwd }));
		const output = profileScopedSessions(sessions, state);
		return { reuse: sessions === output, indices: output.map(entry => sessions.indexOf(entry)) };
	});
}
