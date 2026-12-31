import { WORD_CHAR } from "../../resources/gui-bridge/word-char";
import { mentionAt } from "../../src/renderer/components/bots/rooms/room-mentions";
import type { Compare } from "./verify";

export function verifyMentions(compare: Compare) {
	const queries = [];
	for (const prefix of ["", "a", "가", "١", "_", "!", "🚀", "@a ", "x\n", "𐐀"])
		for (const tail of ["", "A", "한 글", "🚀", "a@b", "a\nb", "@", " a", "x\r", "a @z"]) {
			const text = prefix + "@" + tail;
			const wordUnits = text.split("").map(c => WORD_CHAR.test(c));
			let caret = 0;
			for (const c of text) {
				queries.push({ text, wordUnits, caret });
				caret += c.length;
			}
			queries.push({ text, wordUnits, caret });
		}
	compare("mention_query", queries, q => mentionAt(q.text, q.caret));
}
