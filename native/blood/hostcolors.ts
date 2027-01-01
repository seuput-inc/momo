import {
	autoDeviceColor,
	DEVICE_COLORS,
	deviceColorOf,
	isDeviceColorChoice,
} from "../../src/renderer/lib/device-color";
import { FOLD_LIMIT, parseSidebarFolds } from "../../src/renderer/lib/sidebar-memory";
import type { Compare } from "./verify";

export function verifyHostColors(compare: Compare) {
	const choices = [...DEVICE_COLORS, "none"] as const;
	const labels = [
		"",
		"automatic",
		"red",
		"한",
		"🚀",
		...choices.flatMap(color => [color, color.toUpperCase(), " " + color, color + " ", color + "\n", color + "!"]),
	];
	compare("device_choice", labels, isDeviceColorChoice);
	const hosts = [
		"",
		"a",
		"A",
		"한글",
		"🚀",
		"e\u0301",
		"é",
		"abcdefghi",
		"0",
		"__proto__",
		...Array.from({ length: 256 }, (_, i) => "device-" + i + String.fromCodePoint(0x1f300 + i)),
	];
	const samples = [
		...hosts,
		...Array.from({ length: 11172 }, (_, i) => "host-" + String.fromCodePoint(0xac00 + i)),
		...Array.from({ length: 200 }, (_, i) => "x".repeat(i + 1)),
	];
	compare("device_auto", samples, autoDeviceColor);
	const headers = hosts.flatMap(id =>
		[undefined, ...choices].flatMap(choice => [false, true].map(local => ({ id, choice, local }))),
	);
	compare("device_header", headers, ({ id, choice, local }) => deviceColorOf(id, choice, local));
	const keys = [
		"",
		" ",
		"local",
		"0",
		"01",
		"__proto__",
		"🚀".repeat(100),
		"🚀".repeat(101),
		"한".repeat(200),
		"a".repeat(201),
	];
	const sizes = [0, 1, FOLD_LIMIT - 1, FOLD_LIMIT, FOLD_LIMIT + 1, 2 * FOLD_LIMIT];
	const records: Record<string, unknown>[] = keys.flatMap(key =>
		[...labels, null, 0, false, ["blue"], {}].map(value => ({ [key]: value })),
	);
	for (const size of sizes) {
		const rows = Array.from({ length: size }, (_, i) => ["id" + i, choices[i % choices.length]]);
		records.push(
			Object.fromEntries(rows),
			Object.fromEntries([...rows, ["1", "teal"], ["tail", "none"], ["bad", "Blue"]]),
		);
	}
	compare(
		"device_saved",
		records.map(record =>
			Object.entries(record).map(([key, value]) => ({ key, value: typeof value === "string" ? value : "" })),
		),
		(_, i) =>
			Object.entries(parseSidebarFolds({ deviceColors: records[i] }).deviceColors).map(([key, value]) => ({
				key,
				value,
			})),
	);
	const entries = keys.flatMap(id => keys.flatMap(name => [true, false].map(offline => ({ id, name, offline }))));
	const rosters = entries.flatMap(entry => {
		const next = { id: entry.id, name: "next", offline: !entry.offline };
		return [[entry], [entry, next], [next, entry]];
	});
	for (const size of sizes) {
		const rows = Array.from({ length: size }, (_, i) => ({ id: "id" + i, name: "host" + i, offline: i % 2 === 0 }));
		rosters.push(
			rows,
			[...rows, ...rows.toReversed()],
			[...rows.slice(0, 1), ...rows, { id: "extra", name: "", offline: false }],
		);
	}
	compare("device_hosts", rosters, knownHosts =>
		parseSidebarFolds({ knownHosts }).knownHosts.map(({ id, name, offline }) => ({
			id,
			name,
			offline: offline === true,
		})),
	);
}
