/**
 * The page tab on screen (`stores/page-tabs.ts`): a bot group's room or a bot's page, in the session's place beside the
 * session list. A bot's page stays mounted once shown, so an unsaved SOUL.md edit survives a look at another tab as a
 * session's draft does; a group's room keeps its words itself and is drawn while shown. All of it is one chunk, which the
 * shell (`AppShell`) loads with the first page tab. A paired page and a phone have no strip: their bar carries the list's button and the tab's ✕, and a room's the side panel's too.
 */
import { Menu, PanelLeft, X } from "lucide-react";
import { useState } from "react";
import { useDrawerMode } from "../../hooks/use-shell-mode";
import { useBotsAvailable } from "../../lib/bots-source";
import { useT } from "../../lib/i18n";
import { actionShortcut } from "../../lib/keymap";
import { closePageTab } from "../../lib/strip-tabs";
import { useBotsStore } from "../../stores/bots";
import { pageTabId, usePageTabs, useShownPageTab } from "../../stores/page-tabs";
import { useUiStore } from "../../stores/ui";
import { PageTabView } from "../bots/PageTabView";
import { GroupFaces, roomAnswering, roomBots } from "../bots/rooms/room-faces";
import { IconButton } from "../common";
import { PanelToggle } from "./PanelToggle";
import { usePageTabName } from "./page-tab-name";
import { WebLinkStatus } from "./SessionChrome";

function PageTabBar({ id }: { id: string }) {
	const t = useT();
	const drawer = useDrawerMode();
	const sidebarVisible = useUiStore(s => s.sidebarVisible);
	const toggleSidebar = useUiStore(s => s.toggleSidebar);
	const name = usePageTabName(id);
	const panelVisible = useUiStore(s => s.panelVisible);
	const bots = useBotsStore(s => s.state.bots);
	const rooms = useBotsStore(s => s.state.rooms);
	const isRoom = usePageTabs(s => s.tabs.find(tab => tab.id === id)?.kind === "room");
	const room = rooms?.find(known => pageTabId("room", known.id) === id);
	return (
		<div
			className="omp-topbar drag-region flex h-(--sc-topbar-h) shrink-0 items-center gap-1 border-b border-(--sc-line) bg-(--sc-surface-sidebar) px-3"
			data-page-tab-bar
		>
			{!sidebarVisible && (
				<IconButton
					className="no-drag"
					icon={drawer ? <Menu /> : <PanelLeft />}
					label={t(drawer ? "shell.openMenu" : "titlebar.toggleSidebar")}
					onClick={toggleSidebar}
					shortcut={actionShortcut("sidebar.toggle")}
				/>
			)}
			{isRoom ? (
				// A chat's bar, as `WebSessionBar`: who it is, and the side panel's button at its end.
				<span className="flex min-w-0 flex-1 items-center gap-1.5 px-2">
					{room && <GroupFaces bots={roomBots(room, bots)} size={18} working={roomAnswering(room)} />}
					<span aria-hidden className="min-w-0 truncate text-sc-md font-semibold">
						{name}
					</span>
				</span>
			) : (
				// What this is: the page under it has the name in its own header.
				<span className="min-w-0 flex-1 truncate px-2 text-sc-sm text-(--sc-text-muted)">
					{t("destination.bots")}
				</span>
			)}
			<WebLinkStatus />
			{isRoom && <PanelToggle pressed={panelVisible} />}
			<IconButton
				className="no-drag"
				data-page-tab-close
				icon={<X />}
				label={t("tabOverview.close", { title: name })}
				onClick={() => closePageTab(id)}
			/>
		</div>
	);
}

/** Names the section `AppShell` puts around it (`aria-labelledby`), which stands before this chunk does. */
const PAGE_TAB_NAME_ID = "page-tab-name";

export function PageTabArea({ desktopChrome }: { desktopChrome: boolean }) {
	const available = useBotsAvailable();
	const tabs = usePageTabs(s => s.tabs);
	const shown = useShownPageTab();
	const name = usePageTabName(shown);
	const [seen, setSeen] = useState<ReadonlySet<string>>(new Set());
	if (shown && !seen.has(shown)) setSeen(new Set([...seen, shown]));
	if (!available) return null;
	return (
		<>
			<span className="sr-only" id={PAGE_TAB_NAME_ID}>
				{name}
			</span>
			{shown && !desktopChrome && <PageTabBar id={shown} />}
			{tabs
				.filter(tab => tab.id === shown || (tab.kind === "bot" && seen.has(tab.id)))
				.map(tab => (
					<div className={tab.id === shown ? "flex min-h-0 min-w-0 flex-1 flex-col" : "hidden"} key={tab.id}>
						<PageTabView tab={tab} />
					</div>
				))}
		</>
	);
}
