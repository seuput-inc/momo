/**
 * Plugin UI contributions as this window knows them (`src/shared/plugin-ui.ts`): each tab's listing, read from the
 * tab's computer (`get_plugin_ui`) and read again whenever something may have changed it (a consent, a plugin turned
 * on or off, installed, upgraded or removed, the window coming back into focus); the text a plugin editor handed back
 * that is not saved yet; and the files a person opened with Momo's own viewer instead.
 *
 * Only `approved` contributions mount. When a listing no longer approves an open editor (declined, a held update, a
 * plugin turned off or removed), the file shows Momo's own viewer at once and its unsaved text stays here, offered
 * for Save or Discard (`PluginDraftNotice`), so nothing typed is lost.
 */
import { useEffect } from "react";
import { create } from "zustand";
import { FS_WRITE_MAX_BYTES } from "../../shared/ipc-types";
import {
	type PluginUiContribution,
	type PluginUiListing,
	type PluginUiRef,
	pluginEditorFor,
	pluginUiKey,
} from "../../shared/plugin-ui";
import type { TabRpc } from "../lib/tab-rpc";

/** Text a plugin editor handed back for a file, not saved yet. */
export interface PluginEditorDraft {
	text: string;
	/** The file's modification time when the editor read it: a save over a newer file is a conflict. */
	mtimeMs: number;
	/** The editor that made it, as the notice names it. */
	title: string;
}

interface TabListing {
	contributions: PluginUiContribution[];
	/** The store generation it was read at; an older one is read again. */
	generation: number;
}

interface PluginUiStore {
	listings: Record<string, TabListing>;
	/** Bumped by `refreshPluginUi`: every mounted reader reads its tab's listing again. */
	generation: number;
	drafts: Record<string, PluginEditorDraft>;
	/** Files opened with Momo's own viewer although a plugin editor is approved for them (key: path). */
	builtIn: Record<string, true>;
	setListing(tab: string, contributions: PluginUiContribution[], generation: number): void;
	setDraft(key: string, draft: PluginEditorDraft | null): void;
	setBuiltIn(path: string, builtIn: boolean): void;
	reset(): void;
}

const EMPTY: PluginUiContribution[] = [];

export const usePluginUiStore = create<PluginUiStore>(set => ({
	listings: {},
	generation: 0,
	drafts: {},
	builtIn: {},
	setListing: (tab, contributions, generation) =>
		set(state => {
			// A slower read of an older generation never replaces a newer listing.
			if ((state.listings[tab]?.generation ?? -1) > generation) return state;
			return { listings: { ...state.listings, [tab]: { contributions, generation } } };
		}),
	setDraft: (key, draft) =>
		set(state => {
			if (draft) return { drafts: { ...state.drafts, [key]: draft } };
			if (!(key in state.drafts)) return state;
			const { [key]: _gone, ...drafts } = state.drafts;
			return { drafts };
		}),
	setBuiltIn: (path, builtIn) =>
		set(state => {
			if (builtIn) return { builtIn: { ...state.builtIn, [path]: true } };
			const { [path]: _gone, ...rest } = state.builtIn;
			return { builtIn: rest };
		}),
	reset: () => set({ listings: {}, generation: 0, drafts: {}, builtIn: {} }),
}));

/** Every window reader reads its listing again (after a consent or any plugin change). */
export function refreshPluginUi(): void {
	usePluginUiStore.setState(state => ({ generation: state.generation + 1 }));
}

/** The key a draft is kept under: the tab's computer and the file. */
export function pluginDraftKey(tabId: string | undefined, path: string): string {
	return `${tabId ?? "active"}\u0000${path}`;
}

const loading = new Map<string, number>();

async function load(rpc: TabRpc, tab: string, generation: number): Promise<void> {
	if (loading.get(tab) === generation) return;
	loading.set(tab, generation);
	try {
		const res = await rpc.getPluginUi();
		const contributions =
			res.success && Array.isArray((res.data as PluginUiListing | undefined)?.contributions)
				? (res.data as PluginUiListing).contributions
				: // A tab that cannot answer (an older host, a bridge without the method) mounts nothing.
					EMPTY;
		usePluginUiStore.getState().setListing(tab, contributions, generation);
	} catch {
		usePluginUiStore.getState().setListing(tab, EMPTY, generation);
	} finally {
		if (loading.get(tab) === generation) loading.delete(tab);
	}
}

let focusWatched = false;

/** A change made elsewhere (another window, the CLI, the extension updater) is read when this window is back. */
function watchFocus(): void {
	if (focusWatched || typeof window === "undefined") return;
	focusWatched = true;
	window.addEventListener("focus", refreshPluginUi);
}

/** The tab's contributions, read on first use and again after every `refreshPluginUi`; `enabled` false reads nothing. */
export function usePluginUi(rpc: TabRpc, tab: string, enabled = true): PluginUiContribution[] {
	const listing = usePluginUiStore(state => state.listings[tab]);
	const generation = usePluginUiStore(state => state.generation);
	useEffect(() => {
		if (!enabled) return;
		watchFocus();
		if (listing?.generation === generation) return;
		void load(rpc, tab, generation);
	}, [rpc, tab, generation, listing?.generation, enabled]);
	return listing?.contributions ?? EMPTY;
}

/** The approved editor for `path` on this tab, if any. */
export function usePluginEditor(rpc: TabRpc, tab: string, path: string): PluginUiContribution | undefined {
	return pluginEditorFor(path, usePluginUi(rpc, tab));
}

/** Whether `ref` is still an approved contribution of this tab's listing. */
export function isApproved(contributions: readonly PluginUiContribution[], ref: PluginUiRef): boolean {
	const key = pluginUiKey(ref);
	return contributions.some(c => c.state === "approved" && pluginUiKey(c) === key);
}

/**
 * After `saved` was written (the file now at `mtimeMs`): the draft goes, unless a newer edit replaced it while the write
 * was in flight; that one stays unsaved, against the new modification time.
 */
export function settlePluginDraft(key: string, saved: PluginEditorDraft, mtimeMs: number): void {
	const store = usePluginUiStore.getState();
	const latest = store.drafts[key];
	if (!latest) return;
	store.setDraft(key, latest.text === saved.text ? null : { ...latest, mtimeMs });
}

export type DraftSave = { ok: true; mtimeMs: number } | { ok: false; conflict: boolean; error: unknown };

/** Writes a draft through the confined `fs.mutate` write, against the modification time it was read at. */
export async function savePluginDraft(
	path: string,
	tabId: string | undefined,
	draft: PluginEditorDraft,
	force = false,
): Promise<DraftSave> {
	if (new TextEncoder().encode(draft.text).byteLength > FS_WRITE_MAX_BYTES)
		return { ok: false, conflict: false, error: new Error("The text is over the 2 MB write limit.") };
	try {
		const result = await window.omp.fs.mutate(
			{ op: "write", path, content: draft.text, expectedMtimeMs: draft.mtimeMs, ...(force ? { force: true } : {}) },
			tabId,
		);
		if (result.ok && typeof result.mtimeMs === "number") return { ok: true, mtimeMs: result.mtimeMs };
		return { ok: false, conflict: result.code === "changed_on_disk", error: result };
	} catch (error) {
		return { ok: false, conflict: false, error };
	}
}
