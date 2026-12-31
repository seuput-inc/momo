import { contextTone, contextUsageView } from "../../src/renderer/lib/context-usage";
import {
	averageTokensPerSecond,
	EMPTY_TURN_METER,
	readMessageUsage,
	reportedOutputTokens,
	summarizeMessagesUsage,
	turnMeterTokens,
} from "../../src/renderer/lib/turn-meter";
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

	const rates = [];
	for (const finalTokens of [0, 1, 100, 12345])
		for (const output of [null, -1, 0, 1, 2.5, 512])
			for (const duration of [-1, 0, 99, 100, 100.01, 101, 333, 1000, 60000])
				rates.push({ finalTokens, output, duration });
	compare("token_rate", rates, ({ finalTokens, output, duration }) => {
		const liveReportedTokens = reportedOutputTokens({
			role: "assistant",
			content: [],
			timestamp: 0,
			usage: { output },
		});
		const tokens = turnMeterTokens({ ...EMPTY_TURN_METER, finalTokens, liveReportedTokens });
		return { tokens, rate: averageTokensPerSecond(tokens, duration) };
	});
	const records = [];
	for (const input of [-1, 0, 10]) {
		for (const total of [null, -1, 0, 0.125]) {
			for (let flags = 0; flags < 128; flags++) {
				records.push({
					input,
					output: flags & 1 ? 7 : 0,
					totalTokens: flags & 2 ? 42 : 0,
					cacheRead: flags & 4 ? 3 : 0,
					cacheWrite: flags & 8 ? 4 : 0,
					cost: { total },
					costKnown: Boolean(flags & 16),
					costPartial: Boolean(flags & 32),
					aggregate: Boolean(flags & 64),
				});
			}
		}
	}
	compare("message_usage", records, record => {
		const usage = readMessageUsage(record);
		return usage && { ...usage, costTotal: usage.costTotal ?? null };
	});
	const messages: {
		assistant: boolean;
		duration: number;
		usage: { output: number; cost: { total: number | null }; costPartial: boolean };
	}[] = [];
	for (const assistant of [false, true])
		for (const duration of [100, 101, 750]) {
			for (const [output, total, costPartial] of [
				[0, null, false],
				[0, 1, false],
				[5, 0, false],
				[7, null, false],
				[10, 0.25, true],
				[20, 0.5, false],
			] as const) {
				messages.push({ assistant, duration, usage: { output, cost: { total }, costPartial } });
			}
		}
	const groups = [[], ...messages.flatMap(a => messages.map(b => [a, b]))];
	compare("usage_group", groups, group =>
		summarizeMessagesUsage(
			group.map(({ assistant, duration, usage }) => ({
				role: assistant ? "assistant" : "user",
				content: [],
				timestamp: 0,
				duration,
				usage,
			})),
		),
	);
}
