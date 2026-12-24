/**
 * A bot group's room (Orca's `BotGroupChat.tsx:1-369`, `BotGroupPanelHeader.tsx:1-233`, `BotGroupTurn.tsx:1-300`,
 * `BotGroupReplyPicker.tsx:1-107`, `BotGroupApprovalDock.tsx:1-100`, `BotGroupItemsPanel.tsx:1-244`,
 * `BotGroupFaces.tsx:1-79`, MIT, re-implemented over the core's rooms; FK-B41, FK-B42, FM62). A chunk of its own, loaded
 * when a room is first shown.
 *
 * - Header: the members' faces, the group's name, who is answering (else the members), who answers a post that names
 *   nobody (a menu), the members (each opens its home chat or its settings; then Edit group), Stop while anyone answers, and Delete (its bots and their chats stay).
 * - Room: the posts, oldest first, the owner's on the right. Below them each member at work with its face, what it does
 *   (thinking, a tool by name, writing) and the text as it writes it (`room-live.ts`), each with a Stop of its own. A
 *   turn that ended without a post says why under the post that asked it.
 * - A member's approval or question is answered above the box (`RoomAsks`); a paired host's member opens its chat.
 * - Items: the members' items in one list, filtered by bot with counts (`ItemsPane`, a group's list).
 */
import { Bot as BotIcon, MoreHorizontal, Pencil, Settings2, Square, Trash2, UsersRound } from "lucide-react";
import { memo, useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { Bot, Room, RoomMessage, RoomReplyMode, RoomTurn } from "../../../../shared/bots";
import { formatClock, formatTimeAgo } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { MarkdownRenderer } from "../../../lib/markdown";
import { type SessionRun, sessionRun } from "../../../lib/session-run";
import { listedBotItems, useBotsStore } from "../../../stores/bots";
import { useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { useTabsStore } from "../../../stores/tabs";
import { toastError } from "../../../stores/toast";
import {
	Button,
	type ContextMenuItem,
	EmptyState,
	IconButton,
	JumpToLatest,
	LiveText,
	MenuButton,
	StatusDot,
	Tabs,
	WorkingArc,
} from "../../common";
import { BotAvatar } from "../BotAvatar";
import { toastFailure } from "../bot-kit";
import { openBotChat, openBotDialog, openBotHome } from "../bot-launch";
import { botPageKey, openBotPage } from "../bot-page";
import { ItemsPane } from "../items/ItemsPane";
import { DeleteGroup } from "./DeleteGroup";
import { RoomAsks } from "./RoomAsks";
import { RoomBox } from "./RoomBox";
import { GroupFaces, memberChat, roomAnswering, roomBots } from "./room-faces";
import { type LiveMember, useLiveRoom, useWatchedRoom } from "./room-live";

export type RoomTab = "room" | "items";
type Translate = ReturnType<typeof useT>;

export function BotRoom({
	room,
	tab = "room",
	onTab,
}: {
	room: Room;
	/** The view its tab of the strip keeps, and who keeps it. */
	tab?: RoomTab;
	onTab?: (tab: RoomTab) => void;
}) {
	const t = useT();
	const bots = useBotsStore(s => s.state.bots);
	const members = useMemo(() => roomBots(room, bots), [room, bots]);
	useWatchedRoom(room.id);
	const state = useBotsStore(s => s.state);
	const needsYou = members.reduce(
		(count, bot) =>
			count +
			listedBotItems(state, bot.device, bot.id).filter(item => item.status === "needs_you" && !item.stale).length,
		0,
	);
	return (
		<div className="flex h-full min-h-0 min-w-0 flex-col" data-bot-room={room.id}>
			<RoomHeader members={members} room={room} />
			<Tabs
				activeId={tab}
				ariaLabel={room.name}
				className="px-4 pt-2"
				onChange={id => onTab?.(id as RoomTab)}
				tabs={[
					{ id: "room", label: t("bots.groups.tab.room") },
					{ id: "items", label: t("bots.pane.items"), badge: needsYou > 0 ? needsYou : undefined },
				]}
				variant="underline"
			/>
			<div className="flex min-h-0 flex-1 flex-col" role="tabpanel">
				{tab === "room" ? (
					<RoomChat members={members} room={room} />
				) : (
					<ItemsPane bots={members} group owner={room.id} />
				)}
			</div>
		</div>
	);
}

/** Stops every answer still open, or one member's. */
function stopRoom(room: Room, t: Translate, bot?: string) {
	void useBotsStore
		.getState()
		.command({ action: "roomStop", id: room.id, bot })
		.catch(toastFailure(t("bots.groups.stopFailed")));
}

function RoomHeader({ room, members }: { room: Room; members: readonly Bot[] }) {
	const t = useT();
	const command = useBotsStore(s => s.command);
	const [deleting, setDeleting] = useState(false);
	const answering = roomAnswering(room);
	const working = members.filter(bot => answering.has(bot.id));
	const setMode = (replyMode: RoomReplyMode) =>
		void command({ action: "roomUpdate", id: room.id, replyMode }).catch(toastFailure(t("bots.groups.updateFailed")));
	const modes: RoomReplyMode[] = [...members.map(bot => `bot:${bot.id}` as const), "all", "mentions"];
	const edit = () => openBotDialog({ kind: "group", room: room.id });
	const menu: ContextMenuItem[] = [
		{
			id: "delete",
			label: t("bots.groups.delete"),
			icon: Trash2,
			danger: true,
			onSelect: () => setDeleting(true),
		},
	];
	return (
		<header className="flex items-center gap-3 px-4 pt-4" data-bot-room-header>
			<GroupFaces bots={members} size={28} working={answering} />
			<div className="flex min-w-0 flex-1 flex-col">
				<h2 className="truncate text-sc-md font-semibold">{room.name}</h2>
				<p aria-live="polite" className="truncate text-sc-xs text-(--sc-text-muted)" data-bot-room-activity>
					{working.length > 0
						? t("bots.groups.answering", { names: working.map(bot => bot.name).join(", ") })
						: members.map(bot => bot.name).join(", ")}
				</p>
			</div>
			<div className="flex shrink-0 items-center gap-1">
				{answering.size > 0 && (
					<IconButton
						data-bot-room-stop
						icon={<Square />}
						label={t("bots.groups.stop")}
						onClick={() => stopRoom(room, t)}
						size="sm"
						tone="danger"
					/>
				)}
				<MenuButton
					items={modes.map(mode => ({
						id: mode.startsWith("bot:") ? `mode-${mode.slice(4)}` : `mode-${mode}`,
						label: replyModeName(mode, members, t),
						checked: room.replyMode === mode,
						separatorBefore: mode === "all",
						onSelect: () => setMode(mode),
					}))}
					label={t("bots.groups.replies.label")}
					size="sm"
					variant="secondary"
				>
					<span className="max-w-24 truncate sm:max-w-40">{replyModeName(room.replyMode, members, t)}</span>
				</MenuButton>
				<MenuButton
					icon={<UsersRound />}
					items={[
						...members.map(bot => ({
							id: `member-${botPageKey(bot.id, bot.device)}`,
							label: bot.name,
							description: bot.specialty,
							icon: BotIcon,
							onSelect: () => void openBotHome(bot).catch(() => {}),
						})),
						...members.map((bot, index) => ({
							id: `settings-${botPageKey(bot.id, bot.device)}`,
							label: t("bots.groups.memberSettings", { name: bot.name }),
							icon: Settings2,
							separatorBefore: index === 0,
							onSelect: () => openBotPage(bot.id, "settings", bot.device),
						})),
						{ id: "edit", label: t("bots.groups.edit"), icon: Pencil, separatorBefore: true, onSelect: edit },
					]}
					label={t("bots.groups.members")}
					size="sm"
				/>
				<MenuButton icon={<MoreHorizontal />} items={menu} label={t("bots.groups.menu")} size="sm" />
			</div>
			<DeleteGroup onClose={() => setDeleting(false)} open={deleting} room={room} />
		</header>
	);
}

function replyModeName(mode: RoomReplyMode, members: readonly Bot[], t: Translate) {
	if (mode === "all") return t("bots.groups.replies.all");
	const bot = members.find(member => `bot:${member.id}` === mode);
	return bot ? t("bots.groups.replies.bot", { name: bot.name }) : t("bots.groups.replies.mentions");
}

/** How close to its end the room counts as read to the end, and keeps itself there as text grows. */
const END_PX = 48;

function RoomChat({ room, members }: { room: Room; members: readonly Bot[] }) {
	const t = useT();
	const command = useBotsStore(s => s.command);
	const tabs = useTabsStore(s => s.tabs);
	const summaries = useHostedSessionsStore(s => s.summaries);
	const live = useLiveRoom(room.id);
	const [sending, setSending] = useState<{ id: string; text: string } | null>(null);
	const scroller = useRef<HTMLDivElement>(null);
	const [atEnd, setAtEnd] = useState(true);
	const runs = members.map(bot => {
		const { path, tab, summary } = memberChat(room, bot, tabs, summaries);
		const run: SessionRun | null = path ? sessionRun(summary, tab?.unreadDone) : null;
		return { bot, path, tab, run };
	});
	const asking = runs.filter(({ run }) => run?.ask);
	const here = asking.flatMap(({ bot, tab }) => (tab && !bot.device ? [{ bot, tabId: tab.id }] : []));
	const away = asking.filter(({ bot, tab }) => !tab || bot.device);
	// One row for a member, however many posts asked it.
	const open = new Map<string, RoomTurn>();
	for (const message of room.messages)
		for (const turn of message.turns) if (turn.state === "asked") open.set(turn.bot, turn);
	const written = [...open.keys()].map(bot => live[bot]?.text.length ?? 0).join();
	const toEnd = useCallback(() => {
		const box = scroller.current;
		if (box) box.scrollTop = box.scrollHeight;
	}, []);
	// biome-ignore lint/correctness/useExhaustiveDependencies: each of these grows the room
	useLayoutEffect(() => {
		if (atEnd) toEnd();
	}, [room.lastSeq, open.size, written, sending, asking.length, atEnd, toEnd]);
	const post = async (words: string) => {
		const messageId = crypto.randomUUID();
		setAtEnd(true);
		setSending({ id: messageId, text: words });
		try {
			await command({ action: "roomPost", id: room.id, text: words, messageId });
			return true;
		} catch (error) {
			toastError({ title: t("bots.groups.postFailed"), error });
			return false;
		} finally {
			setSending(null);
		}
	};
	const pending = sending && !room.messages.some(message => message.id === sending.id) ? sending : null;
	return (
		<div className="flex min-h-0 flex-1 flex-col">
			<div className="relative flex min-h-0 flex-1 flex-col">
				<div
					className="min-h-0 flex-1 overflow-y-auto px-4 py-3"
					data-bot-room-messages
					onScroll={event => {
						const box = event.currentTarget;
						setAtEnd(box.scrollHeight - box.scrollTop - box.clientHeight < END_PX);
					}}
					ref={scroller}
				>
					{room.messages.length === 0 && !pending ? (
						<EmptyState icon={<UsersRound />} size="sm" title={t("bots.groups.emptyTitle")} />
					) : (
						<div className="mx-auto flex max-w-3xl flex-col gap-4" role="log">
							{room.messages.map(message => (
								<RoomPost key={message.id} members={members} message={message} />
							))}
							{pending && <OwnerPost pending text={pending.text} />}
							{[...open.values()].map(turn => (
								<RoomWorking
									bot={members.find(member => member.id === turn.bot)}
									key={turn.bot}
									live={live[turn.bot]}
									onStop={() => stopRoom(room, t, turn.bot)}
									run={runs.find(({ bot }) => bot.id === turn.bot)?.run ?? null}
									turn={turn}
								/>
							))}
						</div>
					)}
				</div>
				<JumpToLatest
					className="bottom-3"
					onClick={() => {
						setAtEnd(true);
						toEnd();
					}}
					pinned={atEnd}
				/>
			</div>
			<RoomAsks asks={here} roomId={room.id} />
			{away.map(({ bot, path, run }) => (
				<div className="flex items-center gap-2 border-t border-(--sc-line) px-4 py-2 text-sc-sm" key={bot.id}>
					<StatusDot decorative tone="attention" />
					<BotAvatar bot={bot} size={18} />
					<span className="min-w-0 flex-1 truncate">
						{run?.ask === "approval"
							? t("bots.groups.needsApproval", { name: bot.name })
							: t("bots.groups.needsAnswer", { name: bot.name })}
					</span>
					{/* The chat that asks, whichever window runs it. A paired host's member is asked in its home chat there. */}
					<Button
						onClick={() => void openBotChat(bot, bot.device ? null : (path ?? null)).catch(() => {})}
						size="sm"
						variant="secondary"
					>
						{t("bots.needs.open")}
					</Button>
				</div>
			))}
			<RoomBox members={members} onPost={post} room={room} />
		</div>
	);
}

function OwnerPost({ text, pending = false, at }: { text: string; pending?: boolean; at?: string }) {
	const t = useT();
	return (
		<div
			className={`ml-auto max-w-[85%] omp-user-bubble rounded-(--sc-radius-lg) px-3 text-sc-sm ${pending ? "opacity-60" : ""}`}
			data-bot-room-sending={pending || undefined}
			title={at ? formatClock(at) : undefined}
		>
			<span className="sr-only">{t("bots.items.activity.you")}</span>
			<MarkdownRenderer content={text} userText />
		</div>
	);
}

const TURN_KEY = { stopped: "stopped", failed: "failed", passed: "passed" } as const;

/** One post. Rooms keep up to 200 and re-render as members write: a post is drawn again only when it changed. */
const RoomPost = memo(
	function RoomPost({ message, members }: { message: RoomMessage; members: readonly Bot[] }) {
		const t = useT();
		const bot = members.find(member => member.id === message.author);
		const name = (turn: RoomTurn) => members.find(member => member.id === turn.bot)?.name ?? turn.name;
		const quiet = message.turns.filter(turn => turn.state in TURN_KEY);
		const owner = message.author === "owner";
		return (
			<article
				className="flex flex-col gap-1.5"
				data-bot-room-author={owner ? "owner" : "bot"}
				data-bot-room-post={message.seq}
			>
				{owner ? (
					<OwnerPost at={message.at} text={message.text} />
				) : (
					<div className="flex gap-2.5">
						{bot ? (
							<BotAvatar bot={bot} className="mt-0.5" size={24} />
						) : (
							<span
								aria-hidden
								className="mt-0.5 block size-6 shrink-0 rounded-full border border-(--sc-line)"
							/>
						)}
						<div className="min-w-0 flex-1">
							<p className="flex items-baseline gap-1.5 text-sc-sm">
								<span className="min-w-0 truncate font-semibold">{bot?.name ?? message.name}</span>
								<span className="shrink-0 text-sc-xs text-(--sc-text-subtle)" title={formatClock(message.at)}>
									{formatTimeAgo(message.at)}
								</span>
							</p>
							<div className="text-sc-sm">
								<MarkdownRenderer content={message.text} />
							</div>
						</div>
					</div>
				)}
				{quiet.length > 0 && (
					<ul
						className={`flex flex-wrap gap-x-3 gap-y-0.5 text-sc-xs text-(--sc-text-muted) ${owner ? "justify-end" : "pl-8.5"}`}
						data-bot-room-turns
					>
						{quiet.map(turn => (
							<li data-bot-room-turn={turn.state} key={turn.bot}>
								<span className="font-medium">{name(turn)}</span>{" "}
								<span className={turn.state === "failed" ? "text-(--sc-danger)" : undefined}>
									{turn.error ?? t(`bots.groups.turn.${TURN_KEY[turn.state as keyof typeof TURN_KEY]}`)}
								</span>
							</li>
						))}
					</ul>
				)}
			</article>
		);
	},
	(before, after) =>
		before.members === after.members && JSON.stringify(before.message) === JSON.stringify(after.message),
);

/** A member still answering: its face, what it does, the words so far and its own Stop. */
function RoomWorking({
	turn,
	bot,
	live,
	run,
	onStop,
}: {
	turn: RoomTurn;
	bot: Bot | undefined;
	live: LiveMember | undefined;
	run: SessionRun | null;
	onStop: () => void;
}) {
	const t = useT();
	const name = bot?.name ?? turn.name;
	const doing = run?.ask
		? t("bots.groups.live.waiting")
		: live?.phase === "tool"
			? t("bots.groups.live.tool", { tool: live.tool ?? "" })
			: live?.phase === "writing"
				? t("bots.groups.live.writing")
				: live || run?.running
					? t("bots.groups.live.thinking")
					: t("bots.groups.live.asked");
	return (
		<article className="flex gap-2.5" data-bot-room-live={turn.bot} data-phase={live?.phase}>
			{bot && (
				<BotAvatar bot={bot} className="mt-0.5" mark={run?.ask ? "needsYou" : null} size={24} working={!run?.ask} />
			)}
			<div className="min-w-0 flex-1">
				<div className="flex items-center gap-1.5 text-sc-sm">
					<span className="min-w-0 truncate font-semibold">{name}</span>
					{!run?.ask && <WorkingArc state="turn" />}
					<span className="min-w-0 truncate text-sc-xs text-(--sc-text-muted)" data-bot-room-doing>
						<LiveText state={live && !run?.ask ? "turn" : null} text={doing} />
					</span>
					<IconButton
						className="ml-auto"
						icon={<Square />}
						label={t("bots.groups.stopOne", { name })}
						onClick={onStop}
						size="sm"
					/>
				</div>
				{live?.text && (
					<div className="text-sc-sm">
						<MarkdownRenderer content={live.text} streaming />
					</div>
				)}
			</div>
		</article>
	);
}
