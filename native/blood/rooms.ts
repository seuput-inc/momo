import { roomByKey, roomKey, toRoom } from "../../src/renderer/lib/rooms";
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
}
