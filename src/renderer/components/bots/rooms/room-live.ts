/**
 * What the shown room's members do right now (`bots:roomLive`, core `routines/room_feeds.rs`): the first push of a
 * watched room is every working member whole (`reset`), each later one adds from `at`. A text shorter than `at` missed a
 * push, so the room is watched again. One room at a time, held only while its view is mounted.
 */
import { useEffect } from "react";
import { create } from "zustand";
import type { RoomLive, RoomLiveMember } from "../../../../shared/bots";
import { type RoomRef, roomKey } from "../../../lib/rooms";
import { webRuntime } from "../../../web/runtime";

export type LiveMember = Omit<RoomLiveMember, "at" | "bot">;
type Live = Readonly<Record<string, LiveMember>>;

/** `room`: the watched room's `roomKey`. */
export const useRoomLive = create<{ room: string | null; live: Live; suggestion?: RoomLive["suggestion"] }>()(() => ({
	room: null,
	live: {},
}));

const NOBODY: Live = {};

/** Select only what this row shows. A feed still holding the previous room's answers has nobody here. */
export function useLiveRoom<T>(room: RoomRef, select: (live: Live) => T): T {
	const key = roomKey(room);
	return useRoomLive(s => select(s.room === key ? s.live : NOBODY));
}

/** The members after `change`; null when a push was missed. */
export function applyRoomLive(live: Live, change: RoomLive): Live | null {
	const next: Record<string, LiveMember> = change.reset ? {} : { ...live };
	for (const { bot, at, text, ...row } of change.live ?? []) {
		const held = next[bot]?.text ?? "";
		if (at > held.length) return null;
		next[bot] = { ...row, text: held.slice(0, at) + text };
	}
	for (const bot of change.ended ?? []) delete next[bot];
	return next;
}

/** Hears `room` while the caller is mounted; a paired computer's is heard through this one. */
export function useWatchedRoom({ id, device }: RoomRef): void {
	useEffect(() => {
		const api = window.omp.bots;
		const key = roomKey({ id, device });
		useRoomLive.setState({ room: key, live: {}, suggestion: undefined });
		const watch = () => void api.watchRoom(id, device).catch(() => {});
		const off = api.onRoomLive(change => {
			if (change.room !== id || change.device !== device || useRoomLive.getState().room !== key) return;
			const live = applyRoomLive(useRoomLive.getState().live, change);
			if (live)
				useRoomLive.setState({
					live,
					...(change.reset || change.suggestion !== undefined ? { suggestion: change.suggestion } : {}),
				});
			else watch();
		});
		// A page whose link came back is a new viewer to the host.
		const offLink = webRuntime()?.onConnectionState(state => {
			if (state === "open") watch();
		});
		watch();
		return () => {
			off();
			offLink?.();
			if (useRoomLive.getState().room === key) useRoomLive.setState({ room: null, live: {}, suggestion: undefined });
			void api.watchRoom(null).catch(() => {});
		};
	}, [id, device]);
}
