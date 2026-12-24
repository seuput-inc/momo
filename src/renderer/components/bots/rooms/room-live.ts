/**
 * What the shown room's members do right now (`bots:roomLive`, core `routines/room_feeds.rs`): the first push of a
 * watched room is every working member whole (`reset`), each later one adds from `at`. A text shorter than `at` missed a
 * push, so the room is watched again. One room at a time, held only while its view is mounted.
 */
import { useEffect } from "react";
import { create } from "zustand";
import type { RoomLive, RoomLiveMember } from "../../../../shared/bots";
import { webRuntime } from "../../../web/runtime";

export type LiveMember = Omit<RoomLiveMember, "at" | "bot">;
type Live = Readonly<Record<string, LiveMember>>;

export const useRoomLive = create<{ room: string | null; live: Live }>()(() => ({ room: null, live: {} }));

const NOBODY: Live = {};

/** The live members of the room `id`: none while the feed still holds another room's (one shown a moment before). */
export function useLiveRoom(id: string): Live {
	return useRoomLive(s => (s.room === id ? s.live : NOBODY));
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

/** Hears the room `id` while the caller is mounted. */
export function useWatchedRoom(id: string): void {
	useEffect(() => {
		const api = window.omp.bots;
		useRoomLive.setState({ room: id, live: {} });
		const watch = () => void api.watchRoom(id).catch(() => {});
		const off = api.onRoomLive(change => {
			if (change.room !== id || useRoomLive.getState().room !== id) return;
			const live = applyRoomLive(useRoomLive.getState().live, change);
			if (live) useRoomLive.setState({ live });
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
			if (useRoomLive.getState().room === id) useRoomLive.setState({ room: null, live: {} });
			void api.watchRoom(null).catch(() => {});
		};
	}, [id]);
}
