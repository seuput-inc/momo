/** A bot answer ending in this line (any Markdown around it) is a quiet result: nothing is posted. */
export const NO_REPLY = "NO_REPLY";

/**
 * Whether a bot's (or a routine's) answer is a quiet result: its last non-empty line, Markdown dressing aside
 * (`**`, `_`, backticks, a heading's or a list's mark, a trailing period), is `NO_REPLY`. After Orca's
 * `bot-quiet-result.ts`, re-implemented.
 */
export function isQuietResult(answer: string): boolean {
	const last = answer
		.trim()
		.split("\n")
		.map(line => line.trim())
		.filter(Boolean)
		.at(-1);
	if (!last) return false;
	return last.replace(/^(?:#+\s*|[-*>]\s+)/, "").replace(/^[*_`~\s]+|[*_`~.\s]+$/g, "") === NO_REPLY;
}
