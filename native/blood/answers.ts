import { answerOf, answerWords } from "../../src/renderer/components/bots/items/item-model";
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
}
