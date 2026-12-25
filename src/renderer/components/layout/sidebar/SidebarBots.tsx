/**
 * The sidebar's Bots section above the projects (Orca's `SidebarBotsSection.tsx:174-385`; the owner's decision of
 * 25 Nov 2026): one header like the Chats section's (fold, the folded bots' faces, collapse all, options, "+"), then
 * one row per bot, each unfolding to its chats (the session rows the list draws for the bot's folder, so a chat keeps
 * its status, menu and family). Mounted only while the bots feature is available (`useBotsAvailable`), pinned atop the
 * lists as Orca's `SidebarBotsSplit.tsx` pins it (without its resizable split). There is no page of bots (the owner's
 * call, 25 Dec 2026): each bot's items, chats and settings are a tab of the strip its row's menu opens.
 *
 * - "+" (Orca's :247-297): New bot, Browse templates, Import from another app, New group. Share by link is Orca
 *   Cloud's, so it is not here. The bot groups stand above the bots (`SidebarBotGroups`),
 *   each with its members under it: only a bot in no group is listed here. A search lists every bot it finds.
 * - Options (`BotSidebarOptionsMenu.tsx:16-90`): Sort by Manual, Agent activity, Recent or Name; Hide paused bots.
 * - A row: face and exception mark on the left, name and paired host above the open work counts, one line when idle.
 *   The fold is a separate control at the end of the row. A click on the bot opens its
 *   home chat; its menu renames it in place, opens its items or settings in a tab, pauses it, copies its folder, moves it in the
 *   person's order (Alt+↑/↓ too) and deletes it. Hovering it shows its details (`BotHoverCard`).
 * - A bot row drags to a new place (pointer, armed after a short move so a click still opens it, as a project does);
 *   the drop switches the sort to Manual and keeps the person's order, keyed by `botOrderKey` so a paired host's bot
 *   and one here never trade places by a shared id; a bot hidden at the time keeps its place. The drop's click does not
 *   open the bot, and the row neither selects text nor scrolls under a mouse while dragged. Other orders glide
 *   (`useSidebarListMotion`).
 * - The sidebar's search finds bots by name and purpose, and a bot whose chats match (FK-B09).
 * - With no bots, the header still opens the creation menu.
 */
import { closestCenter, DndContext, type DragEndEvent, PointerSensor, useSensor, useSensors } from "@dnd-kit/core";
import { SortableContext, verticalListSortingStrategy } from "@dnd-kit/sortable";
import {
	ArrowDown,
	ArrowUp,
	Bot as BotIcon,
	BotMessageSquare,
	ChevronDown,
	ChevronsDownUp,
	ChevronsUpDown,
	Copy,
	Download,
	LayoutTemplate,
	PanelRight,
	Pause,
	Pencil,
	Play,
	Plus,
	Settings2,
	SlidersHorizontal,
	Trash2,
	UsersRound,
} from "lucide-react";
import { Fragment, type ReactNode, useId, useMemo, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Bot, Room } from "../../../../shared/bots";
import { useShellInput } from "../../../hooks/use-shell-mode";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { holdsBot, roomKey, toRoom } from "../../../lib/rooms";
import { listedBotItems, useBotsStore } from "../../../stores/bots";
import { useBotsView } from "../../../stores/bots-view";
import { pageTabId, useShownPageTab } from "../../../stores/page-tabs";
import { toast, toastError } from "../../../stores/toast";
import { BotAvatar, type BotMark } from "../../bots/BotAvatar";
import { BotHoverCard } from "../../bots/BotHoverCard";
import { BotLineText, botLineText } from "../../bots/BotLineText";
import { BotOwner, useOfflineBotHosts } from "../../bots/BotOwner";
import { openBotDialog, openBotHome, toastFailure } from "../../bots/bot-launch";
import { botPageKey, openBotPage } from "../../bots/bot-page";
import { botChatsPlace, memberChatsKey } from "../../bots/bot-projection";
import {
	type BotFacts,
	botOrderKey,
	botWorkCounts,
	foldedFaces,
	keepUnshownOrder,
	reorderBots,
	sortBots,
} from "../../bots/bot-view";
import { ItemStatusIcon, reviewName, statusName } from "../../bots/items/ItemStatusIcon";
import { roomAway } from "../../bots/rooms/room-faces";
import {
	anchorFromEvent,
	Button,
	Collapse,
	ContextMenu,
	type ContextMenuItem,
	HoverCard,
	IconButton,
	Input,
	ListRow,
	type ListRowProps,
	MenuButton,
	WorkingArc,
} from "../../common";
import { SidebarBotGroups } from "./SidebarBotGroups";
import { SidebarFoldButton } from "./SidebarFoldButton";
import { SortableProject } from "./SortableProject";
import { useSidebarListMotion } from "./use-sidebar-list-motion";

const NO_ROOMS: Room[] = [];
const WORK_ORDER = ["needs_you", "review", "working", "waiting", "planned"] as const;

export interface SidebarBotEntry {
	bot: Bot;
	facts: BotFacts;
	/** Its chats' rows as the list draws them. */
	chats: ReactNode;
	chatCount: number;
	/** The bot row represents the shown chat instead of a visible session row. */
	current: boolean;
}

/** The exception its face marks (S7): needs the person, failed, paused. */
export function botMark(bot: Bot, facts: BotFacts | undefined): BotMark {
	if (bot.paused) return "paused";
	if ((facts?.needsYou ?? 0) > 0) return "needsYou";
	if (facts?.failed) return "failed";
	return null;
}

function BotRow({
	entry,
	buttonProps,
	...controls
}: { entry: SidebarBotEntry } & Pick<ListRowProps, "buttonProps" | "onClick" | "trailing">) {
	const t = useT();
	const { bot, facts: fact } = entry;
	const stateId = useId();
	const state =
		fact.line.kind === "paused" || fact.line.kind === "failed" ? botLineText(fact.line, bot, t) : undefined;
	// ItemFeed replaces individual slots in place. Keep this bot's snapshot between unrelated sidebar updates.
	const items = useBotsStore(useShallow(s => listedBotItems(s.state, bot.device, bot.id).slice()));
	const { counts, reviewOnly } = useMemo(() => botWorkCounts(items, bot.workers), [items, bot.workers]);
	const active = WORK_ORDER.filter(status => counts[status] > 0);
	// One review glyph, with the two kinds of work distinguished in the description.
	const label = active
		.flatMap(status => {
			if (status !== "review") return `${statusName(status, t)} ${counts[status]}`;
			const merge = counts.review - reviewOnly;
			const labels = [];
			if (merge) labels.push(`${reviewName(true, t)} ${merge}`);
			if (reviewOnly) labels.push(`${reviewName(false, t)} ${reviewOnly}`);
			return labels;
		})
		.join(" · ");
	// A chat can be working or asking for approval without a corresponding item.
	const chat = fact.line.kind === "waiting" || fact.line.kind === "working";
	const arc = fact.working && !counts.working;
	const secondary = active.length ? (
		<span className="omp-sidebar-bot-counts" role="img" aria-label={label} title={label}>
			{active.map(status => (
				<span key={status} className="inline-flex items-center">
					<ItemStatusIcon status={status} live={status === "working" && fact.working} />
					{counts[status]}
				</span>
			))}
			{arc && <WorkingArc state="turn" />}
		</span>
	) : chat || arc ? (
		<span className="flex min-w-0 items-center gap-1 leading-[1.333333]">
			{arc && <WorkingArc state="turn" />}
			{chat && <BotLineText bot={bot} line={fact.line} />}
		</span>
	) : undefined;

	// The bot's own tab on screen selects its row, as its home chat does.
	const shown = useShownPageTab() === pageTabId("bot", botPageKey(bot.id, bot.device)) || entry.current;
	return (
		<ListRow
			{...controls}
			buttonProps={{ ...buttonProps, "aria-describedby": state ? stateId : undefined }}
			className="omp-sidebar-bot-row"
			leading={
				<>
					<BotAvatar bot={bot} mark={botMark(bot, fact)} size="var(--sc-bot-face, 28px)" working={fact.working} />
					{state && (
						<span hidden id={stateId}>
							{state}
						</span>
					)}
				</>
			}
			rowProps={{ "data-active": shown, "data-current": shown || undefined }}
			secondary={secondary}
			titleText={label || undefined}
			selected={shown}
			size="sm"
			title={
				bot.device ? (
					<span className="flex min-w-0 items-baseline gap-1">
						<span className={cx("max-w-[70%] shrink-0 truncate", fact.unread && "font-semibold")}>
							{bot.name}
						</span>
						<BotOwner device={bot.device} />
					</span>
				) : (
					<span className={cx(fact.unread && "font-semibold")}>{bot.name}</span>
				)
			}
		/>
	);
}

export function SidebarBots({
	entries,
	filtering,
	query = "",
}: {
	entries: readonly SidebarBotEntry[];
	filtering: boolean;
	query?: string;
}) {
	const t = useT();
	const view = useBotsView();
	const command = useBotsStore(s => s.command);
	const allBots = useBotsStore(s => s.state.bots);
	const total = allBots.length;
	// Before this computer's bots are read, none listed says nothing.
	const live = useBotsStore(s => s.live);
	const rooms = useBotsStore(s => s.state.rooms ?? NO_ROOMS);
	// A paired host's bot whose host stays offline reads greyed (its owner label says "offline").
	const lost = useOfflineBotHosts();
	const touch = useShellInput() === "touch";
	const [renaming, setRenaming] = useState<string | null>(null);
	const [draft, setDraft] = useState("");
	const [menu, setMenu] = useState<{ x: number; y: number; bot: Bot; room?: Room } | null>(null);
	const facts = new Map(entries.map(entry => [botPageKey(entry.bot.id, entry.bot.device), entry.facts]));
	const byBot = new Map(entries.map(entry => [entry.bot, entry]));
	const solo = filtering ? entries : entries.filter(entry => !rooms.some(room => holdsBot(room, entry.bot)));
	const words = query.toLocaleLowerCase();
	const shownRooms = filtering
		? rooms.filter(
				room => room.name.toLocaleLowerCase().includes(words) || entries.some(entry => holdsBot(room, entry.bot)),
			)
		: rooms;
	const sorted = sortBots(
		solo.map(entry => entry.bot),
		filtering ? "smart" : view.sort,
		view.order,
		facts,
		view.hidePaused && !filtering,
	);
	const folded = view.folded && !filtering;
	const place = (bot: Bot) => botChatsPlace(bot, { ...view, folded: false, groupsFolded: false, rooms });
	const allOpen = sorted.length > 0 && sorted.every(bot => view.open.includes(bot.id));
	const needsYou = solo.reduce((sum, entry) => sum + entry.facts.needsYou, 0);

	const laneRef = useRef<HTMLDivElement>(null);
	const dropped = useSidebarListMotion(laneRef, sorted.map(botOrderKey), filtering);
	const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 6 } }));
	// A bot hidden now (paused, or its host not listed) keeps its place in the person's order.
	const keep = (next: string[] | null) => {
		if (!next) return false;
		view.setSort("manual");
		view.setOrder(keepUnshownOrder(useBotsView.getState().order, sorted, next));
		return true;
	};
	// The click a drop ends with lands on the row it moved: it must not open that bot's chat.
	const dragging = useRef(false);
	const settle = () => setTimeout(() => (dragging.current = false), 0);
	const moveBot = (bot: Bot, delta: -1 | 1) => {
		const over = sorted[sorted.indexOf(bot) + delta];
		return over !== undefined && keep(reorderBots(sorted, botOrderKey(bot), botOrderKey(over)));
	};
	const onDragEnd = ({ active, over }: DragEndEvent) => {
		settle();
		if (!over) return;
		const next = reorderBots(sorted, String(active.id), String(over.id));
		// dnd-kit's own transform already eased the dragged row into place: that commit plays no glide.
		if (next) dropped();
		keep(next);
	};
	const rename = (bot: Bot) => {
		const name = draft.trim();
		setRenaming(null);
		if (!name || name === bot.name) return;
		void command({ action: "update", id: bot.id, name }).catch((error: unknown) =>
			toastError({ title: t("bots.rename.failed"), error }),
		);
	};
	const setPaused = (bot: Bot, paused: boolean) =>
		void command({ action: "update", id: bot.id, paused }).catch((error: unknown) =>
			toastError({ title: t("bots.pause.failed"), error }),
		);
	const hosts = useBotsStore(s => s.state.remote);
	// Two computers can each have a group of the same name.
	const groupName = ({ name, device }: Room) => {
		const host = device && hosts?.find(known => known.device === device)?.name;
		return host ? `${name} (${host})` : name;
	};
	const setMembers = (room: Room, bots: string[]) =>
		void command({ action: "roomUpdate", ...toRoom(room), bots }).catch(toastFailure(t("bots.groups.updateFailed")));
	const groupItems = (bot: Bot, room?: Room): ContextMenuItem[] =>
		room
			? [
					{
						id: "leave",
						label: t("bots.groups.leave", { name: groupName(room) }),
						icon: UsersRound,
						separatorBefore: true,
						disabled: room.members.length === 1 || roomAway(room, hosts) !== undefined,
						onSelect: () =>
							setMembers(
								room,
								room.members.filter(id => id !== bot.id),
							),
					},
				]
			: rooms
					.filter(entry => !holdsBot(entry, bot))
					.map((entry, index) => ({
						id: `join-${roomKey(entry)}`,
						label: t("bots.groups.join", { name: groupName(entry) }),
						disabled: roomAway(entry, hosts) !== undefined,
						icon: UsersRound,
						separatorBefore: index === 0,
						onSelect: () => setMembers(entry, [...entry.members, bot.id]),
					}));
	const menuItems = (bot: Bot, room?: Room): ContextMenuItem[] => {
		const at = room ? -1 : sorted.indexOf(bot);
		return [
			{
				id: "rename",
				label: t("bots.menu.rename"),
				icon: Pencil,
				onSelect: () => {
					setDraft(bot.name);
					setRenaming(bot.id);
				},
			},
			{
				id: "page",
				label: t("bots.menu.page"),
				icon: PanelRight,
				onSelect: () => openBotPage(bot.id, "items", bot.device),
			},
			{
				id: "new",
				label: t("bots.add.new"),
				icon: Plus,
				onSelect: () => openBotDialog({ kind: "new", draft: { device: bot.device } }),
			},
			{
				id: "settings",
				label: t("bots.menu.settings"),
				icon: Settings2,
				onSelect: () => openBotPage(bot.id, "settings", bot.device),
			},
			bot.paused
				? { id: "resume", label: t("bots.menu.resume"), icon: Play, onSelect: () => setPaused(bot, false) }
				: { id: "pause", label: t("bots.menu.pause"), icon: Pause, onSelect: () => setPaused(bot, true) },
			...groupItems(bot, room),
			{
				id: "copy",
				label: t("bots.menu.copyPath"),
				icon: Copy,
				separatorBefore: true,
				onSelect: () =>
					void navigator.clipboard
						.writeText(bot.folder)
						.then(() => toast({ variant: "success", message: t("bots.menu.pathCopied") }))
						.catch(() => {}),
			},
			{
				id: "up",
				label: t("bots.menu.moveUp"),
				icon: ArrowUp,
				disabled: filtering || at <= 0,
				onSelect: () => moveBot(bot, -1),
			},
			{
				id: "down",
				label: t("bots.menu.moveDown"),
				icon: ArrowDown,
				disabled: filtering || at < 0 || at >= sorted.length - 1,
				onSelect: () => moveBot(bot, 1),
			},
			{
				id: "delete",
				label: t("bots.menu.delete"),
				icon: Trash2,
				danger: true,
				separatorBefore: true,
				onSelect: () => openBotDialog({ kind: "delete", bot }),
			},
		];
	};

	const header = (
		<div
			className="omp-sidebar-head group/head flex items-center rounded-(--sc-radius-md) hover:bg-(--sc-hover)"
			data-flip-key="bots"
		>
			{/* Stretched to the header's height, which a touch screen sets as a minimum (mobile.css). */}
			<SidebarFoldButton
				aria-label={t("bots.section.fold", { total, needsYou })}
				className={cx("self-stretch text-(--sc-text-muted) hover:text-(--sc-text)", folded && "flex-none!")}
				data-roving-item="bots"
				data-sidebar-bots-toggle
				folded={folded}
				icon={<BotMessageSquare aria-hidden className="size-(--sc-icon-sm) shrink-0" />}
				onClick={() => view.setFolded(!folded)}
				tabIndex={-1}
			>
				{t("destination.bots")}
			</SidebarFoldButton>
			{folded && (
				<span className="flex min-w-0 flex-1 items-center gap-0.5 overflow-hidden" data-bot-faces>
					{foldedFaces(sorted, facts)
						.slice(0, 6)
						.map(bot => (
							<IconButton
								label={t("bots.banner.home", { name: bot.name })}
								data-roving-item={`face:${botPageKey(bot.id, bot.device)}`}
								tabIndex={-1}
								size="sm"
								onClick={() => openBotHome(bot)}
								key={botPageKey(bot.id, bot.device)}
								icon={
									<BotAvatar
										bot={bot}
										mark={botMark(bot, facts.get(botPageKey(bot.id, bot.device)))}
										size={16}
										working={facts.get(botPageKey(bot.id, bot.device))?.working}
									/>
								}
							/>
						))}
				</span>
			)}
			{!folded && sorted.length > 1 && (
				<IconButton
					className="text-(--sc-text-subtle) hover:text-(--sc-text)"
					data-bots-collapse-all
					icon={allOpen ? <ChevronsDownUp /> : <ChevronsUpDown />}
					label={allOpen ? t("bots.section.collapseAll") : t("bots.section.expandAll")}
					onClick={() =>
						view.setAllOpen(
							sorted.map(bot => bot.id),
							!allOpen,
						)
					}
					size="sm"
					tabIndex={-1}
				/>
			)}
			{!folded && total > 0 && (
				<MenuButton
					className="text-(--sc-text-subtle) hover:text-(--sc-text)"
					icon={<SlidersHorizontal />}
					items={[
						...(["manual", "smart", "recent", "name"] as const).map(
							(sort): ContextMenuItem => ({
								id: `sort-${sort}`,
								label: t(`bots.options.sort.${sort}`),
								description:
									sort === "manual" || sort === "smart" ? t(`bots.options.sort.${sort}Hint`) : undefined,
								checked: view.sort === sort,
								onSelect: () => view.setSort(sort),
							}),
						),
						{
							id: "hide-paused",
							label: t("bots.options.hidePaused"),
							icon: Pause,
							checked: view.hidePaused,
							separatorBefore: true,
							onSelect: () => view.setHidePaused(!view.hidePaused),
						},
					]}
					label={view.hidePaused ? t("bots.options.labelFiltered", { count: 1 }) : t("bots.options.label")}
					size="sm"
				/>
			)}
			<MenuButton
				className="mr-0.5 text-(--sc-text-subtle) hover:text-(--sc-text)"
				icon={<Plus />}
				items={[
					{ id: "new", label: t("bots.add.new"), icon: BotIcon, onSelect: () => openBotDialog({ kind: "new" }) },
					{
						id: "templates",
						label: t("bots.add.templates"),
						icon: LayoutTemplate,
						onSelect: () => openBotDialog({ kind: "templates" }),
					},
					{
						id: "import",
						label: t("bots.add.import"),
						icon: Download,
						onSelect: () => openBotDialog({ kind: "import" }),
					},
					{
						id: "group",
						label: t("bots.add.group"),
						icon: UsersRound,
						separatorBefore: true,
						disabled: total === 0,
						disabledReason: t("bots.groups.needBots"),
						onSelect: () => openBotDialog({ kind: "group" }),
					},
				]}
				label={t("bots.add.label")}
				size="sm"
			/>
		</div>
	);

	const row = (bot: Bot, room?: Room) => {
		const entry = byBot.get(bot);
		if (!entry) return null;
		// One place holds its chats and their workers: a filter lists the bot under Bots too, and draws them there.
		const open = filtering ? !room : place(bot) === (room ? memberChatsKey(room, bot) : bot.id);
		const setOpen = (next: boolean) => (room ? view.setMemberOpen(room, bot, next) : view.setOpen(bot.id, next));
		const holds = entry.chatCount > 0 && !(filtering && room);
		const fact = entry.facts;
		const own = bot.device ? `bot:${bot.device}:${bot.id}` : `bot:${bot.id}`;
		const key = room ? `${roomKey(room)}:${own}` : own;
		if (renaming === bot.id)
			return (
				<div className="px-1 py-0.5" key={key}>
					<Input
						aria-label={t("bots.rename.label", { name: bot.name })}
						autoFocus
						controlSize="sm"
						maxLength={80}
						onBlur={() => rename(bot)}
						onChange={event => setDraft(event.target.value)}
						onFocus={event => event.currentTarget.select()}
						onKeyDown={event => {
							if (isImeKeyEvent(event)) return;
							if (event.key === "Enter") {
								event.preventDefault();
								rename(bot);
							} else if (event.key === "Escape") {
								event.preventDefault();
								setRenaming(null);
							}
						}}
						value={draft}
					/>
				</div>
			);
		const offline = bot.device !== undefined && lost.has(bot.device);
		const fold = holds && (
			<IconButton
				aria-expanded={open}
				className="omp-sidebar-bot-fold relative z-(--sc-z-raised)"
				data-bot-fold={bot.id}
				icon={<ChevronDown className={cx("transition-transform", !open && "-rotate-90")} />}
				label={open ? t("bots.row.fold", { name: bot.name }) : t("bots.row.unfold", { name: bot.name })}
				onClick={() => setOpen(!open)}
				size="inline"
				tabIndex={-1}
			/>
		);
		const body = (dragHandle?: Record<string, unknown>) => (
			<div data-bot-entry={bot.id} data-bot-order-key={botOrderKey(bot)} data-flip-key={key}>
				<HoverCard content={<BotHoverCard bot={bot} facts={fact} />}>
					<div
						className={cx(
							"omp-sidebar-bot select-none",
							// A finger keeps scrolling the list over a row; a mouse or pen drags it.
							!touch && !room && "touch-none",
							(bot.paused || offline) && "opacity-60",
						)}
						data-bot-paused={bot.paused ? "" : undefined}
						onContextMenu={event => {
							event.preventDefault();
							setMenu({ ...anchorFromEvent(event), bot, room });
						}}
						{...dragHandle}
					>
						<BotRow
							entry={entry}
							trailing={fold}
							buttonProps={{
								tabIndex: -1,
								"data-roving-item": key,
								"data-bot-row": bot.id,
								onKeyDown: event => {
									if ((event.shiftKey && event.key === "F10") || event.key === "ContextMenu") {
										event.preventDefault();
										const box = event.currentTarget.getBoundingClientRect();
										setMenu({ x: box.left, y: box.bottom, bot, room });
									} else if (event.altKey && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
										if (!room && moveBot(bot, event.key === "ArrowUp" ? -1 : 1)) event.preventDefault();
									} else if (event.key === "F2") {
										event.preventDefault();
										setDraft(bot.name);
										setRenaming(bot.id);
									} else if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
										if ((event.key === "ArrowRight") === open || !holds) return;
										event.preventDefault();
										setOpen(!open);
									}
								},
							}}
							onClick={() => {
								if (!dragging.current) void openBotHome(bot);
							}}
						/>
					</div>
				</HoverCard>
				<Collapse open={open && holds}>
					<div className="space-y-px pl-3" data-bot-chats={bot.id}>
						{entry.chats}
					</div>
				</Collapse>
			</div>
		);
		// A member keeps its group's order: only a bot under Bots drags.
		if (room) return <Fragment key={key}>{body()}</Fragment>;
		return (
			<SortableProject className="" disabled={filtering || renaming !== null} id={botOrderKey(bot)} key={key}>
				{body}
			</SortableProject>
		);
	};

	return (
		<>
			{shownRooms.length > 0 && <SidebarBotGroups entries={entries} member={row} rooms={shownRooms} />}
			<section aria-label={t("bots.section.region")} data-sidebar-bots>
				{header}
				<Collapse open={!folded}>
					<div className="space-y-px" data-bot-lane ref={laneRef}>
						{total === 0 && live && !filtering ? (
							<div className="omp-sidebar-empty-line" data-bots-empty>
								<span>{t("bots.empty.title")}</span>
								<Button onClick={() => openBotDialog({ kind: "new" })} size="sm" variant="ghost">
									{t("bots.add.new")}
								</Button>
								<Button onClick={() => openBotDialog({ kind: "templates" })} size="sm" variant="ghost">
									{t("bots.add.templatesShort")}
								</Button>
							</div>
						) : solo.length === 0 ? null : sorted.length === 0 && !filtering ? (
							<div className="omp-sidebar-empty-line">
								<span>{t("bots.section.allHidden")}</span>
								<Button onClick={() => view.setHidePaused(false)} size="sm" variant="ghost">
									{t("bots.section.showPaused")}
								</Button>
							</div>
						) : (
							<DndContext
								collisionDetection={closestCenter}
								onDragCancel={settle}
								onDragEnd={onDragEnd}
								onDragStart={() => (dragging.current = true)}
								sensors={sensors}
							>
								<SortableContext items={sorted.map(botOrderKey)} strategy={verticalListSortingStrategy}>
									{sorted.map(bot => row(bot))}
								</SortableContext>
							</DndContext>
						)}
					</div>
				</Collapse>
				{menu && (
					<ContextMenu
						ariaLabel={t("bots.menu.label", { name: menu.bot.name })}
						items={menuItems(menu.bot, menu.room).map(item => ({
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
			</section>
		</>
	);
}
