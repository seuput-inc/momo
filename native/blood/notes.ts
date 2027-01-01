import { escapeNoteBody } from "../../src/renderer/lib/review-notes";
import type { Compare } from "./verify";

export function verifyNotes(compare: Compare) {
	const tokens = ["", "plain", "한글🚀", "\\", '"', "\n", "\r", "\r\n", '\\"', "\t", "> ", "　"];
	const bodies = tokens.flatMap(a => tokens.flatMap(b => tokens.map(c => a + b + c)));
	compare("note_escape", bodies, escapeNoteBody);
}
