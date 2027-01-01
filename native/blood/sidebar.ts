import {
	deviceGroupKey,
	FOLD_LIMIT,
	isRememberedSession,
	parseSidebarFamilies,
	parseSidebarFolds,
	withFlag,
} from "../../src/renderer/lib/sidebar-memory";
import { RAIL_PINS, readSidebarPrefs, sidebarPatch } from "../../src/shared/sidebar-prefs";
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

	const orders = [...lists, [""], ["a", "", "a"], ["A", "한", "A", "a"], ["🚀", " ", "🚀"]];
	const permutations = lists.flatMap(current => orders.map(order => ({ current, order })));
	compare(
		"side_order",
		permutations,
		q =>
			sidebarPatch(readSidebarPrefs({ groupOrder: q.current }), { op: "set-group-order", order: q.order })
				.groupOrder ?? null,
	);

	const batches = permutations.flatMap(q => [true, false].map(archived => ({ ...q, archived })));
	compare(
		"side_archive",
		batches,
		q =>
			sidebarPatch(readSidebarPrefs({ archivedSessions: q.current }), {
				op: "set-sessions-archived",
				ids: q.order,
				archived: q.archived,
			}).archivedSessions ?? null,
	);

	const rails = [];
	for (let mask = 0; mask < 2 ** RAIL_PINS.length; mask++) {
		const current = RAIL_PINS.filter((_, i) => mask & (1 << i));
		for (const pin of RAIL_PINS) for (const pinned of [true, false]) rails.push({ current, pin, pinned });
	}
	compare(
		"side_rail",
		rails,
		q =>
			sidebarPatch(readSidebarPrefs({ railPins: q.current }), { op: "set-rail-pin", pin: q.pin, pinned: q.pinned })
				.railPins ?? null,
	);

	const changes = [];
	for (const size of [0, 1, 3, 299, 300]) {
		const current = Array.from({ length: size }, (_, i) => ({ list: "group-" + i, order: ["old-" + i] }));
		for (const list of ["group-0", "group-2", "new", ""])
			for (const order of [[], [""], ["x", "x", "", "y"], ["한", "🚀"]]) changes.push({ current, list, order });
	}
	for (const n of [499, 500, 501])
		changes.push({ current: [], list: "new", order: ["", "s0", ...Array.from({ length: n }, (_, i) => "s" + i)] });
	compare("side_sessions", changes, q => {
		const state = readSidebarPrefs({ sessionOrder: Object.fromEntries(q.current.map(row => [row.list, row.order])) });
		const next = sidebarPatch(state, { op: "set-session-order", list: q.list, order: q.order }).sessionOrder;
		return Object.entries(next ?? {}).map(([list, order]) => ({ list, order }));
	});
	const devices = ["", "local", "host:1", "기기", "🚀", "a\nb", "a\r", "01", "__proto__"];
	const folders = [...devices, "/", "/a", "/a/", "C:\\work", "//share", "한글", " x "];
	compare(
		"fold_group",
		devices.flatMap(device => folders.map(cwd => ({ device, cwd }))),
		({ device, cwd }) => deviceGroupKey(device, cwd),
	);
	const sessionKeys = [
		...new Set([
			...folders,
			...["", "tab:", "Tab:", " tab:", "tab", "tab：", "path:", "🚀"].flatMap(prefix =>
				["a", "한", "🚀"].flatMap(unit =>
					[0, 1, 2, 97, 98, 99, 100, 101, 195, 196, 197, 198, 199, 200, 201].map(n => prefix + unit.repeat(n)),
				),
			),
		]),
	];
	compare("fold_session", sessionKeys, isRememberedSession);
	const sizes = [0, 1, 2, FOLD_LIMIT - 1, FOLD_LIMIT, FOLD_LIMIT + 1, FOLD_LIMIT * 2];
	const paths = sizes.flatMap(n => {
		const rows = Array.from({ length: n }, (_, i) => "s" + i);
		return [
			rows,
			[...rows, "s0", "tab:x", "", "s1"],
			["s1", ...rows, "🚀".repeat(101), "s0", "한"],
			[...rows, ...rows.toReversed()],
		];
	});
	compare(
		"fold_families",
		paths.flatMap(expanded => paths.map(hidden => ({ expanded, hidden }))),
		parseSidebarFamilies,
	);
	const flagKeys = [
		"0",
		"1",
		"10",
		"01",
		"4294967294",
		"4294967295",
		"__proto__",
		"constructor",
		"bots",
		"agents",
		"",
		"🚀",
		"row0",
		"row49",
		"new",
	];
	function flags(record: Record<string, boolean>) {
		return Object.entries(record).map(([key, value]) => ({ key, value }));
	}
	const records = sizes.flatMap(n => {
		const keys = Array.from({ length: n }, (_, i) => "row" + i);
		return [keys, [...flagKeys.slice(0, 10), ...keys]].map(list =>
			Object.fromEntries(list.map((k, i) => [k, i % 2 === 0])),
		);
	});
	const updates = records.flatMap(record =>
		flagKeys.flatMap(key => [false, true].map(value => ({ record, key, value }))),
	);
	compare(
		"fold_flag",
		updates.map(({ record, key, value }) => ({ rows: flags(record), key, value })),
		(_, i) => {
			const { record, key, value } = updates[i];
			return flags(withFlag(record, key, value));
		},
	);
	const menus: Record<string, unknown>[] = [...records];
	for (const key of [...flagKeys, "phone", "schedules", "한".repeat(200), "🚀".repeat(101)])
		for (const bots of [undefined, true, false])
			for (const value of [true, false, 0, "true", null, {}, []]) menus.push({ bots, [key]: value });
	compare(
		"fold_menu",
		menus.map(menu =>
			Object.entries(menu).map(([key, value]) => ({ key, value: typeof value === "boolean" ? value : null })),
		),
		(_, i) => flags(parseSidebarFolds({ navHidden: menus[i] }).navHidden),
	);
}
