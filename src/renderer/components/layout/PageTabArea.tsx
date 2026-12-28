/**
 * The page tab on screen (`stores/page-tabs.ts`): a bot group's room or a bot's page, in the session's place beside the
 * session list. A bot's page stays mounted once shown, so it is as it was left after a look at another tab, as a
 * session is; an unsaved SOUL.md or MEMORY.md edit makes its close ask first (`stores/bot-file-drafts.ts`). A group's room keeps its words itself and is drawn while shown. All of it is one chunk, which the
 * shell (`AppShell`) loads with the first page tab. A paired page and a phone have no strip: the tab has a bar of its own (`PageTabBar`). A room's is a bot chat's (`RoomBar`, #1049); a bot's page has the list's
 * button and ✕.
 */
import { Menu, MoreHorizontal, PanelLeft, X } from "lucide-react";
import { useState } from "react";
import type { Bot, Room } from "../../../shared/bots";
import { useDrawerMode } from "../../hooks/use-shell-mode";
import { ATTENTION_LABEL_KEY } from "../../lib/attention";
import { useBotsAvailable } from "../../lib/bots-source";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { actionShortcut } from "../../lib/keymap";
import { roomKey } from "../../lib/rooms";
import { sessionRun } from "../../lib/session-run";
import { closePageTab, discardPageTab } from "../../lib/strip-tabs";
import { unsavedBotFiles, useBotFileDrafts } from "../../stores/bot-file-drafts";
import { useBotsStore } from "../../stores/bots";
import { useHostedSessionsStore } from "../../stores/hosted-sessions";
import { pageTabId, usePageTabs, useShownPageTab } from "../../stores/page-tabs";
import { useHostView } from "../../stores/remote";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { useWebLinkLost } from "../../web/link-status";
import { BotOwner } from "../bots/BotOwner";
import { useItemQuestions } from "../bots/BotQuestionsDock";
import { PageTabView } from "../bots/PageTabView";
import { DeleteGroup } from "../bots/rooms/DeleteGroup";
import { groupCommands } from "../bots/rooms/group-commands";
import { GroupFaces, memberChat, useGroupWork, useRoomAway } from "../bots/rooms/room-faces";
import { ConfirmDialog, IconButton, MenuButton } from "../common";
import { DeviceChip } from "../remote/DeviceChip";
import { PanelToggle } from "./PanelToggle";
import { usePageTabName } from "./page-tab-name";
import { WebLinkStatus } from "./SessionChrome";
import { BarStatus, type StatusTone } from "./SessionStatus";

/** How the group does, in the words and marks a session's bar has (`useSessionStatus`). */
function useRoomStatus(
	room: Room | undefined,
	members: readonly Bot[],
	working: boolean,
): { tone: StatusTone; label: string } {
	const t = useT();
	const lost = useWebLinkLost();
	const away = useRoomAway(room);
	const questions = useItemQuestions(members);
	const tabs = useTabsStore(s => s.tabs);
	const summaries = useHostedSessionsStore(s => s.summaries);
	const ask = room
		? members.map(bot => sessionRun(memberChat(room, bot, tabs, summaries).summary).ask).find(Boolean)
		: undefined;
	if (lost)
		return {
			tone: "offline",
			label: t(lost === "connecting" ? "web.connection.connecting" : "web.connection.lost"),
		};
	if (away !== undefined) return { tone: "offline", label: t("bots.remote.ownerOffline", { device: away }) };
	if (ask || questions.length) return { tone: "attention", label: t(ATTENTION_LABEL_KEY[ask ?? "question"]) };
	return working
		? { tone: "busy", label: t("titlebar.status.working") }
		: { tone: "ready", label: t("titlebar.status.ready") };
}

/** A room's part of the bar, laid out as a bot chat's (`WebSessionBar`): whose it is, faces and name, how it does, its menu and the side panel's button. */
function RoomBar({ name, room }: { name: string; room: Room | undefined }) {
	const t = useT();
	const panelVisible = useUiStore(s => s.panelVisible);
	const host = useHostView(room?.device);
	const { members, answering, work } = useGroupWork(room);
	const status = useRoomStatus(room, members, answering.size > 0 || work.live);
	const away = useRoomAway(room);
	const [deleting, setDeleting] = useState(false);
	const commands = room && groupCommands(room, away, t, () => setDeleting(true));
	return (
		<>
			<span className="omp-titlebar-identity no-drag flex min-w-0 items-center">
				{host && (
					<span className="mr-1 flex shrink-0 items-center">
						<DeviceChip deviceId={host.deviceId} />
					</span>
				)}
				<span className="flex min-w-0 items-center gap-1.5 px-2">
					{room && <GroupFaces bots={members} size={20} working={answering} />}
					<span aria-hidden className="min-w-0 truncate text-sc-md font-semibold">
						{name}
					</span>
					{!host && <BotOwner device={room?.device} />}
				</span>
			</span>
			<BarStatus {...status} />
			<div className="no-drag ml-auto flex shrink-0 items-center gap-0.5" data-titlebar-actions>
				{commands && (
					<MenuButton
						align="end"
						icon={<MoreHorizontal />}
						items={[commands.edit, commands.stop, commands.remove]}
						label={t("bots.groups.menuLabel", { name })}
					/>
				)}
				<PanelToggle pressed={panelVisible} />
			</div>
			{room && <DeleteGroup onClose={() => setDeleting(false)} open={deleting} room={room} />}
		</>
	);
}

function PageTabBar({ id }: { id: string }) {
	const t = useT();
	const drawer = useDrawerMode();
	const sidebarVisible = useUiStore(s => s.sidebarVisible);
	const toggleSidebar = useUiStore(s => s.toggleSidebar);
	const name = usePageTabName(id);
	const isRoom = usePageTabs(s => s.tabs.find(tab => tab.id === id)?.kind === "room");
	const room = useBotsStore(s => s.state.rooms?.find(known => pageTabId("room", roomKey(known)) === id));
	return (
		<div
			className={cx(
				"omp-topbar drag-region flex h-(--sc-topbar-h) shrink-0 items-center gap-1 border-b border-(--sc-line) bg-(--sc-surface-sidebar) px-3",
				isRoom && "omp-titlebar min-w-0",
			)}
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
				<RoomBar name={name} room={room} />
			) : (
				<>
					{/* What this is: the page under it has the name in its own header. */}
					<span className="min-w-0 flex-1 truncate px-2 text-sc-sm text-(--sc-text-muted)">
						{t("destination.bots")}
					</span>
					<WebLinkStatus />
					<IconButton
						className="no-drag"
						data-page-tab-close
						icon={<X />}
						label={t("tabOverview.close", { title: name })}
						onClick={() => closePageTab(id)}
					/>
				</>
			)}
		</div>
	);
}

/** The close of a bot's page that holds unsaved edits (`closePageTab`): Discard, or back to them. */
function DiscardEdits() {
	const t = useT();
	const closing = useBotFileDrafts(s => s.closing);
	const name = usePageTabName(closing);
	const tab = usePageTabs(s => s.tabs.find(known => known.id === closing));
	const files = tab ? unsavedBotFiles(tab.key).join(", ") : "";
	return (
		<ConfirmDialog
			confirmLabel={t("fileViewer.discard")}
			consequence={t("fileViewer.discardMessage", { name: `${name} ${files}` })}
			onCancel={() => useBotFileDrafts.setState({ closing: null })}
			onConfirm={() => tab && discardPageTab(tab.id)}
			open={tab !== undefined}
			title={t("fileViewer.discardTitle")}
		/>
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
			<DiscardEdits />
		</>
	);
}
