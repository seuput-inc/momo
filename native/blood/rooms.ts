import { holdsBot, roomByKey, roomKey, roomUnread, toRoom } from "../../src/renderer/lib/rooms";
import type { Room } from "../../src/shared/bots";
import type { Compare } from "./verify";

export function verifyRooms(compare: Compare) {
	const devices = [undefined, "east", "west"];
	const refs = devices.flatMap(device => ["a", "가", "🚀"].map(id => ({ id, device })));
	const lookups = [];
	for (let n = 0; n <= refs.length; n++)
		for (const target of [...refs, { id: "a", device: "" }, { id: "gone", device: undefined }])
			lookups.push({ rooms: refs.slice(0, n), target });
	compare("room_lookup", lookups, q => {
		const rooms: Room[] = q.rooms.map(ref => ({
			...ref,
			name: "",
			members: [],
			replyMode: "all",
			createdAt: "",
			messages: [],
			lastSeq: 0,
			seen: {},
			threads: {},
		}));
		const key = roomKey(q.target);
		const found = roomByKey(rooms, key);
		return { key, index: found ? rooms.indexOf(found) : null, target: toRoom(q.target) };
	});

	const seq = [0, 1, 2, 9, 10, 99, 100, 2 ** 31, 2 ** 32, Number.MAX_SAFE_INTEGER - 1, Number.MAX_SAFE_INTEGER];
	const reads = seq.flatMap(lastSeq => [undefined, ...seq].map(ownerSeen => ({ lastSeq, ownerSeen })));
	compare("room_unread", reads, roomUnread);

	const members = refs.map((r, i) => ({ ...r, name: "saved" + i }));
	const rosters = [undefined, [], ...members.map(m => [m]), members, [...members].reverse()];
	const rooms = [[], ["a"], ["가", "a"], ["a", "🚀", "a"], ["gone", "🚀", "가"]].flatMap(ids =>
		rosters.map(roster => ({ members: ids, roster })),
	);
	const checks = rooms.flatMap(room => refs.map(bot => ({ room, bot })));
	compare("room_hold", checks, q => holdsBot(q.room, q.bot));
}
