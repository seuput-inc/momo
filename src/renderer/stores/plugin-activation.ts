import { create } from "zustand";
import { withoutKey } from "./store-collections";

export interface PluginActivationTarget {
	pluginId: string;
	expected: "enabled" | "disabled";
}

export interface PendingPluginActivation {
	sessionId: string | null;
	targets: PluginActivationTarget[];
}

interface PluginActivationStore {
	pendingByTab: Readonly<Record<string, PendingPluginActivation>>;
	requestActivation: (target: PluginActivationTarget, tabId: string, sessionId: string | null) => void;
	takeActivation: (tabId: string) => PendingPluginActivation | null;
	clearActivation: (tabId: string) => void;
	reset: () => void;
}

export const usePluginActivationStore = create<PluginActivationStore>((set, get) => ({
	pendingByTab: {},
	requestActivation: (target, tabId, sessionId) =>
		set(state => {
			const current = state.pendingByTab[tabId];
			const targets =
				current?.sessionId === sessionId
					? [...current.targets.filter(item => item.pluginId !== target.pluginId), target]
					: [target];
			return { pendingByTab: { ...state.pendingByTab, [tabId]: { sessionId, targets } } };
		}),
	takeActivation: tabId => {
		const pending = get().pendingByTab[tabId] ?? null;
		if (!pending) return null;
		set(state => ({ pendingByTab: withoutKey(state.pendingByTab, tabId) }));
		return pending;
	},
	clearActivation: tabId =>
		set(state => {
			if (!(tabId in state.pendingByTab)) return state;
			return { pendingByTab: withoutKey(state.pendingByTab, tabId) };
		}),
	reset: () => set({ pendingByTab: {} }),
}));
