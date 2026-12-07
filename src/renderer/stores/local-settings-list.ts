import { useEffect } from "react";
import { create, type StoreApi, type UseBoundStore } from "zustand";
import { webRuntime } from "../web/runtime";

export function localSettingsApi<K extends "profiles" | "vms">(key: K) {
	return typeof window === "undefined" || webRuntime() ? undefined : window.omp?.[key];
}

interface ListApi<State, Request, Change> {
	command(request: { action: "list" }): Promise<State>;
	command(request: Request): Promise<Change>;
	onChanged(apply: (state: State) => void): () => void;
}

interface ListStore<State, Request, Change> {
	state: State | null;
	load(): Promise<State | null>;
	/** Adopt a local change's answer immediately. Other windows hear the push. */
	change(request: Request): Promise<Change>;
	reset(): void;
}

/** Local settings lists subscribe while mounted, before reading, and preserve each command's extra results. */
export function createLocalSettingsList<State, Request, Change extends { state: State }>(
	apiForWindow: () => ListApi<State, Request, Change> | undefined,
	parse: (value: unknown) => State,
	unavailable: string,
) {
	return create<ListStore<State, Request, Change>>(set => {
		function apply(value: unknown) {
			const state = parse(value);
			set({ state });
			return state;
		}
		return {
			state: null,
			load: async () => {
				const api = apiForWindow();
				return api ? apply(await api.command({ action: "list" })) : null;
			},
			change: async request => {
				const api = apiForWindow();
				if (!api) throw new Error(unavailable);
				const answer = await api.command(request);
				const state = apply(answer?.state);
				return { ...answer, state };
			},
			reset: () => set({ state: null }),
		};
	});
}

export function useLocalSettingsState<State, Request, Change>(
	useList: UseBoundStore<StoreApi<ListStore<State, Request, Change>>>,
	apiForWindow: () => ListApi<State, Request, Change> | undefined,
	parse: (value: unknown) => State,
	onLoadError?: (error: unknown) => void,
) {
	useEffect(() => {
		const api = apiForWindow();
		if (!api) return;
		const stop = api.onChanged(value => useList.setState({ state: parse(value) }));
		useList
			.getState()
			.load()
			.catch(error => onLoadError?.(error));
		return stop;
	}, [useList, apiForWindow, parse, onLoadError]);
	return useList(store => store.state);
}
