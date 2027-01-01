import { splitAnswer } from "../../src/renderer/lib/question-history";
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
}
