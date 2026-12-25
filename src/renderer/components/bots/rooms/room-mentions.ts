/**
 * The `@` list of a room's box: which name the caret is writing, the members (and everyone) it could be, and the text
 * with the picked one in it. Who a post really asks is the core's to say (`rules/rooms.rs`).
 */
import { WORD_CHAR } from "../../../../../resources/gui-bridge/word-char";
import { type Bot, ROOM_EVERYONE } from "../../../../shared/bots";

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
