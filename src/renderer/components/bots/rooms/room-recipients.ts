/**
 * Whom a bot's words in a room are for: other bots (headed `Ada → Rex` by `RoomTo`, folded by `RoomFold`), or the
 * owner (nobody named here, drawn whole). A direct address can outlive the chain's allowance for new questions.
 */
import type { Room, RoomMessage } from "../../../../shared/bots";
import type { roomMembers } from "../../../lib/rooms";
import { type Mention, mentionsIn, spokenText } from "./room-mentions";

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

/**
 * A repeated call opens no new turn (rules/rooms.rs handoffs). For display only, keep the address at the
 * start of a task. Stop before the body so thanking or referring to someone there never adds a recipient.
 */
function addressedTo(
	text: string,
	calls: readonly Mention[],
	members: readonly Member[],
	author: string,
	streaming = false,
): Recipients | undefined {
	if (!calls.length) return;
	const names = new Set<string>();
	let end = 0;
	let everyone: string | undefined;
	for (const call of calls) {
		if (text.slice(end, call.start).trim()) break;
		const separator = /^(?:님)?[,:]?\s+/.exec(text.slice(call.end));
		if (!separator) break;
		end = call.end + separator[0].length;
		if (call.everyone) everyone = call.name;
		else names.add(call.name);
	}
	// A stream can pause after the address line, before the first word of the task.
	if (!end || (!streaming && end === text.length)) return;
	const bots = toMembers(
		members.filter(member => member.id !== author && (everyone || names.has(member.name.trim()))),
	);
	if (bots.length) return { everyone, bots };
}

/** A recorded question takes precedence over the words of a post. */
export function askedBy(message: RoomMessage, members: readonly Member[]): Recipients {
	if (message.author === "owner") return NOBODY;
	const calls = message.text.includes("@") ? calledIn(spokenText(message.text), members) : [];
	if (!message.turns.length) return addressedTo(message.text, calls, members, message.author) ?? NOBODY;
	const everyone = calls.find(mention => mention.everyone);
	const bots = message.turns.map(turn => {
		const member = members.find(known => known.id === turn.bot);
		return { id: turn.bot, name: member?.name ?? turn.name, member };
	});
	return { everyone: everyone?.name, bots };
}

/** Whether a post is work among bots. A member's answer to the owner that calls nobody is not, though its leader gets it. */
export function amongBots(message: RoomMessage, members: readonly Member[], to = askedBy(message, members)): boolean {
	if (!to.bots.length) return false;
	if (!message.turns.length) return true;
	return message.hops !== 1 || (message.text.includes("@") && calledIn(spokenText(message.text), members).length > 0);
}

/**
 * Resolve the chain once for the question, then only read the words as they arrive.
 * Whom the words `bot` is writing in answer to `ask` are for: the members it called so far that it can still
 * ask (one bot asks another once in a chain), then any direct address. Otherwise a member only a bot asked answers
 * the group's leader `lead`, or that bot in a group without one. The leader and those the owner asked answer the owner.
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
		if (named.length) return { bots: toMembers(named) };
		return addressedTo(text, calls, members, bot, true) ?? fallback;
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
