import { inUseReport, tightestLimit } from "../../src/renderer/lib/usage-reports";
import { accountWindows, gaugeColumn, gaugeKey, sameGauge, usedShare } from "../../src/renderer/lib/usage-windows";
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

	const windows: { rows: UsageLimit[]; model: string | null }[] = [];
	const pool: UsageLimit[] = [
		"p:5h",
		"p:weekly",
		"p:daily",
		"p:monthly:alpha",
		"p:7d:beta",
		"p:other:gamma",
		"p:1w",
		"p:5h",
		"p:weekly",
		"p:daily",
	].map((id, i) => ({
		id,
		label: String(i),
		usedFraction: [0.2, 0.8, 0.8, 0.1, 0.9, 0.5, 0, 1, undefined, 0.6][i],
		windowId: i === 9 ? "2h" : undefined,
	}));
	for (let mask = 0; mask < 256; mask++) {
		const rows = pool.filter((_, i) => (i < 8 ? mask & (1 << i) : mask & (1 << (i - 8))));
		for (const model of [null, "", "vendor/ALPHA-v2", "beta", "gamma"]) windows.push({ rows, model });
	}
	compare(
		"account_windows",
		windows.map(({ rows, model }) => ({
			rows: rows.map(({ usedFraction, ...gauge }) => ({ gauge, usedFraction })),
			model,
		})),
		(_, i) => {
			const { rows, model } = windows[i];
			return accountWindows(rows, model === null ? undefined : { model }).map(entry => rows.indexOf(entry.limit));
		},
	);
}
