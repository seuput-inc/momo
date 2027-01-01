/**
 * A group's items in one flat list, drawn as a bot's own Home draws them (`home-items`), each with its bot's face and
 * its project: every member's open items in Home's order, the workers no item names, background tasks, then the newest
 * closed ones, the rest behind a fold. The filter at the top keeps chosen members (`useItemsUi.only`, which the Members
 * tab sets too).
 */
import { ChevronDown, ChevronRight, ListChecks, ListFilter } from "lucide-react";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { type Bot, type RoomMember, workerKey } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { useT } from "../../../lib/i18n";
import { roomByKey, roomMembers } from "../../../lib/rooms";
import { useListedBackground } from "../../../stores/bot-background";
import { itemCounts, useBotsStore } from "../../../stores/bots";
import { Button, Chip, type ContextMenuItem, EmptyState, MenuButton, WorkingArc } from "../../common";
import { BackgroundTasks } from "../BackgroundTasks";
import { BotAvatar } from "../BotAvatar";
import { homeItemOrder } from "../bot-home-order";
import { botPageKey } from "../bot-page";
import { HomeItemRow, type HomeItems, RECENT_DONE, useHomeItems, WorkerRow } from "../home-items";
import { rowPlace } from "../items/item-place";
import { workerStopped } from "../items/item-status";
import { showOnly, useItemsUi } from "../items/item-store";
import { useWorkingBots } from "../use-working-bots";

/** Reads one member's items for the list; it draws nothing. */
const MemberItems = memo(function MemberItems({
	bot,
	active,
	earlier,
	publish,
}: {
	bot: Bot;
	active: boolean;
	earlier: boolean;
	publish: (bot: string, list: HomeItems | null) => void;
}) {
	const list = useHomeItems(bot, { active, earlier });
	const key = botPageKey(bot.id, bot.device);
	useListedBackground(key, active && list.online && list.home.fresh ? list.home.backgroundTasks.length : undefined);
	// Keep each member's archive and worker state mounted behind the inspector. Publish the
	// latest rows together before the list is visible again, without re-sorting it in the meantime.
	useLayoutEffect(() => {
		if (active) publish(key, list);
	});
	useLayoutEffect(() => () => publish(key, null), [key, publish]);
	return null;
});

const closedAt = (item: ListedItem) => Date.parse(item.closedAt ?? item.updatedAt) || 0;

const keyOf = (bot: RoomMember) => botPageKey(bot.id, bot.device);

function memberWorkers(bot: RoomMember, list: HomeItems | undefined, t: ReturnType<typeof useT>) {
	if (!list?.online) return { text: t(bot.device ? "remote.state.offline" : "bots.items.worker.unknown") };
	const { home } = list;
	if (!home.authoritative || !home.fresh) return { text: t("bots.items.worker.unknown") };
	const count =
		home.activeWorkers ?? home.workers.filter(worker => worker.state === "working" && !worker.startup).length;
	if (count) return { text: t("bots.items.worker.running", { count }) };
	const stopped = list.rest.some(item => workerStopped(item, list.groupOf(item), list.workOf(item)));
	return { text: t(stopped ? "bots.items.worker.zero" : "bots.items.worker.none"), stopped };
}

export function RoomItems({
	bots,
	owner,
	active,
	onOpen,
	onOrder,
}: {
	bots: readonly Bot[];
	/** The group's `roomKey`. */
	owner: string;
	/** The list is on screen, not behind an item. */
	active: boolean;
	onOpen: (item: ListedItem) => void;
	/** The list's order as shown, for the item page's previous and next. */
	onOrder?: (order: readonly string[], rows: readonly ListedItem[]) => void;
}) {
	const t = useT();
	const only = useItemsUi(s => s.only[owner]);
	const [earlier, setEarlier] = useState(false);
	const [lists, setLists] = useState<ReadonlyMap<string, HomeItems>>(new Map());
	const publish = useCallback((bot: string, list: HomeItems | null) => {
		setLists(known => {
			if (!list && !known.has(bot)) return known;
			const next = new Map(known);
			if (list) next.set(bot, list);
			else next.delete(bot);
			return next;
		});
	}, []);
	const open = useRef(onOpen);
	open.current = onOpen;
	const openRow = useCallback((_bot: Bot, item: ListedItem) => open.current(item), []);

	const room = useBotsStore(
		useShallow(s => {
			const current = active && roomByKey(s.state.rooms, owner);
			if (!current) return;
			const { members, roster, threads } = current;
			return { members, roster, threads };
		}),
	);
	const roster = useMemo(() => (room ? roomMembers(room, bots) : bots), [room, bots]);
	const picked = roster.filter(bot => only?.includes(keyOf(bot)));
	const visible = picked.length > 0 ? picked : roster;
	const members = picked.length ? bots.filter(bot => only?.includes(keyOf(bot))) : bots;
	const shown = members.flatMap(bot => lists.get(keyOf(bot)) ?? []);
	const listOf = new Map<ListedItem, HomeItems>();
	for (const list of shown)
		for (const item of [...list.needs, ...list.rest, ...list.done.rows]) listOf.set(item, list);
	const openItems = homeItemOrder(
		shown.flatMap(list => [...list.needs, ...list.rest]),
		item => listOf.get(item)?.workOf(item),
		item => listOf.get(item)?.bot.paused ?? false,
	);
	const workers = shown.flatMap(list =>
		!list.bot.device || list.online ? list.unlinkedWorkers.map(worker => ({ list, worker })) : [],
	);
	const background = shown.flatMap(({ bot, home, online }) =>
		online ? home.backgroundTasks.map(task => ({ ...task, bot })) : [],
	);
	const { working } = useWorkingBots(active ? members : [], room ? [room] : [], { listed: true });
	const chats = shown.filter(
		({ bot, home, rest, needs }) =>
			working.has(bot) &&
			!home.backgroundTasks.length &&
			!home.workers.some(worker => worker.state === "working") &&
			![...needs, ...rest].some(item => item.status === "working"),
	);
	const done = shown.flatMap(list => list.done.rows).sort((a, b) => closedAt(b) - closedAt(a) || b.number - a.number);
	const recent = done.slice(0, RECENT_DONE);
	const total = shown.reduce((sum, list) => sum + (list.done.total ?? list.done.rows.length), 0);
	const more = total - recent.length;

	const walk = [...openItems, ...recent, ...(earlier ? done.slice(RECENT_DONE) : [])];
	const places = JSON.stringify(walk.map(rowPlace));
	// biome-ignore lint/correctness/useExhaustiveDependencies: the order is told when it changes, not at every reading
	useEffect(() => onOrder?.(JSON.parse(places), walk), [places, onOrder !== undefined]);

	const counts = useBotsStore(
		useShallow(() => (active ? roster.map(bot => itemCounts(bot.device, bot.id)?.openCount) : [])),
	);
	const filter = useMemo(
		() =>
			roster.map((bot, index): ContextMenuItem => {
				const key = botPageKey(bot.id, bot.device);
				const kept = only?.filter(known => known !== key) ?? [];
				return {
					id: key,
					label: bot.name,
					hint: counts[index] === undefined ? undefined : String(counts[index]),
					checked: only?.includes(key) ?? false,
					onSelect: () => showOnly(owner, only?.includes(key) ? kept : [...kept, key]),
				};
			}),
		[roster, counts, only, owner],
	);
	const row = (item: ListedItem) => {
		const list = listOf.get(item);
		return list && <HomeItemRow actions group item={item} key={rowPlace(item)} list={list} onOpen={openRow} />;
	};
	return (
		<div className="flex flex-col px-4 pt-1.5 pb-3" data-room-item-list>
			{members.map(bot => (
				<MemberItems active={active} bot={bot} earlier={earlier} key={keyOf(bot)} publish={publish} />
			))}
			{visible.length > 0 && (
				<div className="-mr-1.5 flex min-h-(--sc-control-sm) items-center gap-1">
					<div className="flex min-w-0 flex-1 flex-wrap gap-1 [--hit-gap-x:4px] [--hit-gap-y:4px]">
						{visible.map(bot => {
							const key = keyOf(bot);
							const { text, stopped } = memberWorkers(bot, lists.get(key), t);
							const label = `${bot.name} · ${text}`;
							return (
								<Chip
									key={key}
									data-member-workers=""
									tooltip={label}
									tone={stopped ? "warning" : "default"}
									{...(picked.length
										? {
												onRemove: () =>
													showOnly(
														owner,
														picked.map(keyOf).filter(id => id !== key),
													),
												removeLabel: t("bots.items.filter.remove", { name: bot.name }),
											}
										: roster.length > 1
											? { onClick: () => showOnly(owner, [key]) }
											: {})}
								>
									{label}
								</Chip>
							);
						})}
					</div>
					{roster.length > 1 && (
						<MenuButton
							align="end"
							icon={<ListFilter />}
							items={filter}
							label={t(picked.length > 0 ? "bots.items.filter.labelOn" : "bots.items.filter.label")}
							size="sm"
							variant={picked.length > 0 ? "secondary" : "ghost"}
						/>
					)}
				</div>
			)}
			{(openItems.length > 0 || workers.length > 0) && (
				<ul className="-mx-2 flex flex-col gap-0.5" data-inspector-items>
					{openItems.map(row)}
					{workers.map(({ list, worker }) => (
						<WorkerRow
							bot={list.bot}
							group
							itemTitle={list.unlinkedTitle(worker)}
							key={`${keyOf(list.bot)}:${workerKey(worker)}`}
							online={list.online}
							worker={worker}
						/>
					))}
				</ul>
			)}
			{chats.map(({ bot }) => (
				<div className="flex min-h-7 items-center gap-2 text-sc-sm" key={keyOf(bot)}>
					<WorkingArc state="turn" />
					<BotAvatar bot={bot} size={16} working />
					<span className="truncate">{bot.name}</span>
					<span className="shrink-0 text-sc-xs text-(--sc-text-muted)">{t("titlebar.status.working")}</span>
				</div>
			))}
			<BackgroundTasks tasks={background} />
			{recent.length > 0 && (
				<ul
					className="-mx-2 mt-1 flex flex-col border-t border-(--sc-line) pt-1 first:mt-0 first:border-t-0 first:pt-0"
					data-inspector-done-items
				>
					{recent.map(row)}
				</ul>
			)}
			{more > 0 && (
				<Button
					aria-expanded={earlier}
					className="-ml-2 self-start"
					data-inspector-done-more=""
					icon={earlier ? <ChevronDown /> : <ChevronRight />}
					onClick={() => setEarlier(value => !value)}
					size="sm"
					variant="ghost"
				>
					{t(earlier ? "bots.inspector.doneLess" : "bots.inspector.doneMore", { count: more })}
				</Button>
			)}
			{earlier && more > 0 && (
				<ul
					className="-mx-2 mt-1 flex max-h-64 flex-col overflow-y-auto overscroll-contain"
					data-inspector-done-earlier
				>
					{done.slice(RECENT_DONE).map(row)}
				</ul>
			)}
			{shown.length > 0 && openItems.length + workers.length + chats.length + background.length + total === 0 && (
				<EmptyState icon={<ListChecks />} size="row" title={t("bots.items.empty.title")} />
			)}
		</div>
	);
}
