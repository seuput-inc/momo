/**
 * A bot's Chats (Orca's `BotChatsPanel.tsx`, `BotChatTreeGroup.tsx`, `BotChatRowMenu.tsx`, `BotNewChatMenuItems.tsx`;
 * FK-B14, B15): every chat of the bot, its home chat first and named so, newest after; a search over their titles;
 * New chat in its folder (with the bot's model), added beside the home chat, which stays the home chat; each row opens the chat, and its menu (the ⋯ and a right
 * click, the context-menu key or Shift+F10 alike) opens, renames or deletes it (never the home chat, which always exists and keeps its title). What a chat's
 * agents opened lists under it in the sidebar's family rows.
 */
import { House, MessageSquare, MessageSquarePlus, MoreHorizontal, Pencil, Trash2 } from "lucide-react";
import { type KeyboardEvent, useMemo, useState } from "react";
import { type Bot, toBot } from "../../../shared/bots";
import { indexBySessionPath, sameSessionPath, sessionPathOptionsForPlatform } from "../../../shared/session-path-match";
import { useRenameDraft } from "../../hooks/use-rename-draft";
import { useSessionList } from "../../hooks/use-session-list";
import { indexBotChatTabs } from "../../lib/bot-session";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { onEscape } from "../../lib/keymap";
import { sessionDisplayTitle } from "../../lib/session-title";
import { botChatSwitched, currentBotChat, editingBotChat, useBotsStore } from "../../stores/bots";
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
import { botPageKey } from "./bot-page";
import { botChatHome, botTree } from "./bot-view";
import { isBotRowBusy, isChatBusy, useBotChatDelete } from "./use-bot-chat-delete";
import { previousChats, usePreviousChats } from "./use-previous-chats";

export function BotChats({ bot }: { bot: Bot }) {
	return <ChatList key={botPageKey(bot.id, bot.device)} bot={bot} />;
}

type MenuTarget = {
	bot: Bot;
	path: string | null; // Home has no path in the menu.
	title: string;
	tabId?: string;
};

function ChatList({ bot }: { bot: Bot }) {
	const t = useT();
	// A paired host's bot chats there: its chats are that host's sessions.
	const { sessions, renameSession } = useSessionList("global", bot.device);
	const tabs = useTabsStore(s => s.tabs);
	const closedTabs = useTabsStore(s => s.closedTabs);
	const [query, setQuery] = useState("");
	const editor = useRenameDraft<{ bot: Bot; path: string }>(t("rename.failed"));
	const renaming = editor.draft?.target;
	const editing = editingBotChat(bot, renaming);
	const previous = usePreviousChats();
	const platform = useHostView(bot.device)?.platform;
	const pathOptions = useMemo(() => sessionPathOptionsForPlatform(platform), [platform]);
	const history = useMemo(() => previousChats(bot, sessions, pathOptions), [bot, sessions, pathOptions]);
	const previousItems = previous.menusFor(bot, history);
	const { askDelete, deleteDialog } = useBotChatDelete();
	const [menu, setMenu] = useState<(MenuTarget & { anchor: ContextMenuAnchor }) | null>(null);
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
	const menuTarget = (path: string | null, title: string, tab = tabFor(path)): MenuTarget => ({
		bot,
		path,
		title,
		// A tab found through an alias can still be catching up to the feed.
		tabId: sameSessionPath(tab?.sessionPath, path, pathOptions) ? tab?.id : undefined,
	});
	const showMenu = (anchor: ContextMenuAnchor, path: string | null, title: string) =>
		setMenu({ anchor, ...menuTarget(path, title) });
	const status = (tab: typeof homeTab) =>
		tab && (
			<Badge size="xs" variant={tab.status === "running" ? "accent" : "default"}>
				{t(tab.status === "running" ? "bots.chats.replying" : "bots.chats.open")}
			</Badge>
		);
	const openChat = (path: string) => void openBotChat(bot, path).catch(() => {});
	const commitRename = (via: "enter" | "blur") => {
		if (!renaming || !editor.draft) return;
		const target = currentBotChat(renaming.bot, renaming.path, { editingPath: editing });
		void editor.commit(
			editor.draft.name,
			via,
			target && !target.home ? name => renameSession(target.path, name) : undefined,
		);
	};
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
									.command({ action: "update", ...toBot(bot), home: target.path })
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
					if (!session) return toast({ variant: "error", message: t("rename.failed") });
					editor.start({ bot, path }, sessionDisplayTitle(session, ""));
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
	// A queued click can arrive after a tab switch but before either menu redraws.
	const menuItems = (target: MenuTarget, busy?: boolean): ContextMenuItem[] => {
		const { path, title, bot: displayed, tabId } = target;
		const items = path === null ? homeItems() : chatItems(path, title, busy);
		return items.map(each => ({
			...each,
			onSelect: modifiers => {
				setMenu(null);
				if (path && botChatSwitched(displayed, path, tabId)) {
					const message =
						each.id === "delete"
							? t("bots.chats.deleteFailed")
							: each.id === "set-home"
								? t("bots.chats.setHomeFailed")
								: each.id === "rename"
									? t("rename.failed")
									: null;
					if (message) toast({ variant: "error", message });
					return;
				}
				each.onSelect(modifiers);
			},
		}));
	};
	/** The context-menu key and Shift+F10 open a focused row's menu under it. */
	const menuKey = (path: string, title: string) => (event: KeyboardEvent<HTMLButtonElement>) => {
		const anchor = anchorFromMenuKey(event);
		if (anchor) showMenu(anchor, path, title);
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
					onMenu={anchor => showMenu(anchor, null, "")}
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
								onChange={event => editor.change(event.target.value)}
								onKeyDown={event => {
									if (isImeKeyEvent(event)) return;
									if (event.key === "Enter") {
										event.preventDefault();
										commitRename("enter");
									}
									onEscape(event, () => editor.close());
								}}
								readOnly={editor.draft?.saving}
								value={editor.draft?.name ?? ""}
							/>
						);
					return (
						<ListRow
							actions={
								<MenuButton
									key={JSON.stringify([tab?.id, tab?.sessionPath, listedPath(session.path)])}
									icon={<MoreHorizontal />}
									items={menuItems(
										menuTarget(session.path, title, tab),
										isBotRowBusy(session.path, bot.device, tab),
									)}
									label={t("bots.chats.menu")}
									size="sm"
								/>
							}
							actionsOnHover
							buttonProps={{ onKeyDown: menuKey(session.path, title) }}
							rowProps={{
								"data-bot-chat": "side",
								onContextMenu: event => showMenu(anchorFromEvent(event), session.path, title),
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
					items={menuItems(menu)}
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
