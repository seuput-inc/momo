import { usedShare } from "../../src/renderer/lib/usage-windows";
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
}
