/**
 * What only this window knows for the cleanup scan and a Remove: the folders of the tabs it shows (Orca's
 * `active-workspace`) and the folder whose file its editor holds unsaved (`dirty-editor-buffer`). Main adds what every
 * window and device knows (open tabs, live sessions, terminals, pins, recent use).
 */
import { useTabsStore, visibleTabIds } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";

export function windowFacts(): { visible: string[]; dirtyEditors: string[] } {
	const tabs = useTabsStore.getState();
	const cwdOf = (id: string | null) => tabs.tabs.find(tab => tab.id === id)?.cwd;
	const visible = visibleTabIds(tabs)
		.map(cwdOf)
		.filter((cwd): cwd is string => typeof cwd === "string" && cwd !== "");
	const ui = useUiStore.getState();
	const dirty = ui.fileEditDirty ? cwdOf(ui.fileEditTabId) : undefined;
	return { visible, dirtyEditors: dirty ? [dirty] : [] };
}
