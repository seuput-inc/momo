import {
	readSidebarPrefs,
	SIDEBAR_ENTRY_FIELDS,
	sidebarPatch,
	withoutWorkspaceLastUsed,
} from "../../src/shared/sidebar-prefs";
import type { Compare } from "./verify";

function rows(map?: Record<string, string>) {
	return map ? Object.entries(map).map(([key, value]) => ({ key, value })) : null;
}
export function verifyPreferences(compare: Compare) {
	const maps = [
		{},
		{ "/a": "A" },
		{ "/a": "A", "/b": "B", "/c": "A" },
		{ "/a": "", "/b": "한", "/c": " A " },
	] as Record<string, string>[];
	const values = [null, "", " ", "A", " A ", "\ufeff한\u00a0", "🚀", "B"];
	const edits = maps.flatMap(map =>
		["/a", "/b", "/c", "/new"].flatMap(key => values.map(value => ({ current: rows(map)!, key, value }))),
	);
	const asMap = (entries: { key: string; value: string }[]) => Object.fromEntries(entries.map(e => [e.key, e.value]));
	compare("side_alias", edits, q =>
		rows(
			sidebarPatch(readSidebarPrefs({ groupAliases: asMap(q.current) }), {
				op: "set-group-alias",
				cwd: q.key,
				alias: q.value,
			}).groupAliases,
		),
	);

	const renames = maps.flatMap(map =>
		["", "A", "B", "한", " A ", "missing"].flatMap(from => values.map(to => ({ current: rows(map)!, from, to }))),
	);
	compare("side_rename", renames, q =>
		rows(
			sidebarPatch(readSidebarPrefs({ projectGroups: asMap(q.current) }), {
				op: "rename-project-group",
				from: q.from,
				to: q.to,
			}).projectGroups,
		),
	);

	const entries = edits.flatMap(edit => SIDEBAR_ENTRY_FIELDS.map(field => ({ ...edit, field })));
	for (const size of [499, 500, 501])
		for (const key of ["k0", "new"])
			for (const value of [null, "updated"]) {
				const current = Array.from({ length: size }, (_, i) => ({ key: "k" + i, value: "old" }));
				entries.push({ current, key, value, field: "projectColors" });
			}
	compare("side_entry", entries, q =>
		rows(
			sidebarPatch(readSidebarPrefs({ [q.field]: asMap(q.current) }), {
				op: "set-entry",
				field: q.field,
				key: q.key,
				value: q.value,
			})[q.field],
		),
	);

	const recent = (map: Record<string, number>) => Object.entries(map).map(([key, at]) => ({ key, at }));
	const times = (list: { key: string; at: number }[]) => Object.fromEntries(list.map(r => [r.key, r.at]));
	const workspaces = [0, 1, 4, 99, 100, 101].map(size =>
		Array.from({ length: size }, (_, i) => ({ key: "/w" + i, at: 1 + (i % 7) })),
	);
	const touches = workspaces.flatMap(current =>
		["/w0", "/w3", "/w99", "/new"].flatMap(cwd =>
			[-1, 0, 1, 7, 8, 9, 1700000000000].map(now => ({ current, cwd, now })),
		),
	);
	compare("workspace_touch", touches, q =>
		recent(
			sidebarPatch(
				readSidebarPrefs({ workspaceLastUsed: times(q.current) }),
				{ op: "touch-workspace", cwd: q.cwd },
				q.now,
			).workspaceLastUsed!,
		),
	);

	const stored = [
		{ key: "/Repo", at: 2 },
		{ key: "/repo", at: 1 },
		{ key: "", at: 7 },
		{ key: "/bad", at: 0 },
		{ key: "/other", at: -1 },
		{ key: "/REPO", at: 9 },
		{ key: "/한", at: 5 },
	];
	const removals = Array.from({ length: stored.length + 1 }, (_, i) => stored.slice(0, i)).flatMap(current =>
		["/repo", "/Repo", "/한", "/bad", "", "/missing"].flatMap(folder =>
			[true, false].map(fold => ({ current, folder, fold })),
		),
	);
	compare("workspace_remove", removals, q => {
		const result = withoutWorkspaceLastUsed({ workspaceLastUsed: times(q.current) }, q.folder, (a, b) =>
			q.fold ? a.toLowerCase() === b.toLowerCase() : a === b,
		);
		return { changed: result.changed, kept: recent(result.next.workspaceLastUsed) };
	});
}
