/**
 * Which group is which and who is in it, on every surface. A paired computer's group (`Room.device`) can have the id
 * and the name of one here, and a member's bot can be on any computer, also one this window lists no bots of.
 */
import type { Bot, Room, RoomMember } from "../../shared/bots";
import { pageKey } from "./page-tab-memory";

export type RoomRef = Pick<Room, "id" | "device">;

/** What a group's tab, draft, folds and dialog go by: its id, with the paired computer that keeps it. */
export const roomKey = (room: RoomRef): string => pageKey(room.id, room.device);

export const roomByKey = (rooms: readonly Room[] | undefined, key: string | undefined): Room | undefined =>
	rooms?.find(room => roomKey(room) === key);

/** The fields that send a change to the computer that keeps the group. */
export const toRoom = (room: RoomRef): RoomRef => ({ id: room.id, ...(room.device && { device: room.device }) });

/** Posts the owner has not read; none in a group of an older Momo, which does not say. */
export const roomUnread = ({ lastSeq, ownerSeen = lastSeq }: Pick<Room, "lastSeq" | "ownerSeen">): number =>
	Math.max(0, lastSeq - ownerSeen);

type Members = Pick<Room, "members" | "roster">;

/** Whether `bot` is in the group: the same id on another computer is another bot, where the group says which. */
export function holdsBot(room: Members, bot: Pick<Bot, "id" | "device">): boolean {
	if (!room.members.includes(bot.id)) return false;
	const listed = room.roster?.find(member => member.id === bot.id);
	return !listed || listed.device === bot.device;
}

/** A group's members as bots, in member order: those this window lists. */
export function roomBots(room: Members, bots: readonly Bot[]): Bot[] {
	return room.members.flatMap(id => bots.find(bot => bot.id === id && holdsBot(room, bot)) ?? []);
}

/** Every member in order, with its bot when this window lists it. One no computer lists any more is left out. */
export function roomMembers(room: Members, bots: readonly Bot[]): (RoomMember & { bot?: Bot })[] {
	return room.members.flatMap(id => {
		const bot = bots.find(known => known.id === id && holdsBot(room, known));
		if (bot) return { id, name: bot.name, device: bot.device, bot };
		return room.roster?.find(member => member.id === id) ?? [];
	});
}

/**
 * The computer the bot `id` that wrote in the group is on (none: this one): a member's as `members` (`roomMembers`)
 * say, that of one which left as this window lists it, else the group's own.
 */
export function authorDevice(
	room: RoomRef,
	members: readonly RoomMember[],
	bots: readonly Bot[],
	id: string,
): string | undefined {
	const author = members.find(member => member.id === id) ?? bots.find(bot => bot.id === id);
	return author ? author.device : room.device;
}
