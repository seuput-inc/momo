import { useEffect } from "react";
import { create } from "zustand";
import { useShallow } from "zustand/react/shallow";
import type { Bot, Room } from "../../shared/bots";
import { pageKey } from "../lib/page-tab-memory";
import { holdsBot } from "../lib/rooms";
import { useBotsStore } from "./bots";

/** The open group's Items owns its Home reads. Other surfaces only need the count. */
const useListed = create<ReadonlyMap<string, number>>(() => new Map());
const useRunning = create<ReadonlyMap<string, number>>(() => new Map());

function publish(store: typeof useListed, key: string, count?: number) {
	store.setState(known => {
		if (known.get(key) === count) return known;
		const next = new Map(known);
		if (count === undefined) next.delete(key);
		else next.set(key, count);
		return next;
	}, true);
}

export function useListedBackground(key: string, count: number | undefined) {
	useEffect(() => {
		if (count === undefined) return;
		publish(useListed, key, count);
		return () => publish(useListed, key);
	}, [key, count]);
}

/** One read per host and bot even in multiple groups. A quiet Home needs no follow-up until shown again. */
interface Reader {
	users: number;
	stop?: () => void;
}
const readers = new Map<string, Reader>();
function retain(bot: Bot) {
	const key = pageKey(bot.id, bot.device);
	let reader = readers.get(key);
	if (!reader) {
		const current: Reader = { users: 0 };
		reader = current;
		readers.set(key, current);
		void import("../hooks/use-bot-home")
			.then(({ watchBotBackground }) => {
				if (readers.get(key) === current)
					current.stop = watchBotBackground(bot, count => publish(useRunning, key, count || undefined));
			})
			.catch(() => {
				/* A late chunk can fail while the page is going away. */
			});
	}
	reader.users++;
	return () => {
		if (--reader.users) return;
		// Membership can change without dropping every other member's subscription.
		queueMicrotask(() => {
			if (reader.users || readers.get(key) !== reader) return;
			reader.stop?.();
			readers.delete(key);
			publish(useRunning, key);
		});
	};
}

export function useGroupBackground(members: readonly Bot[], rooms: readonly Pick<Room, "members" | "roster">[]) {
	const listed = useListed(useShallow(s => members.map(bot => s.get(pageKey(bot.id, bot.device)))));
	const read = useBotsStore(
		useShallow(s =>
			members.filter(
				(bot, i) =>
					listed[i] === undefined &&
					rooms.some(room => holdsBot(room, bot)) &&
					(bot.home || bot.sessions?.length) &&
					s.hostLive(bot.device),
			),
		),
	);
	useEffect(() => {
		const releases = read.map(retain);
		return () => {
			for (const release of releases) release();
		};
	}, [read]);
	return useRunning(useShallow(s => members.map((bot, i) => listed[i] ?? s.get(pageKey(bot.id, bot.device)) ?? 0)));
}
