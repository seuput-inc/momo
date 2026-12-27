import { describe, expect, it } from "vitest";
import type { SessionInfo } from "./ipc-types";
import {
	applySessionListDelta,
	compareSessionRows,
	diffSessionList,
	indexSessionRows,
	olderSessionListVersion,
	sameSessionRow,
} from "./session-list-delta";

const row = (path: string, modified: string, extra: Partial<SessionInfo> = {}): SessionInfo => ({
	path,
	id: path,
	title: null,
	cwd: "/work",
	created: "2026-10-01T00:00:00.000Z",
	modified,
	messageCount: 1,
	size: 10,
	status: "complete",
	firstMessage: "hi",
	...extra,
});

describe("session list deltas", () => {
	it("matches a full rebuild across 1,200 indexed changes, including moves, ties and repeated paths", () => {
		let seed = 129;
		const pick = (limit: number) => {
			seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
			return Math.floor((seed / 2 ** 32) * limit);
		};
		const paths = [...Array.from({ length: 32 }, (_, i) => `/${i}`), "/😀", "/\ue000"];
		const path = () => paths[pick(paths.length)];
		const dates = ["invalid", "1970-01-01", "2026-12-12", "2026-12-12T09:00:00+09:00", "2026-11-11"];
		let rows: SessionInfo[] = [];
		const index = indexSessionRows(rows);
		if (!index) throw new Error("expected an index");
		for (let step = 0; step < 1200; step++) {
			const delta = {
				set: Array.from({ length: pick(6) }, () => row(path(), dates[pick(dates.length)], { size: pick(5) })),
				remove: Array.from({ length: pick(5) }, path),
			};
			const expected = applySessionListDelta(rows, delta);
			const prior = rows;
			rows = applySessionListDelta(rows, delta, index);
			expect(rows).toEqual(expected);
			expect(index.rows).toBe(rows);
			expect(index.byPath.size).toBe(rows.length);
			for (const entry of rows) {
				const old = prior.find(p => p.path === entry.path);
				if (index.byPath.get(entry.path) !== entry || (old && sameSessionRow(old, entry) && old !== entry))
					throw new Error(`lost identity at step ${step} for ${entry.path}`);
			}
		}
	});

	it("reuses a no-op array and refuses unsorted, ambiguous or unrelated bases", () => {
		const a = row("/a", "2026-10-30");
		const b = row("/b", "2026-10-29");
		expect(indexSessionRows([b, a])).toBeNull();
		expect(indexSessionRows([a, { ...b, path: a.path }])).toBeNull();
		const rows = [a, b];
		const index = indexSessionRows(rows);
		expect(applySessionListDelta(rows, { set: [{ ...a }], remove: ["/a", "/absent"] }, index)).toBe(rows);
		expect(applySessionListDelta([b, a], { set: [], remove: ["/a"] }, index)).toEqual([b]);
		expect(index?.rows).toBe(rows);
		expect(index?.byPath.get("/a")).toBe(a);
	});

	it("rebuilds the list it describes, in one order, keeping the rows that did not change", () => {
		const before = [
			row("/c", "2026-10-30T10:00:00.000Z"),
			row("/b", "2026-10-30T09:00:00.000Z"),
			row("/a", "2026-10-30T09:00:00.000Z"),
			row("/gone", "2026-10-29T00:00:00.000Z"),
		].sort(compareSessionRows);
		// Equal times order by path, so a receiver's sort gives the sender's order.
		expect(before.map(entry => entry.path)).toEqual(["/c", "/a", "/b", "/gone"]);
		const after = [
			row("/a", "2026-10-30T11:00:00.000Z", { size: 20 }),
			row("/new", "2026-10-30T10:30:00.000Z"),
			row("/c", "2026-10-30T10:00:00.000Z"),
			row("/b", "2026-10-30T09:00:00.000Z", { heldOnHost: true }),
		].sort(compareSessionRows);
		const delta = diffSessionList(before, after);
		expect(delta?.set.map(entry => entry.path).sort()).toEqual(["/a", "/b", "/new"]);
		expect(delta?.remove).toEqual(["/gone"]);
		const rebuilt = applySessionListDelta(before, delta ?? { set: [], remove: [] });
		expect(rebuilt).toEqual(after);
		expect(rebuilt[2]).toBe(before[0]);
	});

	it("says nothing changed for the same rows, and tells a field that appeared or went", () => {
		const rows = [row("/a", "2026-10-30T10:00:00.000Z")];
		expect(
			diffSessionList(
				rows,
				rows.map(entry => ({ ...entry })),
			),
		).toBeNull();
		expect(sameSessionRow(row("/a", "x"), row("/a", "x", { kind: "chat" }))).toBe(false);
		expect(sameSessionRow(row("/a", "x", { openedBySession: null }), row("/a", "x", { openedBySession: "/o" }))).toBe(
			false,
		);
	});

	it("orders versions of one run only", () => {
		expect(olderSessionListVersion("e1.2", "e1.10")).toBe(true);
		expect(olderSessionListVersion("e1.10", "e1.2")).toBe(false);
		expect(olderSessionListVersion("e1.2", "e2.10")).toBe(false);
	});
});
