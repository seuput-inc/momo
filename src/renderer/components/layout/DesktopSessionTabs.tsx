import { Columns2, FolderOpen, Info, MoreHorizontal } from "lucide-react";
import { type RefObject, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import { useShallow } from "zustand/react/shallow";
import type { Bot } from "../../../shared/bots";
import { type CloseScope, closeScopeKeys } from "../../../shared/split-layout";
import { useCurrentSessionTitle } from "../../hooks/use-current-session-title";
import { useHostSessionLists } from "../../hooks/use-host-session-lists";
import { useTabListRows } from "../../hooks/use-tab-list-rows";
import { useBotsAvailable } from "../../lib/bots-source";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { roomBots, roomByKey } from "../../lib/rooms";
import { sessionRun } from "../../lib/session-run";
import { combinedTitle } from "../../lib/session-title";
import { closePageTab, focusStripItem } from "../../lib/strip-tabs";
import { closeTabsInScope, dismissSelectedTabs, dismissStripTab } from "../../lib/tab-close";
import { botOfTab, listedBotItems, useBotsStore, useIsBotTab } from "../../stores/bots";
import { summariesOf, tabSummary, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { isPageTab, mergeStrip, type PageTab, type StripItem, stripItemsOf, usePageTabs } from "../../stores/page-tabs";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { sessionListFeed } from "../../stores/session-list";
import { stripTabsOf, tabChipParts, useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { BotAvatar } from "../bots/BotAvatar";
import { useOfflineBotHosts } from "../bots/BotOwner";
import { botPageKey } from "../bots/bot-page";
import { botWorkRuns } from "../bots/bot-view";
import { GroupFaces, roomAnswering, roomWorking } from "../bots/rooms/room-faces";
import {
	ContextMenu,
	type ContextMenuAnchor,
	type ContextMenuItem,
	IconButton,
	Popover,
	SessionTitle,
	type TabItem,
	Tabs,
} from "../common";
import { usePageTabTitles } from "./page-tab-name";
import { SessionBackendMark } from "./SessionBackendMark";
import { SessionIdentity, SessionRename, sessionCommands } from "./SessionControls";
import { StatusIcon, type StatusTone, useSessionStatus } from "./SessionStatus";
import { OPENABLE_VIEWS, openViewBeside, PANE_VIEW_LABEL } from "./split-panes";
import { useStripGestures } from "./use-strip-gestures";

/**
 * The focused tab's close-scope items (Orca's tab bar: `useTabGroupCloseScopeCommands`): the other tabs, or those to
 * its left or right in the strip. A tab that needs its own decision (a live run, a worktree, unsent notes, unsaved Files
 * edits) stays, and a toast says how many did (`closeTabsInScope`). A page tab offers the same.
 */
function closeScopeItems(t: ReturnType<typeof useT>, tabId: string): ContextMenuItem[] {
	const order = stripItemsOf()
		.filter(tab => isPageTab(tab) || !tab.ghost)
		.map(tab => tab.id);
	const item = (id: string, scope: CloseScope, labelKey: string, separatorBefore = false): ContextMenuItem => ({
		id,
		label: t(labelKey),
		separatorBefore,
		disabled: closeScopeKeys(order, tabId, scope).length === 0,
		onSelect: () =>
			void closeTabsInScope(tabId, scope).then(kept => {
				if (kept > 0) toast({ variant: "info", message: t("tabs.closeOthersKept", { count: kept }) });
			}),
	});
	return [
		item("close-others", "others", "tabs.menu.closeOthers", true),
		item("close-left", "left", "tabs.menu.closeLeft"),
		item("close-right", "right", "tabs.menu.closeRight"),
	];
}

function ActiveSessionActions({
	trigger,
	home,
	selectionItem,
}: {
	trigger: RefObject<HTMLButtonElement | null>;
	home: boolean;
	selectionItem?: ContextMenuItem;
}) {
	const t = useT();
	const streaming = useSessionStore(s => s.isStreaming);
	const botSession = useIsBotTab();
	const activeTabId = useTabsStore(s => s.activeTabId);
	const [menu, setMenu] = useState<ContextMenuAnchor | null>(null);
	const [panel, setPanel] = useState<"rename" | "details" | null>(null);
	const closePanel = () => setPanel(null);
	const swallowClick = useRef(false);
	return (
		<>
			<IconButton
				aria-expanded={menu !== null}
				aria-haspopup="menu"
				className="shrink-0"
				data-session-tab-menu=""
				icon={<MoreHorizontal />}
				label={t("titlebar.actions")}
				onPointerDown={() => {
					swallowClick.current = menu !== null;
				}}
				onClick={event => {
					if (swallowClick.current) {
						swallowClick.current = false;
						return;
					}
					closePanel();
					const rect = event.currentTarget.getBoundingClientRect();
					setMenu({ x: rect.right, y: rect.bottom + 4 });
				}}
				ref={trigger}
				size="sm"
			/>
			{menu && (
				<ContextMenu
					{...menu}
					align="end"
					ariaLabel={t("titlebar.actions")}
					items={[
						...(selectionItem ? [selectionItem] : []),
						...sessionCommands(t, botSession, home ? undefined : () => setPanel("rename")),
						{
							id: "project",
							icon: FolderOpen,
							label: t("titlebar.switchProject"),
							disabled: streaming,
							disabledReason: t("titlebar.abortHint"),
							onSelect: () => useUiStore.getState().openProjectPicker(),
						},
						{ id: "details", icon: Info, label: t("titlebar.details"), onSelect: () => setPanel("details") },
						...OPENABLE_VIEWS.map((view, index) => ({
							id: `open-beside-${view}`,
							icon: Columns2,
							label: t("split.openBeside", { view: t(PANE_VIEW_LABEL[view]) }),
							separatorBefore: index === 0,
							onSelect: () => void openViewBeside(view),
						})),
						...(activeTabId ? closeScopeItems(t, activeTabId) : []),
					].map(item => ({
						...item,
						onSelect: () => {
							setMenu(null);
							item.onSelect();
						},
					}))}
					onClose={() => setMenu(null)}
				/>
			)}
			<Popover
				anchorRef={trigger}
				ariaLabel={t(panel === "rename" ? "titlebar.rename" : "titlebar.details")}
				className="w-80 [&_[data-auto-title-error]]:static"
				onClose={closePanel}
				open={panel !== null && !(home && panel === "rename")}
				placement="bottom-end"
			>
				{panel === "rename" && <SessionRename onDone={closePanel} />}
				{panel === "details" && (
					<div
						className="flex flex-col items-start gap-2 [&_[data-bot-banner]]:ml-0 [&_[data-bot-banner]]:inline-flex! [&_.truncate]:whitespace-normal [&_.truncate]:overflow-visible"
						data-session-tab-details=""
					>
						<span className="text-sc-md font-semibold">{t("titlebar.details")}</span>
						<SessionIdentity closeDetails={closePanel} />
					</div>
				)}
			</Popover>
		</>
	);
}

/** A group's page tab wears its members' faces. */
function RoomTabFace({ tab }: { tab: PageTab }) {
	const members = useBotsStore(
		useShallow(({ state }) => {
			const room = roomByKey(state.rooms, tab.key);
			return room && roomBots(room, state.bots);
		}),
	);
	const answering = useBotsStore(
		useShallow(({ state }) => {
			const room = roomByKey(state.rooms, tab.key);
			return room && roomAnswering(room);
		}),
	);
	return members ? <GroupFaces bots={members} size={16} working={answering} /> : null;
}

/** A bot can start or finish work in the background. Keep the next tab under the pointer. */
function botTabStatus(tone?: StatusTone) {
	return (
		<span aria-hidden className="inline-flex size-(--sc-icon-sm) items-center justify-center">
			{tone && <StatusIcon tone={tone} />}
		</span>
	);
}

/** A bot's chat and page share its face and activity. Only decorate tabs already on the strip. */
function useStripBots(tabs: readonly StripItem[]) {
	const enabled = useBotsAvailable();
	const bots = useBotsStore(useShallow(s => s.state.bots));
	const offline = useOfflineBotHosts();
	const byTab = useMemo(() => {
		const profiles = new Map<StripItem, Bot>();
		if (!enabled) return profiles;
		for (const tab of tabs) {
			if (tab.kind === "room") continue;
			const bot = isPageTab(tab)
				? bots.find(known => botPageKey(known.id, known.device) === tab.key)
				: botOfTab(tab, bots, "chat");
			if (bot) profiles.set(tab, bot);
		}
		return profiles;
	}, [tabs, bots, enabled]);
	const visible = useMemo(() => [...new Set(byTab.values())], [byTab]);
	// A page can outlive its host's last session tab. Follow the sidebar's opener lists without requesting a read.
	const hosts = [...new Set(visible.flatMap(bot => (bot.device ? [bot.device] : [])))];
	const lists = useHostSessionLists(hosts, []);
	const localRows = useStore(sessionListFeed("global").view, s =>
		visible.some(bot => !bot.device) ? s.sessions : undefined,
	);
	// ItemFeed can replace a single slot in place without changing the outer list.
	const items = useBotsStore(
		useShallow(({ state }) => visible.flatMap(bot => listedBotItems(state, bot.device, bot.id))),
	);
	const working = useHostedSessionsStore(
		useShallow(s => {
			const busy = new Set<Bot>();
			for (const [tab, bot] of byTab) {
				if (busy.has(bot) || (bot.device && offline.has(bot.device))) continue;
				if (!isPageTab(tab) && sessionRun(tabSummary(s, tab, sessionPathOptionsForDevice(bot.device))).running)
					busy.add(bot);
			}
			for (const bot of visible) {
				if (busy.has(bot) || (bot.device && offline.has(bot.device))) continue;
				const options = sessionPathOptionsForDevice(bot.device);
				const own = items.filter(item => item.bot === bot.id && item.device === bot.device);
				const rows = bot.device ? lists.get(bot.device) : localRows;
				if (botWorkRuns(bot, summariesOf(s, bot.device), own, options, rows)) busy.add(bot);
			}
			return busy;
		}),
	);
	return { byTab, working };
}

/**
 * The title row's strip: the window's session tabs and its page tabs (a bot group's room, a bot's page) in one order,
 * with one set of gestures, keys and close rules.
 */
export function DesktopSessionTabs() {
	const t = useT();
	// The strip's tabs, the same array while they are the same objects: a background tab off the strip (an agent's
	// worker, a bot's chat) changing does not render the strip again.
	const stripTabs = useTabsStore(useShallow(stripTabsOf));
	const pages = usePageTabs();
	const items = useMemo(() => mergeStrip(stripTabs, pages.tabs, pages.order), [stripTabs, pages]);
	const pageTitles = usePageTabTitles();
	const { byTab, working: workingBots } = useStripBots(items);
	const workingRooms = useBotsStore(
		useShallow(({ state }) =>
			pages.tabs
				.filter(tab => tab.kind === "room" && roomWorking(state, roomByKey(state.rooms, tab.key)))
				.map(tab => tab.id),
		),
	);
	const activeSession = useTabsStore(s => s.activeTabId);
	// A page tab on screen, or under Settings, is the chosen one; the session below keeps running in its own chip.
	const page = useUiStore(s => s.pageTab);
	const shownPage = pages.tabs.find(tab => tab.id === page);
	const activeId = shownPage?.id ?? activeSession;
	const sessionId = useSessionStore(s => s.sessionId);
	const listedRowOf = useTabListRows(stripTabs);
	const runtimeTitle = useCurrentSessionTitle();
	const state = useSessionStatus();
	const workingLabel = t("titlebar.status.working");
	const busy = { tone: "busy" as const, label: workingLabel, title: workingLabel, lostDevice: undefined };
	const trigger = useRef<HTMLButtonElement>(null);
	const { picked, drop, clearSelection, onTabClick, handlers } = useStripGestures(items, activeId);
	const [selectionMenu, setSelectionMenu] = useState<ContextMenuAnchor | null>(null);
	const [pageMenu, setPageMenu] = useState<(ContextMenuAnchor & { id: string }) | null>(null);
	const closeSelected = picked.size > 1 ? t("tabs.menu.closeSelected", { count: picked.size }) : null;
	const selectionItem: ContextMenuItem | undefined = closeSelected
		? {
				id: "close-selected",
				label: closeSelected,
				onSelect: () => {
					setSelectionMenu(null);
					dismissSelectedTabs();
				},
			}
		: undefined;
	const active = stripTabs.find(tab => tab.id === activeSession);
	const closable = stripTabs.some(tab => !tab.ghost && tab.id !== activeSession);
	if (!active) return null;
	// A bot's home chat is `<bot> Home chat` in the strip, focused or not, from its listed row.
	const focusedTitle =
		active.ghost || (!sessionId && active.title) || listedRowOf(active)?.homeName
			? tabChipParts(active, stripTabs, listedRowOf)
			: runtimeTitle;
	const pageItem = (tab: PageTab): TabItem => {
		const selected = tab.id === activeId;
		const grouped = picked.has(tab.id) ? closeSelected : null;
		const parts = pageTitles.get(tab.id) ?? { title: "" };
		const name = combinedTitle(parts);
		const bot = byTab.get(tab);
		const working = (bot ? workingBots.has(bot) : workingRooms.includes(tab.id)) ? workingLabel : undefined;
		return {
			id: tab.id,
			onClick: onTabClick,
			attrs: { ...chipAttrs(tab.id, grouped), "data-page-tab-chip": tab.kind },
			className: chipClass(tab.id, grouped),
			label: name,
			labelContent: (
				<span className="flex min-w-0 items-center gap-1" data-titlebar-session-name={selected ? "" : undefined}>
					{tab.kind === "room" ? (
						<RoomTabFace tab={tab} />
					) : (
						bot && <BotAvatar bot={bot} size={16} working={!!working} />
					)}
					<SessionTitle parts={parts} noTooltip />
				</span>
			),
			tooltip: working ? `${name} · ${working}` : name,
			leading: botTabStatus(working ? "busy" : undefined),
			trailing: (
				<>
					{grouped && <span className="sr-only">{grouped}</span>}
					{working && <span className="sr-only">{working}</span>}
				</>
			),
			keyshortcuts: selected ? "Shift+F10" : undefined,
			onContextMenu: event => {
				event.preventDefault();
				const at = { x: event.clientX, y: event.currentTarget.getBoundingClientRect().bottom + 4 };
				if (grouped) setSelectionMenu(at);
				else setPageMenu({ ...at, id: tab.id });
			},
			closeLabel: grouped || t("tabOverview.close", { title: name }),
			onClose: () => {
				if (!dismissSelectedTabs(tab.id)) closePageTab(tab.id);
			},
		};
	};
	const chipAttrs = (id: string, grouped: string | null) => ({
		"data-picked": grouped ? "" : undefined,
		"data-drop": drop?.id === id ? (drop.after ? "after" : "before") : undefined,
	});
	const chipClass = (id: string, grouped: string | null) =>
		cx(
			"max-w-56 select-none",
			grouped && "bg-(--sc-selection)! text-(--sc-text)! inset-ring inset-ring-(--sc-accent-border)",
			drop?.id === id &&
				"after:pointer-events-none after:absolute after:inset-y-0 after:w-0.5 after:rounded-full after:bg-(--sc-accent)",
			drop?.id === id && (drop.after ? "after:right-0" : "after:left-0"),
		);
	return (
		<div
			className="no-drag flex min-w-0 max-w-full items-center gap-1"
			data-desktop-session-tabs=""
			{...handlers}
			onKeyDown={event => {
				if (event.key !== "ContextMenu" && !(event.key === "F10" && event.shiftKey)) return;
				if (!(event.target as HTMLElement).closest('[role="tab"][aria-selected="true"]')) return;
				event.preventDefault();
				if (shownPage) {
					const rect = (event.target as HTMLElement).getBoundingClientRect();
					setPageMenu({ x: rect.left, y: rect.bottom + 4, id: shownPage.id });
				} else trigger.current?.click();
			}}
		>
			<h1 className="sr-only" data-titlebar-heading="">
				{combinedTitle((shownPage && pageTitles.get(shownPage.id)) ?? focusedTitle)}
			</h1>
			<Tabs
				activeId={activeId ?? active.id}
				ariaLabel={t("sessionPicker.group.open")}
				className="min-w-0"
				compact
				itemIdAttr="data-session-tab"
				onChange={id => {
					clearSelection();
					void focusStripItem(id);
				}}
				tabs={items.map((tab): TabItem => {
					if (isPageTab(tab)) return pageItem(tab);
					const bot = byTab.get(tab);
					const selected = tab.id === activeId;
					const working = !!bot && workingBots.has(bot);
					// Keep the focused session's attention, failure and connection cues.
					const status = working && (!selected || state.tone === "ready") ? busy : state;
					const grouped = picked.has(tab.id) ? closeSelected : null;
					const parts = selected ? focusedTitle : tabChipParts(tab, stripTabs, listedRowOf);
					const name = combinedTitle(parts);
					const item: TabItem = {
						id: tab.id,
						onClick: onTabClick,
						attrs: chipAttrs(tab.id, grouped),
						className: chipClass(tab.id, grouped),
						disabled: tab.ghost && !tab.opening,
						label: name,
						labelContent: (
							<span
								className="flex min-w-0 items-center gap-1"
								data-titlebar-session-name={selected ? "" : undefined}
							>
								{bot ? <BotAvatar bot={bot} size={16} working={working} /> : <SessionBackendMark tab={tab} />}
								<SessionTitle parts={parts} noTooltip />
							</span>
						),
						tooltip: selected || working ? `${name} · ${status.title}` : name,
						leading: bot ? (
							botTabStatus(selected || working ? status.tone : undefined)
						) : selected ? (
							<StatusIcon tone={state.tone} />
						) : undefined,
						trailing: (
							<>
								{grouped && <span className="sr-only">{grouped}</span>}
								{selected ? (
									<span
										aria-label={status.label}
										className="omp-titlebar-status sr-only"
										data-remote-reconnecting={status.lostDevice}
										data-tone={status.tone}
										role="status"
										title={status.title}
									>
										{status.label}
									</span>
								) : (
									working && <span className="sr-only">{workingLabel}</span>
								)}
							</>
						),
						keyshortcuts: selected && !tab.ghost ? "Shift+F10" : undefined,
						onContextMenu:
							grouped && !selected
								? event => {
										event.preventDefault();
										setSelectionMenu({
											x: event.clientX,
											y: event.currentTarget.getBoundingClientRect().bottom + 4,
										});
									}
								: selected && !tab.ghost
									? event => {
											event.preventDefault();
											trigger.current?.click();
										}
									: undefined,
					};
					return closable && (!tab.ghost || tab.opening)
						? {
								...item,
								closeLabel: grouped || t("tabOverview.close", { title: name }),
								onClose: () => {
									if (!dismissSelectedTabs(tab.id)) void dismissStripTab(tab.id);
								},
							}
						: item;
				})}
				variant="pills"
			/>
			{selectionMenu && selectionItem && (
				<ContextMenu
					{...selectionMenu}
					ariaLabel={t("titlebar.actions")}
					items={[selectionItem]}
					onClose={() => setSelectionMenu(null)}
				/>
			)}
			{pageMenu && (
				<ContextMenu
					ariaLabel={t("titlebar.actions")}
					items={[
						{
							id: "close",
							label: t("tabOverview.close", {
								title: combinedTitle(pageTitles.get(pageMenu.id) ?? { title: "" }),
							}),
							onSelect: () => closePageTab(pageMenu.id),
						},
						...closeScopeItems(t, pageMenu.id),
					].map(item => ({
						...item,
						onSelect: () => {
							setPageMenu(null);
							item.onSelect();
						},
					}))}
					onClose={() => setPageMenu(null)}
					x={pageMenu.x}
					y={pageMenu.y}
				/>
			)}
			{!shownPage && !active.ghost && (
				<ActiveSessionActions
					key={`${active.id}:${sessionId ?? ""}`}
					trigger={trigger}
					selectionItem={selectionItem}
					home={Boolean(listedRowOf(active)?.homeName)}
				/>
			)}
		</div>
	);
}
