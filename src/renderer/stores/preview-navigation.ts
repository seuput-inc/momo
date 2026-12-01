/**
 * The Preview's home page and search engine (prefs `previewHomePage`, `previewSearch`; `shared/preview-search.ts`):
 * read once and again whenever main says one changed, so every Preview panel and Settings show the same choice.
 * A stored value is read through the shared parsers: anything else is no home page and the default engine.
 */
import { create } from "zustand";
import {
	DEFAULT_PREVIEW_SEARCH,
	PREVIEW_HOME_PREF,
	PREVIEW_SEARCH_PREF,
	type PreviewSearch,
	parsePreviewSearch,
	previewHomePage,
} from "../../shared/preview-search";
import { readPref } from "../lib/prefs-read";

interface PreviewNavigationStore {
	/** The address new tabs open; null opens the start page. */
	home: string | null;
	search: PreviewSearch;
	load: () => Promise<void>;
	reset: () => void;
}

export const usePreviewNavigationStore = create<PreviewNavigationStore>()(set => ({
	home: null,
	search: DEFAULT_PREVIEW_SEARCH,
	load: async () => {
		const [home, search] = await Promise.all([readPref(PREVIEW_HOME_PREF), readPref(PREVIEW_SEARCH_PREF)]);
		if (home.ok) set({ home: previewHomePage(home.value) });
		if (search.ok) set({ search: parsePreviewSearch(search.value) });
	},
	reset: () => {
		subscribed = false;
		set({ home: null, search: DEFAULT_PREVIEW_SEARCH });
	},
}));

let subscribed = false;

/** Load both prefs and follow main's changes; a missing bridge (tests) is skipped. */
export function ensurePreviewNavigation(): void {
	if (subscribed || typeof window === "undefined" || typeof window.omp?.prefs?.get !== "function") return;
	subscribed = true;
	void usePreviewNavigationStore.getState().load();
	window.omp.prefs.onChanged?.(event => {
		if (event.key === PREVIEW_HOME_PREF || event.key === PREVIEW_SEARCH_PREF)
			void usePreviewNavigationStore.getState().load();
	});
}
