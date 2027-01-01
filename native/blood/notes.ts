import { escapeNoteBody, quoteExcerpt } from "../../src/renderer/lib/review-notes";
import type { Compare } from "./verify";

export function verifyNotes(compare: Compare) {
	const tokens = ["", "plain", "한글🚀", "\\", '"', "\n", "\r", "\r\n", '\\"', "\t", "> ", "　"];
	const bodies = tokens.flatMap(a => tokens.flatMap(b => tokens.map(c => a + b + c)));
	compare("note_escape", bodies, escapeNoteBody);
	const excerpts = ["\r\n", "\n", "\r"].flatMap(sep =>
		Array.from({ length: 18 }, (_, n) =>
			tokens.map(t => "　" + Array.from({ length: n }, (_, i) => (i % 3 === 1 ? "" : i + t)).join(sep) + "\t"),
		).flat(),
	);
	compare("note_quote", excerpts, quoteExcerpt);
}
