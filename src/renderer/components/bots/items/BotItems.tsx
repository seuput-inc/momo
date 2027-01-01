/**
 * A bot's Items tab (Orca's `BotItemsSection.tsx:1-158`, `BotItemsList.tsx:1-408`,
 * `BotItemRow.tsx:1-384`, `BotItemsFilter.tsx:40-210`, `use-bot-items-seen-mark.ts:1-72`,
 * MIT, re-implemented on the kit; FK-B35, C2-32, C2-39):
 *
 * The bot keeps this list; its owner reads it, opens an item and answers the bot's questions there, and changes nothing
 * here (work-board › The board is the bot's).
 *
 * - Every question is visible above the work in progress. Planned and Done start folded.
 * - A row: its status glyph, `#n` and title, the new mark and its age (a snoozed row its wake time), the same under the
 *   pointer. Its question or what it waits on is the row's tooltip. An item whose work runs in a project carries that
 *   project's name (the core's `project`) after its picture (`ItemProjectMark`).
 * - The new mark: rows changed by anyone but the owner since the tab was last opened. The mark is taken as the tab
 *   opens from the core's live read, and a bot's own tab then moves it (`itemsOpened`), so it is shared by every window
 *   and device; the dots stay while the tab stays open.
 * - Filter: Needs you only (with its chip); Clear filters. A group's items are `rooms/RoomItems`.
 */
import { ListChecks, ListFilter, X } from "lucide-react";
import { memo, useCallback, useEffect, useRef, useState } from "react";
import { useStore } from "zustand";
import { useShallow } from "zustand/react/shallow";
import { shallow } from "zustand/vanilla/shallow";
import type { Bot } from "../../../../shared/bots";
import { activityAt } from "../../../../shared/item-activity";
import type { ListedItem } from "../../../../shared/items-v2";
import { cx, formatTimeAgo } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useMinuteTick } from "../../../lib/now-tick";
import { itemCounts, itemEpoch, listedBotItems, syncBotFeed, useBotsStore } from "../../../stores/bots";
import {
	Badge,
	Button,
	Chip,
	type ContextMenuItem,
	DisclosureButton,
	EmptyState,
	ListRow,
	MenuButton,
} from "../../common";
import { botPageKey } from "../bot-page";
import { type ItemWorkers, itemWorkerIndex, listedItemWork, NO_ITEM_WORKERS } from "../bot-view";
import { WorkerModel } from "../WorkerModel";
import { ItemProjectMark } from "./ItemProjectMark";
import { ItemStatusIcon, ItemWorkBadge, itemIndicator, statusName, WorkerStoppedBadge } from "./ItemStatusIcon";
import { ArchiveReader, type ArchiveSlice } from "./item-archive";
import {
	filterItems,
	filterOn,
	formatSnooze,
	GROUP_FOLDED,
	GROUP_ROWS,
	groupItems,
	ITEM_GROUPS,
	type ItemFilter,
	type ItemGroupId,
	type ItemGroups,
	isClosed,
	isSnoozed,
	isUnseen,
	NO_FILTER,
	questionLine,
} from "./item-model";
import { rowPlace } from "./item-place";

type ListBot = Pick<Bot, "id" | "device" | "name" | "itemsSeen" | "paused" | "workers">;

/** The bot's seen mark as this list opened, which then marks its items seen. */
function useSeenAtOpen(bots: readonly ListBot[]): ReadonlyMap<string, number> | null {
	const live = useBotsStore(s => s.live && bots.every(bot => s.hostLive(bot.device)));
	const command = useBotsStore(s => s.command);
	const [atOpen, setAtOpen] = useState<ReadonlyMap<string, number> | null>(null);
	// The kept list of the last run paints first; the mark waits for this run's read so no row flashes as new.
	if (atOpen === null && live)
		setAtOpen(new Map(bots.map(bot => [botPageKey(bot.id, bot.device), bot.itemsSeen ?? 0])));
	const [only] = bots;
	const botId = only?.id;
	const device = only?.device ?? null;
	useEffect(() => {
		if (!live || !botId) return;
		void command({ action: "itemsOpened", id: botId, device }).catch(() => {});
	}, [live, botId, device, command]);
	return atOpen;
}

export interface BotItemsProps {
	bots: readonly ListBot[];
	active?: boolean;
	onOpen: (item: ListedItem) => void;
	/** The list's order as shown, for the item page's previous and next. */
	onOrder?: (order: readonly string[], rows: readonly ListedItem[]) => void;
}

// BotPageItems rebuilds both the bot list and the array of live workers when another session's status changes.
export function BotItems({ bots, ...props }: BotItemsProps) {
	const members = bots.map(({ id, device, name, itemsSeen, paused, workers }) => ({
		id,
		device,
		name,
		itemsSeen,
		paused,
		workers,
	}));
	return <GroupedItems {...props} bots={members} />;
}

function sameBot({ workers: a, ...prev }: ListBot, { workers: b, ...next }: ListBot) {
	return shallow(prev, next) && shallow(a, b);
}

const GroupedItems = memo(
	ItemList,
	({ bots: prev, ...a }, { bots: next, ...b }) =>
		shallow(a, b) && prev.length === next.length && prev.every((bot, i) => sameBot(bot, next[i])),
);

// Keep the visited list's folds and scroll position behind the inspector. On Back, useStore reads the latest feed.
const hiddenFeed = { ...useBotsStore, subscribe: () => () => {} };

function ItemList({ bots, active = true, onOpen, onOrder }: BotItemsProps) {
	const t = useT();
	const feed = active ? useBotsStore : hiddenFeed;
	const live = useStore(feed, s => s.live);
	const seen = useSeenAtOpen(bots);
	const [filter, setFilter] = useState<ItemFilter>(NO_FILTER);
	// ItemFeed replaces slots in place. Snapshot just these rows, including for unindexed legacy lists.
	const items = useStore(
		feed,
		useShallow(s => bots.flatMap(bot => listedBotItems(s.state, bot.device, bot.id))),
	);
	const counts = useStore(
		feed,
		useShallow(() => bots.map(bot => itemCounts(bot.device, bot.id))),
	);
	const epochs = useStore(
		feed,
		useShallow(() => bots.map(bot => itemEpoch(bot.device ?? null))),
	);
	const hostOnline = useStore(
		feed,
		useShallow(s => bots.map(bot => !bot.device || s.state.remote?.find(host => host.device === bot.device)?.online)),
	);
	const [take, setTake] = useState(0);
	const [retry, setRetry] = useState(0);
	const [pages, setPages] = useState<Record<string, { source: string; page: ArchiveSlice }>>({});
	const publish = useCallback((bot: string, device: string | undefined, source: string, page: ArchiveSlice) => {
		setPages(previous => ({ ...previous, [botPageKey(bot, device)]: { source, page } }));
	}, []);
	const now = Date.now();
	useMinuteTick(active && items.some(item => isSnoozed(item, now)));
	const byBot = new Map(
		bots.map((bot, i) => {
			const key = botPageKey(bot.id, bot.device);
			const mark = seen?.get(key) ?? (hostOnline[i] === false ? (bot.itemsSeen ?? 0) : Number.POSITIVE_INFINITY);
			return [
				key,
				{ mark, paused: bot.paused, find: bot.workers?.length ? itemWorkerIndex(bot.workers) : undefined },
			];
		}),
	);
	const sourceOf = (item: ListedItem) => byBot.get(botPageKey(item.bot, item.device));
	const pausedOf = (item: ListedItem) => sourceOf(item)?.paused ?? false;
	const workersOf = (item: ListedItem) => sourceOf(item)?.find?.(item);
	const seenOf = (item: ListedItem) => sourceOf(item)?.mark ?? Number.POSITIVE_INFINITY;
	const archiveRows: ListedItem[] = [];
	const closedPlaces = new Set<string>();
	let closedTotal = 0;
	let closedFresh = 0;
	let allCount = items.filter(item => item.status !== "canceled").length;
	let unreadKnown = true;
	let totalKnown = true;
	let error: string | undefined;
	const readers = bots.map((bot, i) => {
		const count = counts[i];
		const botKey = botPageKey(bot.id, bot.device);
		const online = !!hostOnline[i];
		if (!online && !count && !items.some(row => row.bot === bot.id && row.device === bot.device && "events" in row))
			totalKnown = false;
		if (!count?.closedTotal || filter.needsYou) return null;

		const mark = seen?.get(botKey) ?? bot.itemsSeen ?? 0;
		const source = JSON.stringify([epochs[i], bot.device, bot.id, count.archiveRevision, mark]);
		const loaded = pages[botKey];
		if (loaded?.source !== source || loaded.page.doneTotal === undefined) totalKnown = false;
		if (loaded?.source !== source || loaded.page.unreadTotal === undefined) unreadKnown = false;
		if (loaded?.source === source) {
			const done = loaded.page.doneTotal ?? loaded.page.rows.filter(row => row.status === "done").length;
			allCount += done;
			closedTotal += done;
			for (const row of loaded.page.rows) {
				if (row.status === "done") archiveRows.push(row);
				closedPlaces.add(rowPlace(row));
			}
			closedFresh += loaded.page.unreadTotal ?? 0;
			error ??= loaded.page.error;
		}
		return (
			<ArchiveReader
				key={`${source}:${online}:${retry}`}
				source={source}
				bot={bot.id}
				device={bot.device}
				visible={active}
				online={online}
				seen={mark}
				take={take}
				publish={publish}
			/>
		);
	});
	// Re-read each host's feed when the Items tab is active so a missed push never leaves stale open rows behind (#233).
	const hostKey = JSON.stringify(
		[...new Set(bots.map(bot => bot.device ?? null))].sort((a, b) => (a ?? "").localeCompare(b ?? "")),
	);
	useEffect(() => {
		if (!active) return;
		for (const device of JSON.parse(hostKey) as (string | null)[]) syncBotFeed(device, false);
	}, [active, hostKey]);
	// Never render the same item simultaneously in open and closed when `itemsPage` is ahead of a stale `itemsFeed`,
	// and trigger a forced full seed for each affected host to heal `useBotsStore` (#233).
	const staleOpen = closedPlaces.size
		? items.filter(item => !isClosed(item.status) && closedPlaces.has(rowPlace(item)))
		: [];
	allCount = Math.max(0, allCount - staleOpen.length);
	const staleKey = staleOpen.length ? JSON.stringify(staleOpen.map(rowPlace).sort()) : null;
	const staleDevicesKey = staleOpen.length
		? JSON.stringify(
				[...new Set(staleOpen.map(item => item.device ?? null))].sort((a, b) => (a ?? "").localeCompare(b ?? "")),
			)
		: null;
	const lastFeedHeal = useRef<string | null>(null);
	useEffect(() => {
		if (!staleKey || !staleDevicesKey || lastFeedHeal.current === staleKey) return;
		lastFeedHeal.current = staleKey;
		for (const device of JSON.parse(staleDevicesKey) as (string | null)[]) syncBotFeed(device, true);
	}, [staleDevicesKey, staleKey]);
	const openItems = closedPlaces.size ? items.filter(item => !closedPlaces.has(rowPlace(item))) : items;
	const filteredOpen = filterItems(openItems, filter);
	closedTotal += filteredOpen.filter(item => isClosed(item.status)).length;
	closedFresh += filteredOpen.filter(item => isClosed(item.status) && isUnseen(item, seenOf(item))).length;
	const shown = [...filteredOpen, ...archiveRows];
	const groups = groupItems(
		shown,
		seenOf,
		now,
		item => listedItemWork(item, workersOf(item) ?? NO_ITEM_WORKERS),
		pausedOf,
	);
	// Git can move a row across the Done fold without a journal close or reopen.
	for (const item of groups.done) {
		if (item.status === "done") continue;
		closedTotal++;
		if (isUnseen(item, seenOf(item))) closedFresh++;
	}
	for (const item of groups.merge) {
		if (item.status !== "done") continue;
		closedTotal--;
		if (isUnseen(item, seenOf(item))) closedFresh--;
	}
	const order = ITEM_GROUPS.flatMap(id => groups[id]);
	const orderKeys = order.map(rowPlace);
	const lastOrder = useRef<readonly string[] | undefined>(undefined);
	useEffect(() => {
		if (
			!onOrder ||
			(lastOrder.current?.length === orderKeys.length && lastOrder.current.every((key, i) => key === orderKeys[i]))
		)
			return;
		lastOrder.current = orderKeys;
		onOrder(orderKeys, order);
	}, [orderKeys, order, onOrder]);
	const needsYou = openItems.filter(item => item.status === "needs_you").length;
	const filterItemsMenu: ContextMenuItem[] = [
		{
			id: "needs-you",
			label: t("bots.items.filter.needsYou"),
			hint: String(needsYou),
			checked: filter.needsYou,
			onSelect: () => setFilter({ ...filter, needsYou: !filter.needsYou }),
		},
		...(filterOn(filter)
			? [
					{
						id: "clear",
						label: t("bots.items.filter.clearAll"),
						icon: X,
						separatorBefore: true,
						onSelect: () => setFilter(NO_FILTER),
					},
				]
			: []),
	];

	const allClear =
		live &&
		allCount > 0 &&
		!filterOn(filter) &&
		bots.every(bot => !bot.paused) &&
		shown.length === groups.done.length;

	return (
		<div className="flex flex-col gap-1.5 px-4 py-2" data-bot-items>
			{readers}
			<div className="flex min-h-(--sc-control-sm) items-center gap-2 border-b border-(--sc-line) pb-1.5">
				<span className="flex-1 text-sc-xs text-(--sc-text-muted)">
					{totalKnown &&
						(allClear
							? t("bots.items.allClear")
							: t("bots.items.count", { count: shown.length - groups.done.length + closedTotal }))}
				</span>
				<MenuButton
					icon={<ListFilter />}
					items={filterItemsMenu}
					label={filterOn(filter) ? t("bots.items.filter.labelOn") : t("bots.items.filter.label")}
					size="sm"
					variant={filterOn(filter) ? "secondary" : "ghost"}
				/>
			</div>
			{filter.needsYou && (
				<div className="flex flex-wrap gap-1">
					<Chip
						onRemove={() => setFilter({ ...filter, needsYou: false })}
						removeLabel={t("bots.items.filter.remove", { name: t("bots.items.filter.needsYou") })}
					>
						{t("bots.items.filter.needsYou")}
					</Chip>
				</div>
			)}
			{!error && !totalKnown && !allCount ? null : !error && allCount === 0 && !filterOn(filter) ? (
				<EmptyState
					description={t("bots.items.empty.body", { bot: bots.length === 1 ? (bots[0]?.name ?? "") : "" })}
					icon={<ListChecks />}
					size="sm"
					title={t("bots.items.empty.title")}
				/>
			) : !error && shown.length === 0 && closedTotal === 0 ? (
				<EmptyState
					actions={
						<Button onClick={() => setFilter(NO_FILTER)} size="sm" variant="secondary">
							{t("bots.items.filter.clearAll")}
						</Button>
					}
					size="sm"
					title={t("bots.items.empty.needsYou")}
				/>
			) : (
				<div className="flex flex-col gap-1.5">
					{ITEM_GROUPS.map(id => (
						<ItemGroup
							workersOf={workersOf}
							pausedOf={pausedOf}
							archive={
								id === "done"
									? {
											total: closedTotal,
											fresh: unreadKnown ? closedFresh : 0,
											take: setTake,
											error,
											retry: () => setRetry(retry + 1),
										}
									: undefined
							}
							groups={groups}
							id={id}
							key={id}
							now={now}
							onOpen={onOpen}
							seenOf={seenOf}
						/>
					))}
				</div>
			)}
		</div>
	);
}

function ItemGroup({
	id,
	archive,
	groups,
	seenOf,
	now,
	pausedOf,
	workersOf,
	onOpen,
}: {
	id: ItemGroupId;
	archive?: { total: number; fresh: number; take: (n: number) => void; error?: string; retry: () => void };
	groups: ItemGroups;
	seenOf: (item: ListedItem) => number;
	now: number;
	pausedOf: (item: ListedItem) => boolean;
	workersOf: (item: ListedItem) => ItemWorkers | undefined;
	onOpen: (item: ListedItem) => void;
}) {
	const t = useT();
	const items = groups[id];
	const [open, setOpen] = useState(!GROUP_FOLDED[id]);
	const [rows, setRows] = useState(GROUP_ROWS);
	const total = archive?.total ?? items.length;
	if (!total && !archive?.error) return null;
	const fresh = archive?.fresh ?? items.filter(item => isUnseen(item, seenOf(item))).length;
	const limit = id === "needs_you" ? items.length : rows;
	const drawn = items.slice(0, limit);
	const title = id === "needs_you" ? t("attention.question") : statusName(id, t);
	return (
		<section aria-label={title} className="flex flex-col gap-0.5" data-bot-items-group={id}>
			<div className="flex min-h-(--sc-control-sm) items-center gap-1">
				<DisclosureButton
					className="flex-1 text-sc-xs font-semibold text-(--sc-text-muted)"
					onToggle={() => {
						if (!open) archive?.take(rows);
						setOpen(!open);
					}}
					open={open}
				>
					{title}
					<span className="ml-1.5 font-normal tabular-nums text-(--sc-text-subtle)">
						{total}
						{!open && fresh > 0 && (
							<span className="text-(--sc-text)"> · {t("bots.items.group.new", { count: fresh })}</span>
						)}
					</span>
				</DisclosureButton>
			</div>
			{open && (
				<div className="@container/items flex flex-col gap-0.5" role="list">
					{drawn.map(item => (
						<ItemRow
							workers={isClosed(item.status) ? undefined : workersOf(item)}
							item={item}
							key={rowPlace(item)}
							muted={isSnoozed(item, now)}
							paused={pausedOf(item)}
							now={now}
							onOpen={onOpen}
							unseen={isUnseen(item, seenOf(item))}
						/>
					))}
					{archive?.error && (
						<div role="alert">
							{archive.error}{" "}
							<Button size="sm" variant="ghost" onClick={archive.retry}>
								{t("common.retry")}
							</Button>
						</div>
					)}
					{total > drawn.length && (!archive || drawn.length >= rows) && (
						<Button
							className="self-start"
							onClick={() => {
								const next = archive ? Math.min(total, rows + 50) : total;
								setRows(next);
								archive?.take(next);
							}}
							size="sm"
							variant="ghost"
						>
							{t("bots.showMore", { count: Math.min(total - drawn.length, archive ? 50 : total) })}
						</Button>
					)}
				</div>
			)}
		</section>
	);
}

function ItemRow({
	item,
	paused,
	workers,
	muted,
	unseen,
	now,
	onOpen,
}: {
	item: ListedItem;
	workers?: ItemWorkers;
	paused: boolean;
	muted: boolean;
	unseen: boolean;
	now: number;
	onOpen: (item: ListedItem) => void;
}) {
	const t = useT();
	const snoozed = isSnoozed(item, now);
	const { status, live, label, badge, worker, reason, stopped } = itemIndicator(item, workers, t, now, paused);
	const closed = status === "done" || status === "canceled";
	const phase = snoozed ? undefined : badge;
	const activity = !snoozed && (status === "working" || status === "reviewing") ? worker?.live : undefined;
	const toned = badge !== undefined || status === "working" || status === "needs_you";
	const tone = toned && !muted ? status : undefined;
	const tip =
		item.status === "needs_you" && item.question
			? [item.question.text, ...(item.question.decisions ?? []).map(decision => decision.question)]
					.map(questionLine)
					.filter(Boolean)
					.join("\n")
			: [reason, status === "waiting" ? item.wait?.text : undefined].filter(Boolean).join(" · ") || undefined;
	return (
		<div data-bot-item={item.number} role="listitem">
			<ListRow
				buttonProps={{ "data-bot-item-open": item.id, "aria-description": phase ? undefined : label }}
				className="min-h-8"
				rowProps={{ "data-item-tone": tone }}
				leading={
					<span className="flex size-4 items-center justify-center">
						<ItemStatusIcon live={live} muted={muted} status={status} />
					</span>
				}
				meta={
					<span className="flex items-center gap-2">
						{unseen && (
							<span
								aria-label={t("bots.items.row.new")}
								className="size-1.5 rounded-full bg-(--sc-text)"
								data-bot-item-unseen
								role="img"
							/>
						)}
						{snoozed && item.snoozedUntil
							? t("bots.items.snooze.rowUntil", { when: formatSnooze(Date.parse(item.snoozedUntil), now) })
							: item.limitUntil && !closed
								? t("bots.items.limitRow", { when: formatSnooze(Date.parse(item.limitUntil), now) })
								: formatTimeAgo(activityAt(item, now))}
					</span>
				}
				onClick={() => onOpen(item)}
				size="sm"
				title={
					<span className="flex min-w-0 flex-col items-start gap-0.5 @min-[480px]/items:flex-row @min-[480px]/items:items-center @min-[480px]/items:gap-2">
						<span
							className={cx(
								"flex min-w-0 max-w-full items-center gap-1.5",
								(muted || closed) && "text-(--sc-text-muted)",
							)}
						>
							<span className="shrink-0 tabular-nums text-(--sc-text-subtle)">#{item.number}</span>
							<span className={cx("min-w-0 truncate", tone && "font-medium")}>{item.title}</span>
						</span>
						{(item.project || phase || stopped || reason || activity?.model) && (
							<span className="flex min-w-0 max-w-full items-center gap-1.5">
								{item.project && (
									<Badge
										className="max-w-40"
										data-bot-item-project
										leading={<ItemProjectMark item={item} name={item.project} />}
										title={item.project}
										truncate
									>
										{item.project}
									</Badge>
								)}
								{stopped ? (
									<WorkerStoppedBadge device={item.device} />
								) : (
									reason && <span className="truncate text-sc-xs text-(--sc-text-secondary)">{tip}</span>
								)}
								{phase && <ItemWorkBadge label={phase} status={status} />}
								{activity?.model && (
									<span className="max-w-40 min-w-0 text-sc-xs text-(--sc-text-secondary)">
										<WorkerModel model={activity.model} speed={activity.speed} />
									</span>
								)}
							</span>
						)}
					</span>
				}
				tooltip={tip}
			/>
		</div>
	);
}
