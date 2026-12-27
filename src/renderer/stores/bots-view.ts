/** Per-device sidebar preferences. Only groups can expand to show their members. */
import { create } from "zustand";
import { BOT_SORTS, type BotSort } from "../components/bots/bot-view";

const STORAGE_KEY = "omp.botsView";
/** Entries each list keeps (groups unfolded, the order). */
const LIST_LIMIT = 100;

interface BotsView {
	sort: BotSort;
	hidePaused: boolean;
	folded: boolean;
	/** The Bot groups section above it, folded. */
	groupsFolded: boolean;
	/** Groups (room keys) unfolded to their members. */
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
		setOrder: ids => edit({ order: ids.slice(0, LIST_LIMIT) }),
		setGroupOrder: keys => edit({ groupOrder: keys.slice(0, LIST_LIMIT) }),
		reset: () => set(DEFAULTS),
	};
});
