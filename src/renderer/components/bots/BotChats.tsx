/**
 * A bot's Chats (Orca's `BotChatsPanel.tsx`, `BotChatTreeGroup.tsx`, `BotChatRowMenu.tsx`, `BotNewChatMenuItems.tsx`;
 * FK-B14, B15): every chat of the bot, its home chat first and named so, newest after; a search over their titles;
 * New chat in its folder (with the bot's model), added beside the home chat, which stays the home chat; each row opens the chat, and its menu (the ⋯ and a right
 * click, the context-menu key or Shift+F10 alike) opens, renames or deletes it (never the home chat, which always exists and keeps its title). What a chat's
 * agents opened lists under it in the sidebar's family rows.
 */
import { House, MessageSquare, MessageSquarePlus, MoreHorizontal, Pencil, Trash2 } from "lucide-react";
import { type KeyboardEvent, useMemo, useState } from "react";
import type { Bot } from "../../../shared/bots";
import { indexBySessionPath, sameSessionPath, sessionPathOptionsForPlatform } from "../../../shared/session-path-match";
import { useSessionList } from "../../hooks/use-session-list";
import { indexBotChatTabs } from "../../lib/bot-session";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { onEscape } from "../../lib/keymap";
import { sessionDisplayTitle } from "../../lib/session-title";
import { botChatReplaced, currentBotChat, editingBotChat, useBotsStore } from "../../stores/bots";
import { useSummaryMap } from "../../stores/hosted-sessions";
import { useHostView } from "../../stores/remote";
import { useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import {
	anchorFromEvent,
	anchorFromMenuKey,
	Badge,
	Button,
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
import { isBotRowBusy, isChatBusy, useBotChatDelete } from "./use-bot-chat-delete";
import { previousChats, usePreviousChats } from "./use-previous-chats";

export function BotChats({ bot }: { bot: Bot }) {
	const t = useT();
	// A paired host's bot chats there: its chats are that host's sessions.
	const { sessions, renameSession } = useSessionList("global", bot.device);
	const tabs = useTabsStore(s => s.tabs);
	const closedTabs = useTabsStore(s => s.closedTabs);
	const [query, setQuery] = useState("");
	const [renaming, setRenaming] = useState<{
		bot: Bot;
		path: string;
		initialName: string;
		name: string;
		failedName?: string;
	} | null>(null);
	const editing = editingBotChat(bot, renaming);
	const previous = usePreviousChats();
	const platform = useHostView(bot.device)?.platform;
	const pathOptions = useMemo(() => sessionPathOptionsForPlatform(platform), [platform]);
	const history = useMemo(() => previousChats(bot, sessions, pathOptions), [bot, sessions, pathOptions]);
	const previousItems = previous.menusFor(bot, history);
	const { askDelete, deleteDialog } = useBotChatDelete();
	// The right-clicked row: a chat by its path and title, or the Home (`path: null`).
	const [menu, setMenu] = useState<{ anchor: ContextMenuAnchor; path: string | null; title: string } | null>(null);
	const homePath = botChatHome(bot);
	const isHome = (path: string) => sameSessionPath(path, homePath, pathOptions);
	const needle = query.trim().toLocaleLowerCase();
	const matches = previous.matches(history, needle);
	const showHome = t("bots.chats.home").toLocaleLowerCase().includes(needle);
	const summaries = useSummaryMap(bot.device, pathOptions);
	const { all } = botTree(bot, sessions, { tabs, closedTabs, summaries }, pathOptions);
	const home = all.find(session => isHome(session.path));
	const tabFor = indexBotChatTabs(tabs, bot, pathOptions);
	const listedPath = indexBySessionPath(bot.sessions, path => path, pathOptions);
	const homeTab = tabFor(homePath);
	const status = (tab: typeof homeTab) =>
		tab && (
			<Badge size="xs" variant={tab.status === "running" ? "accent" : "default"}>
				{t(tab.status === "running" ? "bots.chats.replying" : "bots.chats.open")}
			</Badge>
		);
	const openChat = (path: string) => void openBotChat(bot, path).catch(() => {});
	const commitRename = (via: "enter" | "blur") => {
		if (!renaming) return;
		const name = renaming.name.trim();
		if (!name || name === renaming.initialName.trim()) return setRenaming(null);
		const target = currentBotChat(renaming.bot, renaming.path, { editingPath: editing });
		if (!target || target.home) {
			if (via === "enter" || renaming.failedName !== name) {
				setRenaming({ ...renaming, failedName: name });
				toast({ variant: "error", message: t("rename.failed") });
			}
			return;
		}
		setRenaming(null);
		void renameSession(target.path, name).catch(toastFailure(t("rename.failed")));
	};
	/** One menu for a chat's ⋯ and its right click. */
	const chatItems = (path: string, title: string, busy = isChatBusy(path, bot.device)): ContextMenuItem[] => {
		// Set as home chat takes a chat the bot lists, by the path its registry holds.
		const listed = listedPath(path);
		return [
			{ id: "open", label: t("bots.chats.openChat"), icon: MessageSquare, onSelect: () => openChat(path) },
			...previousItems(path),
			...(listed
				? [
						{
							id: "set-home",
							label: t("bots.chats.setHome"),
							icon: House,
							onSelect: () => {
								const target = currentBotChat(bot, listed);
								if (!target) return toast({ variant: "error", message: t("bots.chats.setHomeFailed") });
								if (target.home) return;
								void useBotsStore
									.getState()
									.command({ action: "update", id: bot.id, home: target.path })
									.catch(toastFailure(t("bots.chats.setHomeFailed")));
							},
						},
					]
				: []),
			{
				id: "rename",
				label: t("bots.chats.rename"),
				icon: Pencil,
				onSelect: () => {
					const session = all.find(row => row.path === path);
					if (!session || botChatReplaced(bot, path))
						return toast({ variant: "error", message: t("rename.failed") });
					const initialName = sessionDisplayTitle(session, "");
					setRenaming({ bot, path, initialName, name: initialName });
				},
			},
			{
				id: "delete",
				label: t("bots.chats.delete"),
				icon: Trash2,
				danger: true,
				disabled: busy,
				disabledReason: t("bots.chats.running"),
				onSelect: () => askDelete({ bot, path, title }),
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
		...previousItems(homePath),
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
		.filter(
			session =>
				sameSessionPath(editing, session.path, pathOptions) ||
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
			{matches}
			{chats.length === 0 && !showHome && !matches.length ? (
				<EmptyState size="sm" title={t("bots.chats.noMatch")} />
			) : (
				chats.map(session => {
					const title = sessionDisplayTitle(session, "") || t("bots.chats.untitled");
					const tab = tabFor(session.path);
					if (renaming && sameSessionPath(editing, session.path, pathOptions))
						return (
							<Input
								aria-label={t("bots.chats.rename")}
								autoFocus
								controlSize="sm"
								key={renaming.path}
								onBlur={() => commitRename("blur")}
								onChange={event => setRenaming({ ...renaming, name: event.target.value })}
								onKeyDown={event => {
									if (isImeKeyEvent(event)) return;
									if (event.key === "Enter") {
										event.preventDefault();
										commitRename("enter");
									}
									onEscape(event, () => setRenaming(null));
								}}
								value={renaming.name}
							/>
						);
					return (
						<ListRow
							actions={
								<MenuButton
									icon={<MoreHorizontal />}
									items={chatItems(session.path, title, isBotRowBusy(session.path, bot.device, tab))}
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
			{previous.overlay}
			{deleteDialog}
		</div>
	);
}
