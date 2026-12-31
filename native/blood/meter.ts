import { contextTone, contextUsageView } from "../../src/renderer/lib/context-usage";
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

	const tones = [];
	for (const contextWindow of [0, 100, 1000])
		for (const compactAt of [null, -1, 0, 80, 100, 800]) {
			const thresholds = [contextWindow * 0.8, contextWindow * 0.95, (compactAt ?? 0) * 0.85, compactAt ?? 0];
			const readings = new Set(thresholds.flatMap(n => [n - 1, n, n + 1]).filter(n => n >= 0));
			for (const tokens of readings) tones.push({ view: contextUsageView({ contextWindow, tokens }), compactAt });
		}
	compare("context_tone", tones, ({ view, compactAt }) => contextTone(view, compactAt ?? undefined));
}
