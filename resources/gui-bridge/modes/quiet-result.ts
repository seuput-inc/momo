/** A bot answer ending in this line (any Markdown around it) is a quiet result: nothing is posted. */
export const NO_REPLY = "NO_REPLY";

/** What may stand before the marker on its line: a heading's or a list's mark, then `**`, `_`, backticks. Never `>`. */
const DRESSED = /^[\s\u0085]*(?:#+[\s\u0085]*|[-*][\s\u0085]+)?[*_`~\s\u0085]*$/;
/** What closes that dressing, on the marker's own line: a fence closing on a later line means a quoted marker. */
const CLOSING = /^(?:[*_`~.\u0085]|[^\S\n])*/;
/** Punctuation and blanks that say nothing. Never a quote, a bracket, `>`, `|` or `?`: those belong to someone's words. */
const BLANK = /[\s\u0085\u200B-\u200F\u2060\uFEFF\uFFFD.,;:!*_\-·…–—。、，．！：；]/;
/** A letter that can be a stray token: never a number (`Ⅳ`), nor ASCII or Hangul, where one letter can be a word ("네"). */
const STRAY =
	/(?![\u1100-\u11FF\u3130-\u318F\uA960-\uA97F\uAC00-\uD7FF\uFFA0-\uFFDC]|\p{N})(?=[^A-Za-z])\p{Alphabetic}/u;

/** Whether only Markdown stands between the start of a line and its marker. */
export function isMarkerDressing(before: string): boolean {
	return DRESSED.test(before);
}

/**
 * Whether what follows a marker is only leftovers: blanks, punctuation and one stray letter. The letter stands alone on
 * its line (`谢谢` is a word), and either on the marker's line or on several lines (`好` alone on a later line is an
 * answer). While the text is `growing`, a letter on a later line can still repeat.
 */
export function isLeftover(after: string, growing = false): boolean {
	let stray = "";
	let count = 0;
	let first = 0;
	for (const [index, line] of after.replace(CLOSING, "").split("\n").entries()) {
		const letters = Array.from(line).filter(char => !BLANK.test(char));
		if (!letters.length) continue;
		if (letters.length > 1 || !STRAY.test(letters[0]) || (stray && letters[0] !== stray)) return false;
		stray = letters[0];
		if (!count++) first = index;
	}
	return count !== 1 || first === 0 || growing;
}

/**
 * Whether a bot's (or a routine's) answer is a quiet result: it ends in a marker alone on its line, Markdown dressing
 * aside. A model with a long context can go on after it with a stray token (`NO_REPLY 折\n\n折\n\n折`, Antigravity,
 * #1007), so leftovers after it change nothing. Any word does. After Orca's `bot-quiet-result.ts`, re-implemented. The
 * core's `quiet_result` (`schedules/engine.rs`) is the same rule. Both check `quiet_result_cases.json` beside it.
 */
export function isQuietResult(answer: string): boolean {
	const at = answer.lastIndexOf(NO_REPLY);
	if (at < 0) return false;
	const line = answer.lastIndexOf("\n", at) + 1;
	return isMarkerDressing(answer.slice(line, at)) && isLeftover(answer.slice(at + NO_REPLY.length));
}
