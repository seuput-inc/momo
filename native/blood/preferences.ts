import { readSidebarPrefs, sidebarPatch } from "../../src/shared/sidebar-prefs";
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
}
