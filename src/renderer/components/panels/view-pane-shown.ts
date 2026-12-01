/**
 * Whether a view drawn as a split pane (`split-panes.tsx` `ViewPane`) is on screen: true while its slot shows it, false
 * while its host is kept off screen. Null outside a pane: the side panel's view, shown while the panel shows it.
 */
import { createContext, useContext } from "react";
import { useUiStore } from "../../stores/ui";

export const ViewPaneShown = createContext<boolean | null>(null);

/**
 * The Preview's native view may show: on the session page, in a pane while that pane is drawn, in the side panel
 * while the panel is open on Preview.
 */
export function usePreviewShown(): boolean {
	const pane = useContext(ViewPaneShown);
	return useUiStore(s => s.destination === "session" && (pane ?? (s.panelVisible && s.panelTab === "preview")));
}
