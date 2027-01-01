import { historyAnswer, splitAnswer } from "../../src/renderer/lib/question-history";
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
}
