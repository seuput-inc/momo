/**
 * How this device shows the sidebar's Bots section (Orca's bot sidebar view, `shared/bots/bot-sidebar-view.ts:26-30`):
 * the order (`BotSort`, manual by default), whether paused bots hide, the section folded, which bots are unfolded to
 * their chats and the person's own order of the bots and of the groups. Device-local: kept in this page's `localStorage`, as a phone's folds are
 * its own.
 */
import { useMemo } from "react";
import { create } from "zustand";
import { shallow } from "zustand/vanilla/shallow";
import type { Bot } from "../../shared/bots";
import { type BotChatsView, memberChatsKey } from "../components/bots/bot-projection";
import { BOT_SORTS, type BotSort } from "../components/bots/bot-view";
import type { RoomRef } from "../lib/rooms";
import { useBotsStore } from "./bots";

const STORAGE_KEY = "omp.botsView";
/** Entries each list keeps (bots unfolded, the order). */
const LIST_LIMIT = 100;

interface BotsView {
	sort: BotSort;
	hidePaused: boolean;
	folded: boolean;
	/** The Bot groups section above it, folded. */
	groupsFolded: boolean;
	/** Bot ids unfolded to their chats, groups (`roomKey`) unfolded to their members, and members' chats (`memberChatsKey`). */
	open: string[];
	/** Bot ids in the person's order. */
	order: string[];
	/** Groups (`roomKey`) in the person's order. */
	groupOrder: string[];
}

interface BotsViewStore extends BotsView {
	setSort: (sort: BotSort) => void;
	setHidePaused: (hide: boolean) => void;
	setFolded: (folded: boolean) => void;
	setGroupsFolded: (folded: boolean) => void;
	setOpen: (id: string, open: boolean) => void;
	/** A member's chats under `room`: unfolded there, they fold under every other group of the bot. */
	setMemberOpen: (room: RoomRef, bot: Pick<Bot, "id">, open: boolean) => void;
	/** All of `ids` unfolded, or folded. */
	setAllOpen: (ids: readonly string[], open: boolean) => void;
	setOrder: (ids: readonly string[]) => void;
	setGroupOrder: (keys: readonly string[]) => void;
	reset: () => void;
}

const DEFAULTS: BotsView = {
	sort: "manual",
	hidePaused: false,
	folded: false,
	groupsFolded: false,
	open: [],
	order: [],
	groupOrder: [],
};

const strings = (value: unknown) =>
	Array.isArray(value) ? value.filter((id): id is string => typeof id === "string").slice(0, LIST_LIMIT) : [];

function read(): BotsView {
	try {
		const raw = typeof localStorage === "undefined" ? null : localStorage.getItem(STORAGE_KEY);
		const saved = raw ? (JSON.parse(raw) as Partial<Record<keyof BotsView, unknown>>) : {};
		return {
			sort: BOT_SORTS.includes(saved.sort as BotSort) ? (saved.sort as BotSort) : DEFAULTS.sort,
			hidePaused: saved.hidePaused === true,
			folded: saved.folded === true,
			groupsFolded: saved.groupsFolded === true,
			open: strings(saved.open),
			order: strings(saved.order),
			groupOrder: strings(saved.groupOrder),
		};
	} catch {
		return DEFAULTS;
	}
}

export const useBotsView = create<BotsViewStore>()((set, get) => {
	const edit = (patch: Partial<BotsView>) => {
		set(patch);
		const { sort, hidePaused, folded, groupsFolded, open, order, groupOrder } = get();
		const view: BotsView = { sort, hidePaused, folded, groupsFolded, open, order, groupOrder };
		try {
			localStorage.setItem(STORAGE_KEY, JSON.stringify(view));
		} catch {
			// A full or refused storage keeps the view for this page only.
		}
	};
	return {
		...read(),
		setSort: sort => edit({ sort }),
		setHidePaused: hidePaused => edit({ hidePaused }),
		setFolded: folded => edit({ folded }),
		setGroupsFolded: groupsFolded => edit({ groupsFolded }),
		setOpen: (id, open) =>
			edit({ open: open ? [id, ...get().open.filter(known => known !== id)] : get().open.filter(k => k !== id) }),
		setMemberOpen: (room, bot, open) => {
			const rest = get().open.filter(key => !key.endsWith(memberChatsKey({ id: "" }, bot)));
			edit({ open: open ? [memberChatsKey(room, bot), ...rest] : rest });
		},
		setAllOpen: (ids, open) => {
			const rest = get().open.filter(key => !ids.includes(key));
			edit({ open: open ? [...ids, ...rest].slice(0, LIST_LIMIT) : rest });
		},
		setOrder: ids => edit({ order: ids.slice(0, LIST_LIMIT) }),
		setGroupOrder: keys => edit({ groupOrder: keys.slice(0, LIST_LIMIT) }),
		reset: () => set(DEFAULTS),
	};
});

// A post changes the group row, but only membership and order can move a chat between the two sections.
// Keep just those fields in the snapshot so it cannot hold on to an old room's messages.
function selectChatRooms() {
	let previous: BotChatsView["rooms"];
	return ({ state: { rooms } }: ReturnType<typeof useBotsStore.getState>) => {
		if (
			rooms?.length === previous?.length &&
			rooms?.every((room, i) => {
				const held = previous?.[i];
				return (
					held?.id === room.id &&
					held.device === room.device &&
					shallow(held.members, room.members) &&
					(held.roster === room.roster ||
						(held.roster?.length === room.roster?.length &&
							room.roster?.every((member, j) => shallow(member, held.roster?.[j]))))
				);
			})
		)
			return previous;
		previous = rooms?.map(({ id, device, members, roster }) => ({ id, device, members, roster }));
		return previous;
	};
}

/** The two sections' folds with the groups they draw, for the sidebar's projection (`sidebarBotProjection`). */
export function useBotChatsView(): BotChatsView {
	const folded = useBotsView(s => s.folded);
	const groupsFolded = useBotsView(s => s.groupsFolded);
	const open = useBotsView(s => s.open);
	const rooms = useBotsStore(useMemo(selectChatRooms, []));
	return useMemo(() => ({ folded, groupsFolded, open, rooms }), [folded, groupsFolded, open, rooms]);
}
