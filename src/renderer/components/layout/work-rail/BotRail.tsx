/** The work of a bot, or of a room's bots added together. A project session never needs these views. */
import { GitMerge, Repeat } from "lucide-react";
import { useMemo } from "react";
import { type Bot, type BotWorker, itemsNeedingYou } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { useBotHome } from "../../../hooks/use-bot-home";
import { revealBotPanel } from "../../../hooks/use-chat-inspector";
import { useWorkerItemTitles } from "../../../hooks/use-item-links";
import { handToTab } from "../../../lib/composer-handoff";
import { useT } from "../../../lib/i18n";
import { listedBotItems, useBotsStore } from "../../../stores/bots";
import { botAutomations, useSchedulesOf } from "../../bots/bot-automations";
import { workerDisplayTitle } from "../../bots/bot-workers";
import { ItemStatusIcon } from "../../bots/items/ItemStatusGlyph";
import { isClosed } from "../../bots/items/item-model";
import { showBotItemInPanel } from "../../bots/items/item-place";
import { type BotRailModel, botRailModel, workerRate } from "./bot-rail-model";
import { BoardEnd, ChatLine, Part, RailFrame } from "./WorkRail";

/** The average speed of the workers streaming now; nothing while none is. */
export function RatePart({ workers, line, home }: { workers: readonly BotWorker[]; line: boolean; home: () => void }) {
	const t = useT();
	const average = workerRate(workers);
	if (!average) return null;
	const rate = `${average.estimated ? "~" : ""}${average.rate}`;
	return (
		<Part name="rate" line={line} label={t("chat.meter.average", { rate })} onClick={home}>
			<span className="text-(--sc-text-muted) tabular-nums">{t("chat.meter.rate", { rate })}</span>
		</Part>
	);
}

/** Keep the live clock and its renders inside the meter, mounted only while the rail reports work. */
function BotRate({ bot, line, home }: { bot: Bot; line: boolean; home: () => void }) {
	const online = useBotsStore(s => s.hostLive(bot.device));
	const snapshot = useBotHome(bot, { online, active: true, hasRunningWork: true });
	return snapshot.fresh && <RatePart home={home} line={line} workers={snapshot.workers} />;
}

/** A bot's work as its rail counts it, from its listed items and its workers; a group's rail adds its members' up. */
export function botRail(items: readonly ListedItem[], bot: Bot, routines = 0): BotRailModel<ListedItem> {
	const listed = items.filter(item => !item.closedAt && !isClosed(item.status));
	const needs = itemsNeedingYou(listed, null, Date.now());
	const working = listed.filter(item => item.status === "working").length;
	const waiting = listed.filter(item => item.status === "planned" || item.status === "waiting").length;
	return botRailModel({ waiting, needs, workers: bot.workers ?? [], routines, working });
}

/** What a bot, or a group's members together, have at hand: running, needing the person, waiting and to merge. */
export function BotCounts({
	model,
	line,
	home,
	onReply,
	onMerge,
}: {
	model: Pick<BotRailModel<unknown>, "running" | "needs" | "waiting" | "mergeable">;
	/** Facts of the summary line, never buttons of their own. */
	line: boolean;
	home: () => void;
	/** The wide rail's two actions, where there is something to act on. */
	onReply?: () => void;
	onMerge?: () => void;
}) {
	const t = useT();
	return (
		<>
			{model.running > 0 && (
				<Part line={line} label={t("workRail.running", { count: model.running })} name="running" onClick={home}>
					<ItemStatusIcon status="working" live />
					<b>{model.running}</b>
				</Part>
			)}
			{model.needs.length > 0 && (
				<Part line={line} label={t("workRail.needs", { count: model.needs.length })} name="needs" onClick={home}>
					<ItemStatusIcon status="needs_you" />
					<b>{model.needs.length}</b>
				</Part>
			)}
			{!line && onReply && (
				<Part act name="reply" onClick={onReply}>
					{t("workRail.reply")}
				</Part>
			)}
			{model.waiting > 0 && (
				<Part line={line} label={t("dock.island.waiting", { count: model.waiting })} name="waiting" onClick={home}>
					<ItemStatusIcon status="waiting" />
					<span>{model.waiting}</span>
				</Part>
			)}
			{model.mergeable.length > 0 && (
				<Part
					line={line}
					label={t("workRail.mergeReady", { count: model.mergeable.length })}
					name="merge-ready"
					onClick={home}
				>
					<GitMerge aria-hidden className="omp-work-rail-icon text-(--sc-success)" />
					<span>{model.mergeable.length}</span>
				</Part>
			)}
			{!line && onMerge && (
				<Part act name="merge" onClick={onMerge}>
					{t("workRail.merge")}
				</Part>
			)}
		</>
	);
}

export function BotRail({ bot, tabId }: { bot: Bot; tabId: string | null }) {
	const t = useT();
	// The state itself, not the filtered list: a fresh array per read would re-render without end.
	const botsState = useBotsStore(state => state.state);
	const items = useMemo(() => listedBotItems(botsState, bot.device, bot.id), [botsState, bot.device, bot.id]);
	const schedules = useSchedulesOf(bot.device);
	const routines = botAutomations(bot, schedules).length;
	const model = useMemo(() => botRail(items, bot, routines), [items, bot, routines]);
	const itemTitle = useWorkerItemTitles(bot, model.mergeable);
	const first = model.needs.find(item => !item.question);
	if (model.empty) return null;
	const home = () => revealBotPanel(bot);
	const reply = () => {
		if (first) showBotItemInPanel(bot, first.id);
	};
	const mergeable = model.mergeable[0];
	const merge = () => {
		if (!mergeable || !tabId) return;
		const title = workerDisplayTitle(mergeable, itemTitle(mergeable), t("bots.chats.untitled"));
		handToTab(tabId, {
			text: t("bots.inspector.workerMergeAsk", { title, branch: mergeable.branch ?? "" }),
			mode: "append",
		});
	};
	const counts = (line: boolean) => (
		<>
			<BotCounts
				home={home}
				line={line}
				model={model}
				onMerge={mergeable && tabId ? merge : undefined}
				onReply={first ? reply : undefined}
			/>
			{!line && model.routines > 0 && (
				<Part label={t("workRail.routines", { count: model.routines })} name="routines" onClick={home}>
					<Repeat aria-hidden className="omp-work-rail-icon text-(--sc-text-subtle)" />
					<span>{model.routines}</span>
				</Part>
			)}
			{bot.workers?.some(worker => worker.state === "working") && <BotRate bot={bot} line={line} home={home} />}
		</>
	);
	return (
		<RailFrame
			line={<ChatLine bot={bot}>{counts(true)}</ChatLine>}
			parts={
				<>
					{counts(false)}
					<span aria-hidden className="omp-work-rail-fill" />
					<BoardEnd />
				</>
			}
			workersOf={model.workers > 0 ? tabId : null}
		/>
	);
}
