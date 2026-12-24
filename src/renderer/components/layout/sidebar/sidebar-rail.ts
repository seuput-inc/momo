/**
 * The left side's first level, the rail (Orca's app rail, stablyai/orca d75eb51,
 * `src/renderer/src/components/app-rail/`; adapted, THIRD_PARTY_NOTICES.txt): its rules, apart from the component so
 * they test without a DOM. The rail is 40 px (Orca's `APP_RAIL_WIDTH`; `RAIL_PX` in boot-shell-geometry.json, `--sc-rail-w`
 * in sidebar.css), always shown where the session list docks; the list
 * beside it is the second level, which ⌘B, the title bar's toggle and the rail's Sessions item show and hide.
 */
import { showsStripTab, useUiStore } from "../../../stores/ui";
import type { SidebarNavRow } from "./SidebarNav";

/** The list's element id: Sessions names it in `aria-controls` while the list shows. */
export const SESSION_LIST_ID = "omp-session-list";

/** What an open drawer's rail narrows the list to: a computer, a bot group, or a bot in no group. */
export type DrawerScope = `device:${string}` | `room:${string}` | `bot:${string}`;

/** What the rail holds, top to bottom: Sessions, the pages, a drawer's scopes, then Settings and Help pinned to its foot. */
export type RailItemId = DrawerScope | "sessions" | SidebarNavRow | "more" | "settings" | "help";

type RailState = { destination: string; settingsTab: string };

/** The rail item that names where the window is now (`aria-current="page"`), or null where none does. */
export function railActiveItem(state: RailState): RailItemId | null {
	switch (state.destination) {
		case "session":
		case "tab":
			return "sessions";
		case "board":
		case "questions":
		case "agents":
			return state.destination;
		case "insights":
			return "stats";
		case "settings":
			if (state.settingsTab.startsWith("schedules")) return "schedules";
			if (state.settingsTab.startsWith("connections:mobile-web")) return "phone";
			return "settings";
		default:
			return null;
	}
}

/**
 * Sessions (Orca's Workspaces): pressed where the sessions already show, it shows or hides the list; pressed on a
 * page, it goes back to the sessions with the list shown and never hides it (Orca's `activateListRailItem`).
 */
export function activateSessions(): void {
	const ui = useUiStore.getState();
	if (showsStripTab(ui)) {
		ui.toggleSidebar();
		return;
	}
	ui.leavePage();
	if (!useUiStore.getState().sidebarVisible) useUiStore.setState({ sidebarVisible: true });
}

/** APG vertical toolbar keys (Orca's `nextAppRailFocusIndex`); null for a key that does not move the focus. */
export function nextRailFocusIndex(key: string, current: number, count: number): number | null {
	if (count === 0) return null;
	switch (key) {
		case "ArrowDown":
			return (current + 1) % count;
		case "ArrowUp":
			return (current - 1 + count) % count;
		case "Home":
			return 0;
		case "End":
			return count - 1;
		default:
			return null;
	}
}
