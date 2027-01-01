import { questionLine } from "../../src/renderer/components/bots/items/item-model";
import {
	historyAnswer,
	historyQuestion,
	mergeHistory,
	readEnded,
	splitAnswer,
} from "../../src/renderer/lib/question-history";
import type { EndedQuestion } from "../../src/shared/items-v2";
import type { Compare } from "./verify";

export function verifyQuestions(compare: Compare) {
	const menus = [
		[],
		["A", "B"],
		["A", "A, B", "B"],
		["A, B", "A", "A"],
		["", "B", "A"],
		["가", "가, 나", "🚀"],
		["🚀", "🚀, A", "A"],
	];
	const labels = ["", "A", "B", "A, B", "가", "가, 나", "🚀", "🚀, A", "기타"];
	const answers = labels.flatMap(a =>
		labels.flatMap(b => [a + ", " + b, a + "," + b, "　" + a + ", " + b + ", 메모\n다음　"]),
	);
	compare(
		"question_split",
		menus.flatMap(options => answers.map(answer => ({ options, answer }))),
		({ options, answer }) => splitAnswer(options, answer),
	);
	const translate = (key: string, params?: Record<string, string>) =>
		params ? key + ":" + Object.values(params).join("|") : key;
	const base = {
		key: "demo",
		title: "Work",
		question: { text: "Ready?", options: ["A", "B"] },
		outcome: "answered" as const,
		at: 1,
	};
	const sources: EndedQuestion[] = [
		{ ...base, source: "ask" },
		{ ...base, source: "item", item: "demo", number: 1, bot: "a" },
		{ ...base, source: "approval" },
		{ ...base, source: "access", bot: "a" },
	];
	const summaries = sources.flatMap(row =>
		[undefined, true, false].flatMap(confirmed =>
			[undefined, "", "\t 한\n글　🚀", ...answers].map(answer => ({ ...row, confirmed, answer })),
		),
	);
	compare("question_answer", summaries, row => historyAnswer(row, translate));
	const headlines = ["", " ", "질문\n다음", "Allow tool: ", "Allow tool:  demo "];
	for (const prefix of ["", "MCP Tool ", "default_api:", "MCP Tool default_api:"])
		for (const namespace of ["", "momo/", "momo:", "mcp_momo_", "mcp__momo__", "other/"])
			for (const tool of ["momo_ui", "a2ui", "momo_a2ui", "other"])
				headlines.push("Allow tool: " + prefix + namespace + tool);
	const prompts = sources.flatMap(row =>
		headlines.flatMap(text =>
			(row.source === "access" ? [undefined, "", "docs"] : [undefined]).map(service => ({
				...row,
				service,
				question: { ...row.question, text },
			})),
		),
	);
	compare("question_title", prompts, row => historyQuestion(row, translate));
	const outcomes: EndedQuestion["outcome"][] = ["answered", "self_decided", "expired", "withdrawn", "canceled"];
	const detailed: EndedQuestion[] = [];
	const decisions = ["**Q**", "다음", "Q"].map(question => ({ question, options: ["A", "A, B", "B"] }));
	for (const outcome of outcomes)
		for (const count of [0, 1, 2, 3])
			for (const answer of [
				undefined,
				"A, B, note",
				"Q → A\n다음 → B",
				"intro\nQ → A\nmore\n다음 → B\nQ → A, B",
				"다음 → B\nQ → A",
				"Q → \nQ → B",
			])
				for (const answers of [undefined, [], ["B"], ["A, B, note", "B", "A"]])
					detailed.push({
						...sources[0],
						outcome,
						answer,
						answers,
						question: { ...base.question, decisions: decisions.slice(0, count) },
					});
	for (const row of sources) for (const confirmed of [true, false]) detailed.push({ ...row, confirmed });
	compare(
		"question_detail",
		detailed.map(row => ({ ...row, heads: row.question.decisions?.map(d => questionLine(d.question)) ?? [] })),
		row => readEnded(row, translate),
	);
	const batches = Array.from({ length: 128 }, (_, seed) => {
		const devices = [undefined, "studio", "phone"];
		const feeds = devices.map((device, i) => ({
			device,
			deviceName: device ? device.toUpperCase() : undefined,
			rows: Array.from({ length: (seed >> (2 * i)) % 4 }, (_, j) => ({
				key: "abcdef"[(seed + i * 2 + j) % 6],
				at: (seed + i + j) % 3,
			})),
			next: seed >= 64 && ((seed % 7) + 1) & (1 << i) ? { at: 1, number: 1 } : null,
		}));
		return seed % 2 ? feeds : [feeds[0], feeds[2], feeds[1]];
	});
	compare(
		"question_merge",
		batches.flatMap(feeds => [0, 1, 2, 3, 5, 6, 10].map(count => ({ feeds, count }))),
		({ feeds, count }) => {
			const { rows, more } = mergeHistory(
				feeds.map(feed => ({ ...feed, rows: feed.rows.map(row => ({ ...sources[0], ...row })) })),
				count,
			);
			return {
				rows: rows.map(({ key, at, device, deviceName }) => ({
					key,
					at,
					device: device ?? null,
					deviceName: deviceName ?? null,
				})),
				more,
			};
		},
	);
}
