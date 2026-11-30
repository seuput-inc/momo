/**
 * Customize sidebar's sheet, opened from the Help menu or a pin's menu wherever they are (the rail, the list's footer
 * in a phone's drawer): one open state and one host, AppShell's, beside the list and the drawer alike, so the sheet
 * outlives the list being hidden or moving between the rail and the drawer, and never opens twice.
 */
import { useSyncExternalStore } from "react";
import { SidebarPinsSheet } from "./SidebarPinsSheet";

/** Null until the first open: the sheet mounts then and stays, so it can animate out. */
let state: { open: boolean } | null = null;
const listeners = new Set<() => void>();

function set(next: { open: boolean }): void {
	state = next;
	for (const listener of listeners) listener();
}

export function openSidebarCustomize(): void {
	set({ open: true });
}

function subscribe(listener: () => void): () => void {
	listeners.add(listener);
	return () => listeners.delete(listener);
}

const current = () => state;

/** The sheet, mounted by the one place that hosts it (AppShell, through sidebar-chunk.ts `useSidebarCustomizeHost`). */
export function SidebarCustomizeHost() {
	const sheet = useSyncExternalStore(subscribe, current, current);
	return sheet && <SidebarPinsSheet onClose={() => set({ open: false })} open={sheet.open} />;
}

/** Tests: forget an open sheet. */
export function resetSidebarCustomizeForTests(): void {
	state = null;
}
