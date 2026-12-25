/**
 * The sidebar's Bot groups section, above Bots, there while a group exists: its header folds it, "+" makes a group.
 * A row: the members' faces, the group's name and its newest post, or who answers now, or which member waits on the
 * person (in the room or in its own chats). A click opens the room in a tab of the strip; the arrow unfolds the members, each the row it has
 * under Bots (its chats, its menu). A bot in a group is listed here and not under Bots. A paired computer's group stands
 * here as its bots do, with whose it is beside its name.
 */
import { ChevronDown, PanelRight, Pencil, Plus, Square, Trash2, UsersRound } from "lucide-react";
import { type ReactNode, useState } from "react";
import type { Bot, Room } from "../../../../shared/bots";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { roomBots, roomKey, roomUnread, toRoom } from "../../../lib/rooms";
import { sessionRun } from "../../../lib/session-run";
import { useBotsStore } from "../../../stores/bots";
import { useBotsView } from "../../../stores/bots-view";
import { useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { pageTabId, useShownPageTab } from "../../../stores/page-tabs";
import { useTabsStore } from "../../../stores/tabs";
import { BotOwner, useOfflineBotHosts } from "../../bots/BotOwner";
import { openBotDialog, toastFailure } from "../../bots/bot-launch";
import { openRoomPage } from "../../bots/bot-page";
import { DeleteGroup } from "../../bots/rooms/DeleteGroup";
import { GroupFaces, memberChat, roomAnswering, roomAway, roomPreview } from "../../bots/rooms/room-faces";
import {
	anchorFromEvent,
	Collapse,
	ContextMenu,
	type ContextMenuItem,
	IconButton,
	ListRow,
	StatusDot,
	WorkingArc,
} from "../../common";
import type { SidebarBotEntry } from "./SidebarBots";
import { SidebarFoldButton } from "./SidebarFoldButton";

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
}: {
	room: Room;
	entries: readonly SidebarBotEntry[];
	member: (bot: Bot, room: Room) => ReactNode;
	onMenu: (at: { x: number; y: number }) => void;
}) {
	const t = useT();
	const bots = useBotsStore(s => s.state.bots);
	const members = roomBots(room, bots);
	const own = members.flatMap(bot => entries.find(entry => entry.bot === bot) ?? []);
	const answering = roomAnswering(room);
	const asking = useAskingMember(room, members) ?? own.find(entry => entry.facts.needsYou > 0)?.bot;
	const key = roomKey(room);
	const open = useBotsView(s => s.open.includes(key));
	const setOpen = useBotsView(s => s.setOpen);
	const shown = useShownPageTab() === pageTabId("room", key);
	const unread = roomUnread(room);
	const lost = useOfflineBotHosts();
	const names = members.filter(bot => answering.has(bot.id)).map(bot => bot.name);
	return (
		<div data-bot-group={room.id} data-room-device={room.device}>
			<div
				className={cx(room.device !== undefined && lost.has(room.device) && "opacity-60")}
				onContextMenu={event => {
					event.preventDefault();
					onMenu(anchorFromEvent(event));
				}}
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
							} else if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
								event.preventDefault();
								setOpen(key, event.key === "ArrowRight");
							}
						},
					}}
					leading={<GroupFaces bots={members} working={answering} />}
					onClick={() => openRoomPage(room)}
					secondary={
						<span className="flex min-w-0 items-center gap-1">
							{asking ? (
								<StatusDot decorative tone="attention" />
							) : answering.size > 0 ? (
								<WorkingArc state="turn" />
							) : null}
							<span className="truncate">
								{asking
									? t("bots.groups.needsYou", { name: asking.name })
									: answering.size > 0
										? t("bots.groups.answering", { names: names.join(", ") })
										: roomPreview(room, bots, t)}
							</span>
						</span>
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
	rooms,
	entries,
	member,
}: {
	rooms: readonly Room[];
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
				<div className="space-y-px">
					{rooms.map(room => (
						<GroupRow
							entries={entries}
							key={roomKey(room)}
							member={member}
							onMenu={at => setMenu({ ...at, room })}
							room={room}
						/>
					))}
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
