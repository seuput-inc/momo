/**
 * The sidebar's Bot groups section, above Bots, there while a group exists: its header folds it, "+" makes a group.
 * A row: the members' faces in one square, the group's name, and under it what all members have at hand as counts (a bot
 * row's own) with who answers now; with nothing at hand, which member waits on the person (in the room or in its own
 * chats) or the newest post. A click opens the room in a tab of the strip; the arrow unfolds the members, each the row it has
 * under Bots (its chats, its menu). A row drags to a new place and moves by its menu and Alt+↑/↓, as a bot's does; the
 * person's order is this device's own (`groupOrder`), a new group below it. A bot in a group is listed here and not under Bots. A paired computer's group stands
 * here as its bots do, with whose it is beside its name.
 */
import { DndContext } from "@dnd-kit/core";
import { SortableContext, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { ArrowDown, ArrowUp, ChevronDown, PanelRight, Pencil, Plus, Square, Trash2, UsersRound } from "lucide-react";
import { type ReactNode, type RefObject, useMemo, useState } from "react";
import type { Bot, Room } from "../../../../shared/bots";
import { useShellInput } from "../../../hooks/use-shell-mode";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { roomKey, roomUnread, toRoom } from "../../../lib/rooms";
import { sessionRun } from "../../../lib/session-run";
import { useBotsStore } from "../../../stores/bots";
import { useBotsView } from "../../../stores/bots-view";
import { useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { pageTabId, useShownPageTab } from "../../../stores/page-tabs";
import { useTabsStore } from "../../../stores/tabs";
import { BotOwner, useOfflineBotHosts } from "../../bots/BotOwner";
import { openBotDialog, toastFailure } from "../../bots/bot-launch";
import { openRoomPage } from "../../bots/bot-page";
import { keepUnshownOrder } from "../../bots/bot-view";
import { DeleteGroup } from "../../bots/rooms/DeleteGroup";
import {
	GroupFaces,
	GroupWork,
	memberChat,
	roomAnswering,
	roomAway,
	roomPreview,
	useGroupWork,
} from "../../bots/rooms/room-faces";
import { anchorFromEvent, Collapse, ContextMenu, type ContextMenuItem, IconButton, ListRow } from "../../common";
import type { SidebarBotEntry } from "./SidebarBots";
import { SidebarFoldButton } from "./SidebarFoldButton";
import { SortableProject } from "./SortableProject";
import { useLaneSort } from "./use-lane-sort";

/** The first member whose chat for the room waits on the person. */
function useAskingMember(room: Room, members: readonly Bot[]): Bot | undefined {
	const tabs = useTabsStore(s => s.tabs);
	const summaries = useHostedSessionsStore(s => s.summaries);
	return members.find(bot => {
		const { path, summary } = memberChat(room, bot, tabs, summaries);
		return path !== undefined && sessionRun(summary).ask !== undefined;
	});
}

function GroupRow({
	room,
	entries,
	member,
	onMenu,
	onMove,
	dragHandle,
	dragging,
}: {
	room: Room;
	entries: readonly SidebarBotEntry[];
	member: (bot: Bot, room: Room) => ReactNode;
	onMenu: (at: { x: number; y: number }) => void;
	/** Moves it one place; false at an end. */
	onMove: (delta: -1 | 1) => boolean;
	dragHandle: Record<string, unknown>;
	/** A drag is on, or its drop's click still to come. */
	dragging: RefObject<boolean>;
}) {
	const t = useT();
	const bots = useBotsStore(s => s.state.bots);
	const { members, answering, work } = useGroupWork(room);
	const own = members.flatMap(bot => entries.find(entry => entry.bot === bot) ?? []);
	const asking = useAskingMember(room, members) ?? own.find(entry => entry.facts.needsYou > 0)?.bot;
	const key = roomKey(room);
	const open = useBotsView(s => s.open.includes(key));
	const setOpen = useBotsView(s => s.setOpen);
	const shown = useShownPageTab() === pageTabId("room", key);
	const unread = roomUnread(room);
	const lost = useOfflineBotHosts();
	const touch = useShellInput() === "touch";
	return (
		<div data-bot-group={room.id} data-flip-key={`group:${key}`} data-room-device={room.device}>
			<div
				className={cx(
					"omp-sidebar-bot select-none",
					// A finger keeps scrolling the list over a row; a mouse or pen drags it.
					!touch && "touch-none",
					room.device !== undefined && lost.has(room.device) && "opacity-60",
				)}
				onContextMenu={event => {
					event.preventDefault();
					onMenu(anchorFromEvent(event));
				}}
				{...dragHandle}
			>
				<ListRow
					className="omp-sidebar-bot-row"
					buttonProps={{
						"data-bot-group-row": room.id,
						"data-roving-item": room.device ? `group:${room.device}:${room.id}` : `group:${room.id}`,
						tabIndex: -1,
						onKeyDown: event => {
							if ((event.shiftKey && event.key === "F10") || event.key === "ContextMenu") {
								event.preventDefault();
								const box = event.currentTarget.getBoundingClientRect();
								onMenu({ x: box.left, y: box.bottom });
							} else if (event.altKey && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
								if (onMove(event.key === "ArrowUp" ? -1 : 1)) event.preventDefault();
							} else if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
								event.preventDefault();
								setOpen(key, event.key === "ArrowRight");
							}
						},
					}}
					leading={
						<GroupFaces
							bots={members}
							mark={asking ? "needsYou" : null}
							size="var(--sc-bot-face, 28px)"
							working={answering}
						/>
					}
					onClick={() => {
						if (!dragging.current) openRoomPage(room);
					}}
					secondary={
						work.active.length > 0 || (answering.size > 0 && !asking) ? (
							<GroupWork answering={answering} members={members} work={work} />
						) : (
							<span className="block truncate">
								{asking ? t("bots.groups.needsYou", { name: asking.name }) : roomPreview(room, bots, t)}
							</span>
						)
					}
					// A member's chat on screen lights its group while the members are folded away.
					selected={shown || (!open && own.some(entry => entry.current))}
					size="sm"
					title={
						<span className="flex min-w-0 items-baseline gap-1">
							<span
								className={cx("truncate", room.device && "max-w-[70%] shrink-0", unread > 0 && "font-semibold")}
								data-bot-group-unread={unread || undefined}
							>
								{room.name}
							</span>
							{unread > 0 && <span className="sr-only">{t("bots.groups.unread", { count: unread })}</span>}
							<BotOwner device={room.device} />
						</span>
					}
					trailing={
						<IconButton
							aria-expanded={open}
							className="omp-sidebar-bot-fold relative z-(--sc-z-raised)"
							data-bot-group-fold={room.id}
							icon={<ChevronDown className={cx("transition-transform", !open && "-rotate-90")} />}
							label={t(open ? "bots.row.fold" : "bots.row.unfold", { name: room.name })}
							onClick={() => setOpen(key, !open)}
							size="inline"
							tabIndex={-1}
						/>
					}
				/>
			</div>
			<Collapse open={open}>
				<div className="space-y-px pl-3" data-bot-group-members={room.id}>
					{own.map(entry => member(entry.bot, room))}
				</div>
			</Collapse>
		</div>
	);
}

export function SidebarBotGroups({
	rooms: listed,
	filtering = false,
	entries,
	member,
}: {
	rooms: readonly Room[];
	/** A search is typed: the rows hold still. */
	filtering?: boolean;
	entries: readonly SidebarBotEntry[];
	/** A member's row, as Bots draws it. */
	member: (bot: Bot, room: Room) => ReactNode;
}) {
	const t = useT();
	const folded = useBotsView(s => s.groupsFolded);
	const setFolded = useBotsView(s => s.setGroupsFolded);
	const [menu, setMenu] = useState<{ x: number; y: number; room: Room } | null>(null);
	const [deleting, setDeleting] = useState<Room | null>(null);
	const hosts = useBotsStore(s => s.state.remote);
	const order = useBotsView(s => s.groupOrder);
	const setOrder = useBotsView(s => s.setGroupOrder);
	const rooms = useMemo(() => {
		const place = (room: Room) => {
			const at = order.indexOf(roomKey(room));
			return at < 0 ? order.length : at;
		};
		return [...listed].sort((a, b) => place(a) - place(b));
	}, [listed, order]);
	const keys = rooms.map(roomKey);
	// A group not listed now (its computer is away) keeps its place.
	const lane = useLaneSort(keys, filtering, next =>
		setOrder(keepUnshownOrder(useBotsView.getState().groupOrder, [], next)),
	);
	const items = (room: Room): ContextMenuItem[] => {
		const away = roomAway(room, hosts);
		const reason = away && t("bots.groups.away", { device: away });
		return [
			{ id: "open", label: t("bots.groups.open"), icon: PanelRight, onSelect: () => openRoomPage(room) },
			{
				id: "edit",
				label: t("bots.groups.edit"),
				icon: Pencil,
				disabled: away !== undefined,
				disabledReason: reason,
				onSelect: () => openBotDialog({ kind: "group", room: roomKey(room) }),
			},
			{
				id: "stop",
				label: t("bots.groups.stop"),
				icon: Square,
				disabled: roomAnswering(room).size === 0 || away !== undefined,
				disabledReason: reason,
				onSelect: () =>
					void useBotsStore
						.getState()
						.command({ action: "roomStop", ...toRoom(room) })
						.catch(toastFailure(t("bots.groups.stopFailed"))),
			},
			{
				id: "up",
				label: t("bots.menu.moveUp"),
				icon: ArrowUp,
				separatorBefore: true,
				disabled: filtering || keys[0] === roomKey(room),
				onSelect: () => lane.move(roomKey(room), -1),
			},
			{
				id: "down",
				label: t("bots.menu.moveDown"),
				icon: ArrowDown,
				disabled: filtering || keys.at(-1) === roomKey(room),
				onSelect: () => lane.move(roomKey(room), 1),
			},
			{
				id: "delete",
				label: t("bots.groups.delete"),
				icon: Trash2,
				disabled: away !== undefined,
				disabledReason: reason,
				danger: true,
				separatorBefore: true,
				onSelect: () => setDeleting(room),
			},
		];
	};
	return (
		<section aria-label={t("bots.groups.section")} data-bot-groups>
			<div className="omp-sidebar-head group/head flex items-center rounded-(--sc-radius-md) hover:bg-(--sc-hover)">
				<SidebarFoldButton
					className="min-w-0 flex-1 self-stretch text-(--sc-text-muted) hover:text-(--sc-text)"
					data-roving-item="bot-groups"
					folded={folded}
					icon={<UsersRound aria-hidden className="size-(--sc-icon-sm) shrink-0" />}
					onClick={() => setFolded(!folded)}
					tabIndex={-1}
				>
					{t("bots.groups.section")}
				</SidebarFoldButton>
				<IconButton
					className="mr-0.5 text-(--sc-text-subtle) hover:text-(--sc-text)"
					data-bot-group-new
					icon={<Plus />}
					label={t("bots.add.group")}
					onClick={() => openBotDialog({ kind: "group" })}
					size="sm"
					tabIndex={-1}
				/>
			</div>
			<Collapse open={!folded}>
				<div className="space-y-px" ref={lane.laneRef}>
					<DndContext {...lane.context}>
						<SortableContext items={keys} strategy={verticalListSortingStrategy}>
							{rooms.map(room => (
								<SortableProject className="" disabled={filtering} id={roomKey(room)} key={roomKey(room)}>
									{dragHandle => (
										<GroupRow
											dragging={lane.dragging}
											dragHandle={dragHandle}
											entries={entries}
											member={member}
											onMenu={at => setMenu({ ...at, room })}
											onMove={delta => !filtering && lane.move(roomKey(room), delta)}
											room={room}
										/>
									)}
								</SortableProject>
							))}
						</SortableContext>
					</DndContext>
				</div>
			</Collapse>
			{menu && (
				<ContextMenu
					ariaLabel={t("bots.groups.menuLabel", { name: menu.room.name })}
					items={items(menu.room).map(item => ({
						...item,
						onSelect: modifiers => {
							setMenu(null);
							item.onSelect(modifiers);
						},
					}))}
					onClose={() => setMenu(null)}
					x={menu.x}
					y={menu.y}
				/>
			)}
			{deleting && <DeleteGroup onClose={() => setDeleting(null)} open room={deleting} />}
		</section>
	);
}
