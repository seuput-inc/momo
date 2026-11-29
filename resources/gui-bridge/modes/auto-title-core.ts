/**
 * Rules of the automatic session titles (modes/auto-title.ts runs them on the live session). No omp
 * imports: the GUI's vitest exercises them directly (src/main/bridge-auto-title-core.test.ts).
 *
 * Who owns a title (the origin) is stock's own record: `SessionManager.titleSource` ("auto" for a
 * generated title, "user" for one the person set, which is also what stock's RPC `set_session_name`
 * writes) and the journal's `title_change` entries. The one thing stock cannot say is "the person
 * asked for a fresh automatic title": stock refuses an "auto" write over a "user" title. Such a title
 * is written as source "user" with {@link TITLE_TRIGGER} on its `title_change` entry, and
 * {@link titleIsAuto} reads that stamp back, so no state lives outside the session file.
 */
import { explicitTitle, unwrapPrompt } from "../memory-prompt";
import { WORD_CHAR } from "../word-char";
import { TITLE_TRIGGER } from "./auto-title-contracts";

/**
 * What the title model names a session from, given the operator's first message. A brief another session's agent
 * sent (`<momo-agent-message>`, `momo_session_open`) is its `Title:` line, else its body: stock's
 * `isLowSignalTitleInput` strips the whole tag block and declines it, so the wrapped text would never be named. The
 * line goes to the title model rather than straight to the name, since a brief's sentence is past the title limits.
 * Anything else is the message as it is. Undefined for a brief with nothing in it.
 */
export function titleInput(message: string): string | undefined {
	const { body, agentMessage } = unwrapPrompt(message);
	if (!agentMessage) return message;
	return explicitTitle(message) ?? (body || undefined);
}

/** The slice of a journal entry the origin check reads. */
export interface TitleChangeLike {
	type: string;
	title?: string;
	source?: string;
	trigger?: string;
}

/**
 * Whether the session's current name is automatic (the bridge may replace it as the work moves on).
 * The last `title_change` entry that wrote the current name decides: source "auto", or the bridge's
 * stamp. A name no entry wrote (a session from before the journal, a header title) follows stock's
 * `titleSource`. A name the person typed, in the GUI or with stock's `/rename`, is never automatic.
 */
export function titleIsAuto(
	name: string | undefined,
	titleSource: string | undefined,
	entries: readonly TitleChangeLike[],
): boolean {
	if (!name) return false;
	for (let i = entries.length - 1; i >= 0; i--) {
		const entry = entries[i];
		if (entry?.type !== "title_change") continue;
		if (entry.title === name) return entry.source === "auto" || entry.trigger === TITLE_TRIGGER;
		break;
	}
	return titleSource === "auto";
}

/** Lowercase letters and digits only (any script), words separated by one space. */
function normalizeTitle(title: string): string {
	return title
		.normalize("NFKC")
		.toLowerCase()
		.replace(/[^\p{L}\p{N}]+/gu, " ")
		.trim();
}

function jaccard<T>(a: ReadonlySet<T>, b: ReadonlySet<T>): number {
	if (a.size === 0 && b.size === 0) return 1;
	let shared = 0;
	for (const item of a) if (b.has(item)) shared++;
	return shared / (a.size + b.size - shared);
}

function trigrams(text: string): Set<string> {
	const squeezed = text.replace(/ /g, "");
	const grams = new Set<string>();
	for (let i = 0; i + 3 <= squeezed.length; i++) grams.add(squeezed.slice(i, i + 3));
	if (grams.size === 0 && squeezed) grams.add(squeezed);
	return grams;
}

/** Word overlap above which two titles name the same thing; the same bar for character trigrams. */
const SAME_WORDS = 0.6;
const SAME_TRIGRAMS = 0.55;

/**
 * Whether `next` only rewords `current`: the same normalized text, or enough shared words or character
 * trigrams (the trigrams cover Korean and other scripts that do not split on spaces). A title that
 * only rewords is not applied, so the heading stays put until the topic really changed.
 */
export function isRewordedTitle(current: string, next: string): boolean {
	const a = normalizeTitle(current);
	const b = normalizeTitle(next);
	if (a === b) return true;
	if (jaccard(new Set(a.split(" ")), new Set(b.split(" "))) >= SAME_WORDS) return true;
	return jaccard(trigrams(a), trigrams(b)) >= SAME_TRIGRAMS;
}

/** Tools whose successful run changes a file. */
const FILE_TOOLS: Readonly<Record<string, true>> = { edit: true, write: true, ast_edit: true };

/** What a session event adds to the evolve gate: a file changed 1, the todo plan changed 2, the goal changed 3. */
export const WEIGHT = { file: 1, plan: 2, goal: 3 } as const;

export interface GateRules {
	/** Weight the work must have moved by (or {@link GateRules.forceTurns} turns must pass). */
	threshold: number;
	/** Turns after which a quiet session is considered anyway (a long conversation that changed course in words). */
	forceTurns: number;
	/** Shortest time between two considerations at a turn's end. */
	minIntervalMs: number;
	/** Shortest time between two considerations inside a turn (the work moved by {@link GateRules.threshold}). */
	workIntervalMs: number;
}

/**
 * Every finished turn whose work moved, every third quiet turn, and inside a long turn every five minutes of
 * work. Measured on one of the owner's sessions on 3 Nov 2026 (three unrelated tasks over six hours, four turns, two
 * of them an hour long, one omp restart between): the earlier rules (two turns since the last look, six quiet
 * ones) asked once and the title named the first task to the end.
 */
export const DEFAULT_GATE_RULES: GateRules = {
	threshold: 3,
	forceTurns: 3,
	minIntervalMs: 60_000,
	workIntervalMs: 5 * 60_000,
};

export interface GateEvent {
	type: string;
	toolName?: string;
	isError?: boolean;
}

/**
 * Decides cheaply, with no model call, when a re-title is worth asking the title model for: after a
 * terminal `agent_end` once the work has moved (files edited, todo plan or goal changed), or after a
 * few turns regardless; and inside a long turn once the work moved and enough time passed. One
 * consideration per window: it resets the counters whether or not the title then changes, which is
 * also the debounce.
 */
export class EvolveGate {
	#turns = 0;
	#weight = 0;
	#since: number;
	readonly #rules: GateRules;

	constructor(now: number, rules: GateRules = DEFAULT_GATE_RULES) {
		this.#since = now;
		this.#rules = rules;
	}

	/** The title was set (by anyone): start a new window. */
	reset(now: number): void {
		this.#turns = 0;
		this.#weight = 0;
		this.#since = now;
	}

	/** Feed every session event; only tool results and goal updates count. */
	note(event: GateEvent): void {
		if (event.type === "goal_updated") this.#weight += WEIGHT.goal;
		else if (event.type === "tool_execution_end" && event.isError !== true) {
			if (event.toolName === "todo") this.#weight += WEIGHT.plan;
			else if (event.toolName !== undefined && FILE_TOOLS[event.toolName] === true) this.#weight += WEIGHT.file;
		}
	}

	/** A terminal turn ended: true when the title model should be asked now (the window then restarts). */
	turnEnded(now: number): boolean {
		this.#turns++;
		const { threshold, forceTurns, minIntervalMs } = this.#rules;
		if (now - this.#since < minIntervalMs) return false;
		if (this.#weight < threshold && this.#turns < forceTurns) return false;
		this.reset(now);
		return true;
	}

	/** Work happened inside a turn: true when it moved enough and the work interval passed (the window then restarts). */
	workMoved(now: number): boolean {
		const { threshold, workIntervalMs } = this.#rules;
		if (this.#weight < threshold || now - this.#since < workIntervalMs) return false;
		this.reset(now);
		return true;
	}
}

/** The most words a title should have ({@link titleLanguageLine} asks for 2-4). */
export const TITLE_MAX_WORDS = 4;
/** The most characters a title in Korean, Chinese or Japanese should have, where word counts say little. */
export const TITLE_MAX_CJK_CHARS = 12;
/** The most characters a title in any other script should have. */
export const TITLE_MAX_CHARS = 30;
/** Past the limits above even after the retry, a title is kept whole up to these; only longer ones are cut. */
export const TITLE_HARD_CJK_CHARS = 14;
export const TITLE_HARD_CHARS = 32;

/** Long answers and the short titles they compress to, shown to the title model (the first two on the first pass). */
const COMPRESSIONS = [
	'"로그인 비밀번호 에러 메시지 버그 수정" → "로그인 오류 수정"',
	'"CSV export empty with filters" → "Empty CSV export"',
	'"작업 현황판 화면 디자인 개선" → "현황판 디자인"',
	'"결제 API 재시도 로직" → "결제 재시도"',
] as const;

/** Generic Korean words a title over the hard cap loses before any other word. */
const CJK_FILLER: Readonly<Record<string, true>> = {
	화면: true,
	메시지: true,
	로직: true,
	기능: true,
	관련: true,
	부분: true,
};

/**
 * The line that puts a title in the person's language and keeps it short and plain, appended to stock's own
 * `title-system.md` (whose rules and examples are English only, so a cheap title model answers in English, and
 * whose 3-6 word imperative phrases read long). The language the person writes in comes first, so a Korean request
 * gets a Korean title whatever the reply language is; `language` (the reply language, undefined when off, unset or
 * English) decides only when the request shows none (code, names, a mix). Without it the line sets only the length
 * and form, and the title stays in the person's language. A title past the limits is asked for once more
 * ({@link titleFits}, {@link TITLE_SHORTER_LINE}) and then fitted ({@link conciseTitle}).
 */
export function titleLanguageLine(language: string | undefined): string {
	const fallback = language ? `; when that is unclear (only code, names or a mix), write it in ${language}` : "";
	return `Language, length and form (this overrides the 3-6 words and the imperative phrase above): write the title in the language the user writes in, even though the examples above are in English${fallback}. Make it a plain noun phrase that summarizes the task: 2-${TITLE_MAX_WORDS} words, never more, and at most ${TITLE_MAX_CJK_CHARS} characters in Korean, Chinese or Japanese or ${TITLE_MAX_CHARS} characters otherwise, spaces included. Keep the subject and the head noun; drop modifiers and generic words (화면, 메시지, 로직, 기능, "with …"), for example ${COMPRESSIONS.slice(0, 2).join(", ")}. The title is plain text: no punctuation, quotes or emoji, no filler words. Keep code identifiers, file names and proper nouns as the user wrote them.`;
}

/** Appended to the first-pass rules: only the retry's extra guidance and examples. */
export const TITLE_SHORTER_LINE = `Shorten the overlong title for the same task. The Korean head noun is usually the last word; 관련 is another generic tail to drop. More examples: ${COMPRESSIONS.slice(2).join(", ")}.`;

const CJK = /[\p{Script=Hangul}\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/u;
/** English words a cut title must not end on (`CSV export empty with` → `CSV export empty`). */
const DANGLING = /^(?:a|an|the|and|or|but|of|for|with|without|to|in|on|at|by|from|into|via|vs)$/i;

/** Whether `title` (without its card) is within the words and characters {@link titleLanguageLine} asks for. */
export function titleFits(title: string): boolean {
	const text = title.trim();
	const limit = CJK.test(text) ? TITLE_MAX_CJK_CHARS : TITLE_MAX_CHARS;
	return text.split(/\s+/).length <= TITLE_MAX_WORDS && text.length <= limit;
}

/**
 * `title` (without its card) as the session keeps it once the retry is spent: whole up to
 * {@link TITLE_HARD_CJK_CHARS} characters in Korean, Chinese or Japanese and {@link TITLE_HARD_CHARS} otherwise,
 * whatever its word count. A longer one is cut to whole words, never an ellipsis and never part of a word (one word
 * longer than the cap stays whole): in Korean, Chinese or Japanese the generic words go first (화면, 메시지, 로직,
 * 기능, 관련, 부분), then the leading words, since the head noun comes last; otherwise the trailing ones, never
 * leaving an English function word, a punctuation-only word or a separator (`,` `:` `;` `-`) at the end.
 */
export function conciseTitle(title: string): string {
	const words = title.trim().split(/\s+/);
	const cjk = CJK.test(title);
	const cap = cjk ? TITLE_HARD_CJK_CHARS : TITLE_HARD_CHARS;
	if (words.join(" ").length <= cap) return words.join(" ");
	const kept = [...words];
	if (cjk) {
		while (kept.length > 1 && kept.join(" ").length > cap) {
			const filler = kept.findIndex(word => CJK_FILLER[word] === true);
			if (filler < 0) break;
			kept.splice(filler, 1);
		}
		while (kept.length > 1 && kept.join(" ").length > cap) kept.shift();
		while (kept.length > 1 && !WORD_CHAR.test(kept[0] ?? "")) kept.shift();
		return kept.join(" ").replace(/^[\s,:;\-–—/&]+/u, "") || kept.join(" ");
	}
	while (kept.length > 1 && kept.join(" ").length > cap) kept.pop();
	while (kept.length > 1 && (!WORD_CHAR.test(kept.at(-1) ?? "") || DANGLING.test(kept.at(-1) ?? ""))) kept.pop();
	return kept.join(" ").replace(/[\s,:;\-–—/&]+$/u, "") || kept.join(" ");
}

/** What a session's title prompt override should be: `keep` leaves it as it is. */
export type TitlePromptPlan = { keep: true } | { keep: false; prompt: string };

/**
 * The title prompt override (`AgentSession.titleSystemPrompt`) a session should carry for `language` (the reply
 * language: undefined when off, unset or English). `current` is what the session holds, `own` what Momo last set
 * there. Any other value is the person's own TITLE_SYSTEM.md: stock treats it as the whole title prompt, so it is
 * kept as written. Otherwise: stock's prompt plus {@link titleLanguageLine}, with or without a language.
 */
export function planTitlePrompt(
	current: string | undefined,
	own: string | undefined,
	stockPrompt: string,
	language: string | undefined,
): TitlePromptPlan {
	if (current !== undefined && current !== own) return { keep: true };
	return { keep: false, prompt: `${stockPrompt.trimEnd()}\n\n${titleLanguageLine(language)}` };
}
