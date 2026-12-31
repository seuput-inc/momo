import { readSidebarPrefs, sidebarPatch } from "../../src/shared/sidebar-prefs";
import type { Compare } from "./verify";

export function verifySidebar(compare: Compare) {
	const ids = ["a", "A", "한", "🚀", " "];
	const lists: string[][] = [[]];
	for (const a of ids) {
		lists.push([a]);
		for (const b of ids) lists.push([a, b]);
	}
	const edits = lists.flatMap(current =>
		ids.flatMap(item => [true, false].map(present => ({ current, item, present }))),
	);
	compare("side_membership", edits, ({ current, item, present }) => {
		const state = readSidebarPrefs({ pinnedGroups: current, pinnedSessions: current, agentHidden: current });
		return {
			...sidebarPatch(state, { op: "set-group-pinned", cwd: item, pinned: present }),
			...sidebarPatch(state, { op: "set-session-pinned", path: item, pinned: present }),
			...sidebarPatch(state, { op: "set-agent-hidden", path: item, hidden: present }),
		};
	});
}
