import type { Compare } from "./verify";

export async function verifyOverview(compare: Compare) {
	const { percentText } = await import("../../src/renderer/components/usage/usage-display");
	const shares = new Set([0, -1, 1, 1.25, 10]);
	for (let i = 0; i <= 200; i++) {
		const half = (i + 0.5) / 100;
		for (const step of [-1, 0, 1]) shares.add(half + step * Number.EPSILON);
	}
	compare("overview_percent", [null, ...shares], value => percentText(value ?? undefined));
}
