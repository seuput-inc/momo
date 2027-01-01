import type { SessionInfo } from "../../src/shared/ipc-types";
import {
	applySessionListDelta,
	compareSessionRows,
	diffSessionList,
	indexSessionRows,
	olderSessionListVersion,
} from "../../src/shared/session-list-delta";
import type { Compare } from "./verify";

export function verifyDeltas(compare: Compare) {
	const versions = [
		"",
		"run",
		"run.",
		"run.bad",
		"run.02.extra",
		...["", "run", "다른"].flatMap(epoch => [0, 1, 2, 9, 10, 100, Number.MAX_SAFE_INTEGER].map(n => `${epoch}.${n}`)),
	];
	compare(
		"catalog_version",
		versions.flatMap(a => versions.map(b => ({ a, b }))),
		({ a, b }) => olderSessionListVersion(a, b),
	);
	const paths = ["", "/a", "/A", "/한", "/😀", "/\ue000", "/aa", "/a🍑"];
	const rows = paths.flatMap(path =>
		["invalid", "1969-01-01", "1970-01-01", "2026-12-12", "2026-12-12T09:00:00+09:00"].map(
			(modified, i): SessionInfo => ({
				path,
				id: path,
				title: i % 2 ? "title" : null,
				cwd: "/work",
				created: "2026-01-01",
				modified,
				messageCount: 1,
				size: 10,
				status: "complete",
				firstMessage: "hi",
			}),
		),
	);
	const encode = (row: SessionInfo) => ({ path: row.path, time: Date.parse(row.modified) || 0 });
	const pairs = rows.flatMap(a => rows.map(b => ({ a, b })));
	compare(
		"catalog_order",
		pairs.map(({ a, b }) => ({ a: encode(a), b: encode(b) })),
		(_, i) => compareSessionRows(pairs[i].a, pairs[i].b),
	);
	const lists = [[], ...rows.map(row => [row]), ...pairs.map(({ a, b }) => [a, b]), [rows[3], rows[8], rows[2]]];
	compare(
		"catalog_index",
		lists.map(list => list.map(encode)),
		(_, i) => indexSessionRows(lists[i]) !== null,
	);
	const snapshots = Array.from({ length: 32 }, (_, mask) =>
		paths
			.slice(0, 5)
			.flatMap((_, i) => (mask & (1 << i) ? [rows[i * 5 + ((mask + i) % 5)]] : []))
			.sort(compareSessionRows),
	);
	snapshots.push([{ ...rows[1], title: "renamed" }], [rows[1]]);
	const changes = snapshots.flatMap(before => snapshots.map(after => ({ before, after })));
	const fields = ({ path, modified, title }: SessionInfo) => ({ path, modified, title });
	compare(
		"catalog_diff",
		changes.map(({ before, after }) => ({ before: before.map(fields), after: after.map(fields) })),
		(_, i) => {
			const { before, after } = changes[i];
			const delta = diffSessionList(before, after);
			return delta && { set: delta.set.map(row => after.indexOf(row)), remove: delta.remove };
		},
	);
	const batches = changes.map(({ before, after }, i) => {
		const set = [rows[i % rows.length], ...after, rows[(i + 1) % rows.length]];
		const remove = [paths[i % paths.length], paths[i % paths.length], "missing"];
		return { before, set, remove };
	});
	for (const before of snapshots) {
		batches.push({ before, set: [], remove: [] }, { before, set: [], remove: before.map(row => row.path) });
	}
	compare(
		"catalog_apply",
		batches.map(({ before, set, remove }) => ({
			rows: [...before, ...set].map(encode),
			base: before.length,
			remove,
		})),
		(_, i) => {
			const { before, set, remove } = batches[i];
			const all = [...before, ...set];
			return applySessionListDelta(before, { set, remove }).map(row => all.lastIndexOf(row));
		},
	);
}
