import { useSyncExternalStore } from "react";
import { useUiStore } from "../stores/ui";
import { useShellMode } from "./use-shell-mode";

/**
 * One fact, one place (#48, #71): while the side panel shows (never on a phone, whose panel is a sheet) the session's
 * work is listed there, so nothing about it is drawn around the composer: no work rail, no island row, no todo peek
 * and no line per child at work.
 */
export function usePanelHoldsWork(): boolean {
	const panelShown = useUiStore(state => state.panelVisible);
	const phone = useShellMode() === "phone";
	return panelShown && !phone;
}

/** The tabs whose phone work rail names their workers right now (the rail's frame says so while it is drawn). */
const railWorkers = new Map<string, number>();
const railListeners = new Set<() => void>();

/**
 * The composer's work rail counts this tab's workers (#72, #415, at any width): the transcript's line per child at
 * work steps aside while it does, as it does beside the open panel. Returns the undo for the rail's effect.
 */
export function railSaysWorkers(tabId: string): () => void {
	const change = (by: number) => {
		const count = (railWorkers.get(tabId) ?? 0) + by;
		if (count > 0) railWorkers.set(tabId, count);
		else railWorkers.delete(tabId);
		for (const listener of railListeners) listener();
	};
	change(1);
	return () => change(-1);
}

/** Whether the work rail of this tab is drawn and counts its workers. */
export function useRailHoldsWorkers(tabId: string | null): boolean {
	return useSyncExternalStore(
		listener => {
			railListeners.add(listener);
			return () => railListeners.delete(listener);
		},
		() => tabId !== null && railWorkers.has(tabId),
	);
}
