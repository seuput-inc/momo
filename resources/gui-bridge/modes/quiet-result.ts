/** A bot answer ending in this line (any Markdown around it) is a quiet result: nothing is posted. */
export const NO_REPLY = "NO_REPLY";

/** A heading or list mark, Markdown emphasis and punctuation. Never a blockquote or a question. */
const DRESSED = /^(?:[\s\u0085]*(?:#+|[-*][\s\u0085]))?[*_`~\s\u0085.,;:!·…。、，．！：；]*$/;
/** What closes that dressing, on the marker's own line: a fence closing on a later line means a quoted marker. */
const CLOSING = /^(?:[*_`~.,;:!·…。、，．！：；"'’”\u0085]|[^\S\n])*/;
/** Punctuation and blanks that say nothing. Never a quote, a bracket, `>`, `|` or `?`: those belong to someone's words. */
const BLANK = /[\s\u0085\u200B-\u200F\u2060\uFEFF\uFFFD.,;:!*_\-·…–—。、，．！：；]/;
/** A letter that can be a stray token: never a number (`Ⅳ`), nor ASCII or Hangul, where one letter can be a word ("네"). */
const STRAY =
	/^(?![\u1100-\u11FF\u3130-\u318F\uA960-\uA97F\uAC00-\uD7FF\uFFA0-\uFFDC]|\p{N})(?=[^A-Za-z])\p{Alphabetic}/u;
const SENTENCE = /^[ \t]+[A-Z](?:[a-z]|$)/;
const STOP = /[.!…。．！]$/;

/** Whether only dressing stands between the start of a line and its marker. */
export function isMarkerDressing(before: string): boolean {
	return DRESSED.test(before);
}

/** A stray fragment fused to a marker or a new sentence after it can start a retry, before the next marker
 * is visible. Buffer only during streaming. Ordinary Korean particles and inline explanations keep streaming. */
export function pendingQuietRetry(text: string): boolean {
	const at = text.indexOf(NO_REPLY);
	if (at < 0 || !isMarkerDressing(text.slice(0, at))) return false;
	const rest = text.slice(at + NO_REPLY.length);
	return SENTENCE.test(rest) || fusedFragment(rest);
}

function fusedFragment(rest: string): boolean {
	return STRAY.test(rest) && /^\p{Alphabetic}+(?:[\s\u0085]|$)/u.test(rest);
}

/**
 * The suffix to cut, given the position of its final marker. Repeated markers can run together, or a model can
 * start with the marker, talk to itself and retry after a full stop (#1130). Keep an ordinary sentence before a
 * glued marker. A space in prose ("say NO_REPLY"), a quoted example or a property name isn't a delimiter.
 */
export function markerStartOnLine(text: string, at: number): number {
	const line = text.lastIndexOf("\n", at) + 1;
	const before = text.slice(line, at);
	if (line && /["'“‘]$/.test(text.slice(0, line).trimEnd()) && /["'’”]/.test(text.slice(at))) return -1;
	const parts = before.split(NO_REPLY);
	if (parts.every(isMarkerDressing)) return line;
	const stem = before.replace(/[*_`~]+$/, "");
	const glued = STOP.test(stem);
	if (parts.length > 1 && isMarkerDressing(parts[0])) {
		const retry = before.slice(parts[0].length + NO_REPLY.length);
		// Capitalization alone can't distinguish a retry from "NO_REPLY Filter defaults to `NO_REPLY`".
		if (
			glued ||
			(fusedFragment(retry) && /[\s\u0085`]$/.test(retry)) ||
			(SENTENCE.test(retry) && STOP.test(stem.trimEnd()))
		)
			return line;
	}
	if (!glued || /^\s*(?:>|(?:[\w$]+\.)+$)/.test(stem)) return -1;
	if (parts.length > 1 && parts.slice(1).every(isMarkerDressing) && /\s[*_`~]*$/.test(parts[0]))
		return line + parts[0].replace(/[*_`~]+$/, "").length;
	return stem.includes("`") ? -1 : line + stem.length;
}

/**
 * Whether what follows a marker is only leftovers: blanks, punctuation and one stray letter. The letter stands alone on
 * its line (`谢谢` is a word), and either on the marker's line or on several lines (`好` alone on a later line is an
 * answer). While the text is `growing`, a letter on a later line can still repeat.
 */
export function isLeftover(after: string, growing = false): boolean {
	// A delta can end inside the surrogate pair of the next stray letter.
	if (growing && /[\uD800-\uDBFF]$/.test(after)) after = after.slice(0, -1);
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
 * Whether a bot's (or a routine's) answer ends in a quiet marker. A model with a long context can go on after it
 * with a stray token (`NO_REPLY 折\n\n折\n\n折`, Antigravity,
 * #1007), so leftovers after it change nothing. Any word does. After Orca's `bot-quiet-result.ts`, re-implemented. The
 * core's `quiet_result` (`schedules/engine.rs`) is the same rule. Both check `quiet_result_cases.json` beside it.
 */
export function isQuietResult(answer: string): boolean {
	const at = answer.lastIndexOf(NO_REPLY);
	return at >= 0 && markerStartOnLine(answer, at) >= 0 && isLeftover(answer.slice(at + NO_REPLY.length));
}
