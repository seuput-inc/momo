/**
 * Whom a bot's words in a room are for: other bots (headed `Ada → Rex`, folded by `RoomFold`), or the owner (nobody
 * named here, drawn whole). A post says it with the questions it asked; words still being written are read by the
 * core's rules (`rules/rooms.rs` `handoffs`), so a message stands folded from its first line and not only once posted.
 */
import type { Room, RoomMessage } from "../../../../shared/bots";
import type { roomMembers } from "../../../lib/rooms";
import { openFenceStart } from "../../../lib/streaming-markdown";
import { mentionsIn, spokenText } from "./room-mentions";

export type Member = ReturnType<typeof roomMembers>[number];

const calledIn = (text: string, members: readonly Member[]) =>
	mentionsIn(
		text,
		members.map(member => member.name),
	);

/** Whom a bot's post asks, by name: the everyone address it wrote, else each member that got a question of it. */
export function askedBy(message: RoomMessage, members: readonly Member[]): string[] {
	if (message.author === "owner" || message.turns.length === 0) return [];
	const everyone = calledIn(spokenText(message.text), members).find(mention => mention.everyone);
	if (everyone) return [everyone.name];
	return message.turns.map(turn => members.find(member => member.id === turn.bot)?.name ?? turn.name);
}

/** The words of `text` so far without its code, also code that is not closed yet. */
function writtenWords(text: string): string {
	const prose = text.slice(0, openFenceStart(text) ?? text.length);
	// The last ticks of the line being written once more: they close a code span still open, and quote nothing otherwise.
	const ticks = /`+(?=[^`\n]*$)/.exec(prose)?.[0] ?? "";
	return spokenText(`${prose} ${ticks}`);
}

/**
 * Whom the words `bot` is writing in answer to `ask` are for, by name: the members it called so far that it can still
 * ask (one bot asks another once in a chain). Before it called any, a member only a bot asked answers that bot; one the
 * owner's own post asked answers the owner. The chain's bound by the group's size is the core's alone: a call past it
 * is drawn as one until the post is there.
 */
export function writingTo(
	text: string,
	bot: string,
	ask: RoomMessage,
	messages: Room["messages"],
	members: readonly Member[],
): string[] {
	const chain = messages.filter(message => ask.root !== undefined && message.root === ask.root);
	const called = new Set(
		chain.filter(message => message.author === bot).flatMap(message => message.turns.map(turn => turn.bot)),
	);
	const open = members.filter(member => member.id !== bot && !called.has(member.id));
	if (open.length === 0) return [];
	const calls = calledIn(writtenWords(text), members);
	const everyone = calls.find(mention => mention.everyone);
	if (everyone) return [everyone.name];
	const named = open.filter(member => calls.some(mention => mention.name === member.name.trim()));
	if (named.length > 0) return named.map(member => member.name);
	const began = chain.find(message => message.seq === ask.root);
	if (!began || (began.author === "owner" && began.turns.some(turn => turn.bot === bot))) return [];
	return open.filter(member => member.id === ask.author).map(member => member.name);
}
