import { inUseReport, tightestLimit } from "../../src/renderer/lib/usage-reports";
import { gaugeColumn, gaugeKey, sameGauge, usedShare } from "../../src/renderer/lib/usage-windows";
import type { UsageLimit } from "../../src/shared/rpc-types";
import type { Compare } from "./verify";

export function verifyGauges(compare: Compare) {
	const readings = [];
	for (const usedFraction of [undefined, 0, 0.25, 1, 1.1])
		for (const used of [undefined, 0, 1, 125]) {
			for (const limit of [undefined, 0, 3, 100])
				for (const resetsAt of [undefined, 999, 1000, 1001]) {
					readings.push({ usedFraction, used, limit, resetsAt, now: 1000 });
				}
		}
	compare("used_share", readings, reading => usedShare({ id: "x", label: "x", ...reading }, reading.now));

	const fractions = [null, 0, 0.25, 0.9, 1, 1.1];
	const series: (number | null)[][] = [[]];
	for (const a of fractions) for (const b of fractions) for (const c of fractions) series.push([a, b, c]);
	compare("tightest_limit", series, values => {
		const limits = values.map((value, i) => ({
			id: String(i),
			label: "test",
			usedFraction: value ?? undefined,
			used: 99,
			limit: 100,
		}));
		const best = tightestLimit({ limits });
		return best && { index: Number(best.limit.id), fraction: best.fraction };
	});

	const rows = [];
	for (const provider of ["a", "b"])
		for (const active of [true, false]) for (const present of [true, false]) rows.push({ provider, active, present });
	const reports = [];
	for (const provider of ["a", "b", "missing"])
		for (const a of rows)
			for (const b of rows)
				for (const c of rows) {
					reports.push({ provider, rows: [a, b, c] });
				}
	compare(
		"active_report",
		reports,
		({ provider, rows }) =>
			inUseReport(
				rows.map(({ provider, active, present }, fetchedAt) => ({
					provider,
					active,
					fetchedAt,
					limits: present ? [{ id: "x", label: "x" }] : [],
				})),
				provider,
			)?.fetchedAt ?? null,
	);

	const gauges: UsageLimit[] = [];
	for (const id of ["", "x", "p:", "p:5h", "q:5h", "p:5h:team", "p::team:x", 'a:"b', "한:주:😀"]) {
		for (const windowId of [undefined, "", "5h", "weekly"]) gauges.push({ id, windowId, label: "test" });
	}
	compare(
		"gauge_identity",
		gauges.flatMap(a => gauges.map(b => ({ a, b }))),
		({ a, b }) => ({
			column: gaugeColumn(a),
			key: JSON.parse(gaugeKey(a)) as [string, string | null],
			same: sameGauge(a, b),
		}),
	);
}
