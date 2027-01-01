import type { Compare } from "./verify";

export async function verifyOverview(compare: Compare) {
	const { percentText, resetCompact } = await import("../../src/renderer/components/usage/usage-display");
	const shares = new Set([0, -1, 1, 1.25, 10]);
	for (let i = 0; i <= 200; i++) {
		const half = (i + 0.5) / 100;
		for (const step of [-1, 0, 1]) shares.add(half + step * Number.EPSILON);
	}
	compare("overview_percent", [null, ...shares], value => percentText(value ?? undefined));
	const resets = [-1, 0, 1700000000000].flatMap(now => {
		const times = new Set([0, now]);
		for (const seconds of [0, 1, 59, 60, 61, 3599, 3600, 3660, 7200, 86399, 86400, 90000, 604800])
			for (const delta of [-1, 0, 1]) times.add(now + seconds * 1000 + delta);
		return [null, ...times].map(at => ({ now, at }));
	});
	compare("overview_reset", resets, ({ at, now }) => resetCompact(at ?? undefined, now));
}
