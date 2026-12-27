/**
 * The `@` names of a room: which one the caret is writing in its box, the members (and everyone) it could be, the text
 * with the picked one in it, and the names a post's words hold (`mentionsIn`). Who a post really asks is the core's to
 * say (`rules/rooms.rs`).
 */
import { WORD_CHAR } from "../../../../../resources/gui-bridge/word-char";
import { type Bot, ROOM_EVERYONE } from "../../../../shared/bots";
import { openFenceStart } from "../../../lib/streaming-markdown";

export interface MentionQuery {
	/** Where its `@` stands. */
	start: number;
	query: string;
}

/** The mention the caret stands in: an `@` that starts a word, up to the caret, on one line. */
export function mentionAt(text: string, caret: number): MentionQuery | null {
	const start = text.lastIndexOf("@", caret - 1);
	if (start < 0 || caret <= start) return null;
	const before = text[start - 1];
	if (before !== undefined && WORD_CHAR.test(before)) return null;
	const query = text.slice(start + 1, caret);
	return /[\n@]/.test(query) ? null : { start, query };
}

export type MentionOption = { kind: "bot"; bot: Mentioned; name: string } | { kind: "everyone"; name: string };

/** A member as the list shows it: its name alone when this window lists no such bot. */
type Mentioned = Pick<Bot, "id" | "name"> & Partial<Pick<Bot, "avatarColor" | "avatarShape" | "specialty">>;

/** The options `query` fits: names that start with it first, then those with a word that does. */
export function mentionOptions(query: string, members: readonly Mentioned[], korean: boolean): MentionOption[] {
	const wanted = query.toLowerCase();
	const everyone = ROOM_EVERYONE[korean ? 1 : 0];
	const starts = (name: string) => name.toLowerCase().startsWith(wanted);
	const inside = (name: string) => name.toLowerCase().includes(` ${wanted}`);
	const bots = [
		...members.filter(bot => starts(bot.name)),
		...members.filter(bot => !starts(bot.name) && inside(bot.name)),
	];
	const options: MentionOption[] = bots.map(bot => ({ kind: "bot", bot, name: bot.name }));
	if (members.length > 1 && ROOM_EVERYONE.some(starts)) options.push({ kind: "everyone", name: everyone });
	return options;
}

/** `text` with `name` in the place of the mention, a space after it, and where the caret goes. */
export function withMention(text: string, { start, query }: MentionQuery, name: string) {
	const rest = text.slice(start + 1 + query.length);
	const inserted = `${text.slice(0, start)}@${name} `;
	return { text: inserted + rest.replace(/^ /, ""), caret: inserted.length };
}

/** `text` with `@name` put in at `caret`, apart from the words around it, and where the caret goes. */
export function putMention(text: string, caret: number, name: string) {
	const head = text.slice(0, caret);
	const inserted = `${head}${head && !/\s$/.test(head) ? " " : ""}@${name} `;
	return { text: inserted + text.slice(caret).replace(/^ /, ""), caret: inserted.length };
}

/**
 * Particles a Korean writer puts right after a name. The core's own list (`PARTICLES` of `agentctl/rules/rooms.rs`),
 * copied: a page draws the names of a post without asking it.
 */
const PARTICLES =
	"에게서 한테서 이랑은 에게는 한테는 으로 에게 한테 이랑 까지 부터 처럼 보다 이나 께서 이야 님이 님은 님께 님 씨 은 는 이 가 을 를 과 와 도 만 의 랑 야 아 께 로".split(
		" ",
	);

/** Whether the name before `rest` ends there (the core's `ends_name`). */
function endsName(rest: string): boolean {
	const wordEnds = (after: string) => {
		const next = after.replace(/^_+/, "").replace(/^-/, "");
		return next === "" || !WORD_CHAR.test(String.fromCodePoint(next.codePointAt(0) ?? 0));
	};
	return (
		wordEnds(rest) || PARTICLES.some(particle => rest.startsWith(particle) && wordEnds(rest.slice(particle.length)))
	);
}

/** Inline code cannot reach across a fenced block (the core's `inline_prose`). */
function inlineProse(text: string, streaming = false): string {
	const runs = [...text.matchAll(/`+/g)];
	let spoken = "";
	for (let at = 0; at < runs.length; at++) {
		const open = runs[at];
		spoken += text.slice(spoken.length, open.index);
		// Only a run of the same length closes it. The last run on a growing line can still find its match.
		let close = at + 1;
		while (close < runs.length && runs[close][0].length !== open[0].length) close++;
		if (close < runs.length) at = close;
		else if (streaming && at === runs.length - 1 && !text.includes("\n", open.index))
			return spoken.padEnd(text.length);
		spoken = spoken.padEnd(runs[at].index + runs[at][0].length);
	}
	return spoken + text.slice(spoken.length);
}

/**
 * Blank closed and unfinished fences before matching inline code, as in `agentctl/rules/rooms.rs`'s `spoken`.
 * Keep the original offsets so code cannot turn two separate words into one member's name.
 */
export function spokenText(text: string, streaming = false): string {
	let spoken = "";
	const open = openFenceStart(text, (start, end) => {
		spoken += inlineProse(text.slice(spoken.length, start));
		spoken = spoken.padEnd(end);
	});
	spoken += inlineProse(text.slice(spoken.length, open ?? text.length), streaming);
	return spoken.padEnd(text.length);
}

export interface Mention {
	start: number;
	end: number;
	/** The member's own name, or the everyone address as it was written. */
	name: string;
	everyone: boolean;
}

/**
 * The members of `names` and the everyone address that the plain words `text` call, in order, by the core's rules
 * (`mentions` of `agentctl/rules/rooms.rs`): the longest name wins, a member named like the everyone address is that
 * member, and an `@` inside a word (an e-mail address) calls nobody. Code is the caller's to leave out
 * (`spokenText`).
 */
export function mentionsIn(text: string, names: readonly string[]): Mention[] {
	if (!text.includes("@")) return [];
	const found: Mention[] = [];
	const byLength = names.map(name => name.trim()).sort((a, b) => b.length - a.length);
	for (let at = text.indexOf("@"); at >= 0; at = text.indexOf("@", at + 1)) {
		const before = [...text.slice(Math.max(0, at - 2), at)].at(-1);
		if (before !== undefined && WORD_CHAR.test(before)) continue;
		const fits = (name: string) =>
			name !== "" &&
			text.slice(at + 1, at + 1 + name.length).toLowerCase() === name.toLowerCase() &&
			endsName(text.slice(at + 1 + name.length));
		const member = byLength.find(fits);
		const address = member ?? ROOM_EVERYONE.find(fits);
		if (address === undefined) continue;
		const end = at + 1 + address.length;
		found.push({ start: at, end, name: member ?? text.slice(at + 1, end), everyone: member === undefined });
	}
	return found;
}
