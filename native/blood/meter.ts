import { contextUsageView } from "../../src/renderer/lib/context-usage";
import type { Compare } from "./verify";
export function verifyMeter(compare: Compare) {
	const samples = [];
	for (const capacity of [0, 1, 100, 128000, 1000000])
		for (const tokens of [0, 1, 79, 80, 95, 100, 129000]) {
			for (const limit of [0, 100, 128000])
				for (const used of [0, 1, 80, 95, 101, 128000]) samples.push({ capacity, tokens, limit, used });
			samples.push({ capacity, tokens, limit: 0, used: null });
		}
	compare("context_view", samples, ({ capacity, tokens, limit, used }) =>
		contextUsageView(
			{ contextWindow: capacity, tokens },
			used === null ? undefined : { contextWindow: limit, usedTokens: used },
		),
	);
}
