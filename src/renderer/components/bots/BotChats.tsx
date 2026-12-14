/**
 * A bot's Chats (Orca's `BotChatsPanel.tsx`, `BotChatTreeGroup.tsx`, `BotChatRowMenu.tsx`, `BotNewChatMenuItems.tsx`;
 * FK-B14, B15): every chat of the bot, its home chat first and named so, newest after; a search over their titles;
 * New chat in its folder (with the bot's model), added beside the home chat, which stays the home chat; each row opens the chat, and its menu (the ⋯ and a right
 * click, the context-menu key or Shift+F10 alike) opens, renames or deletes it (never the home chat, which always exists and keeps its title). What a chat's
 * agents opened lists under it in the sidebar's family rows.
 */
import { House, MessageSquare, MessageSquarePlus, MoreHorizontal, Pencil, Trash2 } from "lucide-react";
import { type KeyboardEvent, useState } from "react";
import type { Bot } from "../../../shared/bots";
import { nativeDeleteTargetOf } from "../../../shared/native-session";
import { findSessionTab, sameSessionPath } from "../../../shared/session-path-match";
import { useSessionList } from "../../hooks/use-session-list";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { sessionDisplayTitle } from "../../lib/session-title";
import { useBotsStore } from "../../stores/bots";
import { summariesOf, useHostedSessionsStore, useSummaryMap } from "../../stores/hosted-sessions";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import type { SessionStore } from "../../stores/session";
import { sessionRuntimeStore } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import {
	anchorFromEvent,
	anchorFromMenuKey,
	Badge,
	Button,
	ConfirmDialog,
	ContextMenu,
	type ContextMenuAnchor,
	type ContextMenuItem,
	EmptyState,
	Input,
	ListRow,
	MenuButton,
	SearchField,
	TimeAgo,
} from "../common";
import { BotHomeRow } from "./BotHomeRow";
import { toastFailure } from "./bot-kit";
import { openBotChat, openBotHome } from "./bot-launch";
import { botChatHome, botTree } from "./bot-view";

function isChatBusy(sessionPath: string, device: string | undefined): boolean {
	const pathOptions = sessionPathOptionsForDevice(device);
	const tab = findSessionTab(useTabsStore.getState().tabs, sessionPath, device, pathOptions);
	if (tab) {
		if (tab.status === "running" || tab.compacting === true) return true;
		const runtime = sessionRuntimeStore<SessionStore>(tab.id, "session")?.getState();
		if (runtime?.isStreaming || runtime?.isCompacting) return true;
	}
	const summary = summariesOf(useHostedSessionsStore.getState(), device).find(entry =>
		sameSessionPath(entry.sessionPath, sessionPath, pathOptions),
	);
	return summary?.status === "running";
}

export function BotChats({ bot }: { bot: Bot }) {
	const t = useT();
	// A paired host's bot chats there: its chats are that host's sessions.
	const { sessions, deleteSession, renameSession } = useSessionList("global", bot.device);
	const tabs = useTabsStore(s => s.tabs);
	const [query, setQuery] = useState("");
	const [renaming, setRenaming] = useState<{ path: string; name: string } | null>(null);
	const [deleting, setDeleting] = useState<{ path: string; title: string } | null>(null);
	// The right-clicked row: a chat by its path and title, or the Home (`path: null`).
	const [menu, setMenu] = useState<{ anchor: ContextMenuAnchor; path: string | null; title: string } | null>(null);
	const homePath = botChatHome(bot);
	const pathOptions = sessionPathOptionsForDevice(bot.device);
	const isHome = (path: string) => sameSessionPath(path, homePath, pathOptions);
	const needle = query.trim().toLocaleLowerCase();
	const showHome = t("bots.chats.home").toLocaleLowerCase().includes(needle);
	const summaries = useSummaryMap(bot.device, pathOptions);
	const { all } = botTree(bot, sessions, { tabs, summaries }, pathOptions);
	const home = all.find(session => isHome(session.path));
	const homeTab = findSessionTab(tabs, homePath, bot.device, pathOptions);
	const status = (tab: typeof homeTab) =>
		tab && (
			<Badge size="xs" variant={tab.status === "running" ? "accent" : "default"}>
				{t(tab.status === "running" ? "bots.chats.replying" : "bots.chats.open")}
			</Badge>
		);
	const openChat = (path: string) => void openBotChat(bot, path).catch(() => {});
	/** One menu for a chat's ⋯ and its right click. */
	const chatItems = (path: string, title: string): ContextMenuItem[] => {
		const tab = findSessionTab(tabs, path, bot.device, pathOptions);
		// Set as home chat takes a chat the bot lists, by the path its registry holds.
		const listed = bot.sessions.find(known => sameSessionPath(known, path, pathOptions));
		return [
			{ id: "open", label: t("bots.chats.openChat"), icon: MessageSquare, onSelect: () => openChat(path) },
			...(listed
				? [
						{
							id: "set-home",
							label: t("bots.chats.setHome"),
							icon: House,
							onSelect: () =>
								void useBotsStore
									.getState()
									.command({ action: "update", id: bot.id, home: listed })
									.catch(toastFailure(t("bots.chats.setHomeFailed"))),
						},
					]
				: []),
			{
				id: "rename",
				label: t("bots.chats.rename"),
				icon: Pencil,
				onSelect: () => {
					const session = all.find(row => row.path === path);
					setRenaming({ path, name: session ? sessionDisplayTitle(session, "") : "" });
				},
			},
			{
				id: "delete",
				label: t("bots.chats.delete"),
				icon: Trash2,
				danger: true,
				disabled: tab?.status === "running" || tab?.compacting === true,
				disabledReason: t("bots.chats.running"),
				onSelect: () => setDeleting({ path, title }),
			},
		];
	};
	/** The Home opens like any chat; it always stays and keeps its title. */
	const homeItems = (): ContextMenuItem[] => [
		{
			id: "open",
			label: t("bots.chats.openChat"),
			icon: MessageSquare,
			onSelect: () => void openBotHome(bot).catch(() => {}),
		},
		{
			id: "rename",
			label: t("bots.chats.rename"),
			icon: Pencil,
			disabled: true,
			disabledReason: t("bots.chats.fixedTitle"),
			onSelect: () => {},
		},
		{
			id: "delete",
			label: t("bots.chats.delete"),
			icon: Trash2,
			danger: true,
			disabled: true,
			disabledReason: t("bots.chats.homeStays"),
			onSelect: () => {},
		},
	];
	/** The context-menu key and Shift+F10 open a focused row's menu under it. */
	const menuKey = (path: string, title: string) => (event: KeyboardEvent<HTMLButtonElement>) => {
		const anchor = anchorFromMenuKey(event);
		if (anchor) setMenu({ anchor, path, title });
	};
	// Registry-only rows have no timestamps. Keep their newest-first order ahead of dated history.
	const chats = all
		.filter(session => !isHome(session.path))
		.reverse()
		.sort((a, b) =>
			a.modified && b.modified
				? Date.parse(b.modified) - Date.parse(a.modified)
				: Number(!!a.modified) - Number(!!b.modified),
		)
		.filter(session =>
			(sessionDisplayTitle(session, "") || t("bots.chats.untitled")).toLocaleLowerCase().includes(needle),
		);
	return (
		<div className="flex flex-col gap-2 p-4" data-bot-chats-panel={bot.id}>
			<div className="flex items-center gap-2">
				<SearchField
					className="min-w-0 flex-1"
					label={t("bots.chats.search")}
					onValueChange={setQuery}
					placeholder={t("bots.chats.search")}
					value={query}
				/>
				<Button
					data-bot-new-chat
					icon={<MessageSquarePlus />}
					onClick={() => void openBotHome(bot, undefined, true).catch(() => {})}
					size="sm"
					variant="secondary"
				>
					{t("bots.chats.new")}
				</Button>
			</div>
			{showHome && (
				<BotHomeRow
					bot={bot}
					modified={home?.modified}
					onMenu={anchor => setMenu({ anchor, path: null, title: "" })}
					secondary={status(homeTab)}
				/>
			)}
			{chats.length === 0 && !showHome ? (
				<EmptyState size="sm" title={t("bots.chats.noMatch")} />
			) : (
				chats.map(session => {
					const title = sessionDisplayTitle(session, "") || t("bots.chats.untitled");
					const tab = findSessionTab(tabs, session.path, bot.device, pathOptions);
					if (renaming?.path === session.path)
						return (
							<Input
								aria-label={t("bots.chats.rename")}
								autoFocus
								controlSize="sm"
								key={session.path}
								onBlur={() => {
									const name = renaming.name.trim();
									setRenaming(null);
									if (name) void renameSession(session.path, name).catch(toastFailure(t("rename.failed")));
								}}
								onChange={event => setRenaming({ path: session.path, name: event.target.value })}
								onKeyDown={event => {
									if (isImeKeyEvent(event)) return;
									if (event.key === "Escape") setRenaming(null);
									else if (event.key === "Enter") event.currentTarget.blur();
								}}
								value={renaming.name}
							/>
						);
					return (
						<ListRow
							actions={
								<MenuButton
									icon={<MoreHorizontal />}
									items={chatItems(session.path, title)}
									label={t("bots.chats.menu")}
									size="sm"
								/>
							}
							actionsOnHover
							buttonProps={{ onKeyDown: menuKey(session.path, title) }}
							rowProps={{
								"data-bot-chat": "side",
								onContextMenu: event => setMenu({ anchor: anchorFromEvent(event), path: session.path, title }),
							}}
							key={session.path}
							meta={session.modified && <TimeAgo className="text-(--sc-text-subtle)" iso={session.modified} />}
							onClick={() => openChat(session.path)}
							secondary={status(tab)}
							size="sm"
							title={title}
						/>
					);
				})
			)}
			{menu && (
				<ContextMenu
					ariaLabel={t("bots.chats.menu")}
					items={(menu.path === null ? homeItems() : chatItems(menu.path, menu.title)).map(each => ({
						...each,
						// Every choice closes the menu first.
						onSelect: modifiers => {
							setMenu(null);
							each.onSelect(modifiers);
						},
					}))}
					onClose={() => setMenu(null)}
					x={menu.anchor.x}
					y={menu.anchor.y}
				/>
			)}
			<ConfirmDialog
				confirmLabel={t("bots.chats.delete")}
				consequence={t("bots.chats.deleteMessage", { title: deleting?.title ?? "" })}
				onCancel={() => setDeleting(null)}
				onConfirm={() => {
					const target = deleting;
					setDeleting(null);
					if (!target) return;
					if (isHome(target.path)) {
						toast({ variant: "warning", message: t("bots.chats.homeStays") });
						return;
					}
					if (isChatBusy(target.path, bot.device)) {
						toast({ variant: "warning", message: t("bots.chats.running") });
						return;
					}
					const tab = findSessionTab(
						useTabsStore.getState().tabs,
						target.path,
						bot.device,
						sessionPathOptionsForDevice(bot.device),
					);
					const owner = nativeDeleteTargetOf(target.path, tab);
					void useTabsStore
						.getState()
						.closeDeletedSession(target.path, tab?.id, { rejectIfBusy: true })
						.then(closed => {
							if (!closed) {
								if (isChatBusy(target.path, bot.device)) {
									toast({ variant: "warning", message: t("bots.chats.running") });
								}
								return;
							}
							return deleteSession(target.path, owner);
						})
						.catch(toastFailure(t("bots.chats.deleteFailed")));
				}}
				open={deleting !== null}
				title={t("bots.chats.deleteTitle")}
			/>
		</div>
	);
}
