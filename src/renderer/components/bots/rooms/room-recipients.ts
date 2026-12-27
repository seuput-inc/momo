/**
 * Whom a bot's words in a room are for: other bots (headed `Ada → Rex` by `RoomTo`, folded by `RoomFold`), or the
 * owner (nobody named here, drawn whole). A post says it with the questions it asked; words still being written are read by the
 * core's rules (`rules/rooms.rs` `handoffs`), so a message stands folded from its first line and not only once posted.
 */
import type { Room, RoomMessage } from "../../../../shared/bots";
import type { roomMembers } from "../../../lib/rooms";
import { mentionsIn, spokenText } from "./room-mentions";

export type Member = ReturnType<typeof roomMembers>[number];

export interface Recipients {
	/** The everyone address, as it was written. */
	everyone?: string;
	/** `member`: absent for a bot that has left the group, which has no face to show. */
	bots: readonly { id: string; name: string; member?: Member }[];
}

const NOBODY: Recipients = { bots: [] };
const toMembers = (members: readonly Member[]) => members.map(member => ({ id: member.id, name: member.name, member }));

const calledIn = (text: string, members: readonly Member[]) =>
	mentionsIn(
		text,
		members.map(member => member.name),
	);

/** Whom a bot's post asks: each member that got a question of it, under the everyone address if it wrote that. */
export function askedBy(message: RoomMessage, members: readonly Member[]): Recipients {
	if (message.author === "owner" || message.turns.length === 0) return NOBODY;
	const everyone = message.text.includes("@")
		? calledIn(spokenText(message.text), members).find(mention => mention.everyone)
		: undefined;
	const bots = message.turns.map(turn => {
		const member = members.find(known => known.id === turn.bot);
		return { id: turn.bot, name: member?.name ?? turn.name, member };
	});
	return { everyone: everyone?.name, bots };
}

/** Whether a post is work among bots. A member's answer to the owner that calls nobody is not, though its leader gets it. */
export function amongBots(message: RoomMessage, members: readonly Member[]): boolean {
	if (message.author === "owner" || message.turns.length === 0) return false;
	return message.hops !== 1 || (message.text.includes("@") && calledIn(spokenText(message.text), members).length > 0);
}

/**
 * Resolve the chain once for the question, then only read the words as they arrive.
 * Whom the words `bot` is writing in answer to `ask` are for: the members it called so far that it can still
 * ask (one bot asks another once in a chain). Before it called any, a member only a bot asked answers the group's leader
 * `lead`, or that bot in a group without one; the leader, and one the owner's own post asked, answer the owner. The chain's bound by the group's size is the core's alone: a call past it
 * is drawn as one until the post is there.
 */
export function writingTo(
	bot: string,
	ask: RoomMessage,
	messages: Room["messages"],
	members: readonly Member[],
	lead?: string,
): (text: string) => Recipients {
	const chain = messages.filter(message => ask.root !== undefined && message.root === ask.root);
	const called = new Set(
		chain.filter(message => message.author === bot).flatMap(message => message.turns.map(turn => turn.bot)),
	);
	const open = members.filter(member => member.id !== bot && !called.has(member.id));
	const began = chain.find(message => message.seq === ask.root);
	const fallback =
		!began || lead === bot || (began.author === "owner" && began.turns.some(turn => turn.bot === bot))
			? NOBODY
			: { bots: toMembers((lead ? members : open).filter(member => member.id === (lead ?? ask.author))) };
	const resolve = (text: string) => {
		const calls = calledIn(spokenText(text, true), members);
		const everyone = calls.find(mention => mention.everyone);
		if (everyone && open.length > 0) return { everyone: everyone.name, bots: toMembers(open) };
		const named = open.filter(member => calls.some(mention => mention.name === member.name.trim()));
		return named.length > 0 ? { bots: toMembers(named) } : fallback;
	};

	// A later backtick may close inline code across lines. Only reuse a
	// completed address line with no such opener, and check for replacements.
	let prefix = "";
	let held = fallback;
	return text => {
		const last = text.lastIndexOf("@");
		if (last < 0) return fallback;
		if (last < prefix.length && text.startsWith(prefix)) return held;
		const end = text.indexOf("\n", last);
		prefix = end >= 0 && !text.slice(0, end).includes("`") ? text.slice(0, end + 1) : "";
		held = resolve(text);
		return held;
	};
}
