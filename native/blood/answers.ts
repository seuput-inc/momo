import {
	answerOf,
	answerProgress,
	answersText,
	answerWords,
	type DecisionAnswer,
	picksOf,
	questionLine,
	togglePick,
	withRecommendations,
	writeAnswer,
	writtenOf,
} from "../../src/renderer/components/bots/items/item-model";
import type { Compare } from "./verify";

type Answer = { picks: string[]; text: string };
function original(a: Answer) {
	return answerOf(a.picks, a.text);
}
export function verifyAnswers(compare: Compare) {
	const texts = ["", " ", "\t\n", "  ok  ", "\u00a0가, 나\ufeff", "0", "a\nb", "🚀"];
	const samples: Answer[] = [];
	for (const picks of [[], [""], ["A"], ["B, C"], ["가", "A"], ["A", "A"], [" ", "", "🚀"]])
		for (const text of texts) samples.push({ picks, text });
	compare("answer_words", samples, a => answerWords(original(a)));

	function normalized(answer: DecisionAnswer): Answer {
		return { picks: picksOf(answer), text: writtenOf(answer) };
	}
	const options = ["A", "B, C", "가", "🚀"];
	const changes = samples.flatMap(answer => [true, false].map(multi => ({ answer, multi })));
	const toggles = changes.flatMap(change => options.map(option => ({ ...change, option })));
	compare("answer_toggle", toggles, ({ multi, answer, option }) =>
		normalized(togglePick({ question: "Q", options, multi }, original(answer), option)),
	);

	const edits = changes.flatMap(change => texts.map(text => ({ ...change, text })));
	compare("answer_write", edits, ({ answer, multi, text }) =>
		normalized(writeAnswer({ question: "Q", options, multi }, original(answer), text)),
	);

	const recommendations = changes.flatMap(change =>
		[undefined, 0, 1, 2, 3, 4, 5].map(recommended => ({ ...change, options: [...options, ""], recommended })),
	);
	compare("answer_recommend", recommendations, ({ answer, ...decision }) =>
		normalized(
			withRecommendations({ text: "", options: [], decisions: [{ ...decision, question: "Q" }] }, [
				original(answer),
			])[0] ?? null,
		),
	);

	const groups: Answer[][] = [[]];
	for (const a of samples) {
		groups.push([a]);
		for (const b of [samples[0], samples[3], samples[24], samples[37]]) groups.push([a, b]);
	}
	const headings = ["**First**", "- 둘째", "3. Last"];
	const summaries = groups.flatMap(answers =>
		[1, 2, 3].map(n => ({ answers, labels: headings.slice(0, n).map(questionLine) })),
	);
	compare("answer_summary", summaries, ({ answers, labels }) => {
		const question = {
			text: headings[0],
			options: [],
			decisions:
				labels.length === 1
					? undefined
					: headings.slice(0, labels.length).map(question => ({ question, options: [] })),
		};
		const values = answers.map(original);
		return { ...answerProgress(question, values), text: answersText(question, values) };
	});
}
