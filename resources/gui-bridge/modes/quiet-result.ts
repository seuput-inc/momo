/** A bot answer ending in this line (any Markdown around it) is a quiet result: nothing is posted. */
export const NO_REPLY = "NO_REPLY";

/** What may stand before the marker on its line: a heading's, a list's or a quote's mark, then `**`, `_`, backticks. */
const DRESSED = /^\s*(?:#+\s*|[-*>]\s+)?[*_`~\s]*$/;
/** What closes that dressing, on the marker's own line: a fence closing on a later line means a quoted marker. */
const CLOSING = /^(?:[*_`~.]|[^\S\n])*/;
/** Punctuation and blanks that say nothing. Never a quote, a bracket, `>`, `|` or `?`: those belong to someone's words. */
const BLANK = /[\s\u0085\u200B-\u200F\u2060\uFEFF\uFFFD.,;:!*_\-·…–—。、，．！：；]/;
/** A letter that can be a stray token: never ASCII or Hangul, where one letter can be a word or a particle ("네"). */
const STRAY = /(?![\u1100-\u11FF\u3130-\u318F\uA960-\uA97F\uAC00-\uD7FF\uFFA0-\uFFDC])(?=[^A-Za-z])\p{Alphabetic}/u;

/** Whether what follows a marker is only leftovers: blanks, punctuation and one stray letter, however often. */
function isLeftover(after: string): boolean {
	let stray = "";
	for (const char of after.replace(CLOSING, "")) {
		if (BLANK.test(char)) continue;
		if (!STRAY.test(char) || (stray && char !== stray)) return false;
		stray = char;
	}
	return true;
}

/**
 * Where the line of the marker that ends `answer` starts, or -1 when the answer does not end in one. The marker is
 * alone on its line, Markdown dressing aside. A model with a long context can go on after it with a stray token
 * (`NO_REPLY 折\n\n折\n\n折`, Antigravity, #1007), so leftovers after it change nothing. Any word does.
 */
export function quietMarkerStart(answer: string): number {
	const at = answer.lastIndexOf(NO_REPLY);
	if (at < 0) return -1;
	const line = answer.lastIndexOf("\n", at) + 1;
	return DRESSED.test(answer.slice(line, at)) && isLeftover(answer.slice(at + NO_REPLY.length)) ? line : -1;
}

/**
 * Whether a bot's (or a routine's) answer is a quiet result: it ends in a `NO_REPLY` line ({@link quietMarkerStart}).
 * After Orca's `bot-quiet-result.ts`, re-implemented. The core's `quiet_result` (`schedules/engine.rs`) is the same
 * rule. Both check `quiet_result_cases.json` beside it.
 */
export function isQuietResult(answer: string): boolean {
	return quietMarkerStart(answer) >= 0;
}
