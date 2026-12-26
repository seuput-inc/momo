/**
 * A group's work rail (#1049): the first line of its box, as a bot's chat has it (`layout/work-rail/WorkRail.tsx`, whose
 * frame, line and counts these are), over all members' work added up. It shows by the same rule: nothing beside the open
 * side panel, and nothing while no member has work to act on or watch. A narrow one is a line that opens the group's
 * items in a sheet (`RoomRailSheet`), a wide one's parts open them in the side panel.
 */
import { memo, useCallback, useLayoutEffect, useMemo, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Bot, BotWorker, Room, RoomMember } from "../../../../shared/bots";
import { useBotHome } from "../../../hooks/use-bot-home";
import { usePanelHoldsWork } from "../../../hooks/use-panel-holds-work";
import { lazyChunk } from "../../../lib/chunk-load";
import { useT } from "../../../lib/i18n";
import { roomKey } from "../../../lib/rooms";
import { listedBotItems, useBotsStore } from "../../../stores/bots";
import { useUiStore } from "../../../stores/ui";
import { PanelErrorBoundary } from "../../common";
import { BotCounts, botRail, RailFrame, RatePart, SummaryLine } from "../../layout/work-rail/WorkRail";
import { botPageKey } from "../bot-page";
import { rowPlace } from "../items/item-place";
import { openItem } from "../items/item-store";

const RoomRailSheet = lazyChunk(() => import("./RoomRailSheet"));

const working = (bot: Bot) => bot.workers?.some(worker => worker.state === "working") === true;

/** Reads one member's workers for the group's speed; it draws nothing. */
const MemberRate = memo(function MemberRate({
	bot,
	publish,
}: {
	bot: Bot;
	publish: (bot: string, workers: readonly BotWorker[] | null) => void;
}) {
	const online = useBotsStore(s => s.hostLive(bot.device));
	const { fresh, workers } = useBotHome(bot, { online, active: true, hasRunningWork: true });
	const key = botPageKey(bot.id, bot.device);
	useLayoutEffect(() => publish(key, fresh ? workers : null), [fresh, key, publish, workers]);
	useLayoutEffect(() => () => publish(key, null), [key, publish]);
	return null;
});

/** The average speed over every member's workers, as a bot's rail says its own. */
function RoomRate({ bots, line, home }: { bots: readonly Bot[]; line: boolean; home: () => void }) {
	const [read, setRead] = useState<ReadonlyMap<string, readonly BotWorker[]>>(new Map());
	const publish = useCallback((bot: string, workers: readonly BotWorker[] | null) => {
		setRead(known => {
			if (known.get(bot) === (workers ?? undefined)) return known;
			const next = new Map(known);
			if (workers) next.set(bot, workers);
			else next.delete(bot);
			return next;
		});
	}, []);
	return (
		<>
			{bots.map(bot => (
				<MemberRate bot={bot} key={botPageKey(bot.id, bot.device)} publish={publish} />
			))}
			<RatePart home={home} line={line} workers={[...read.values()].flat()} />
		</>
	);
}

function Rail({ room, bots }: { room: Room; bots: readonly Bot[] }) {
	const t = useT();
	const items = useBotsStore(useShallow(s => bots.flatMap(bot => listedBotItems(s.state, bot.device, bot.id))));
	const model = useMemo(() => {
		const rails = bots.map(bot =>
			botRail(
				items.filter(item => item.bot === bot.id && item.device === bot.device),
				bot,
			),
		);
		return {
			empty: rails.every(rail => rail.empty),
			needs: rails.flatMap(rail => rail.needs),
			mergeable: rails.flatMap(rail => rail.mergeable),
			running: rails.reduce((sum, rail) => sum + rail.running, 0),
			waiting: rails.reduce((sum, rail) => sum + rail.waiting, 0),
		};
	}, [bots, items]);
	if (model.empty) return null;
	const owner = roomKey(room);
	const home = () => useUiStore.getState().setPanelTab("room-items");
	const first = model.needs.find(item => !item.question);
	const reply = () => {
		if (first) openItem(owner, rowPlace(first));
		home();
	};
	const staffed = bots.filter(working);
	const counts = (line: boolean) => (
		<>
			<BotCounts home={home} line={line} model={model} onReply={first ? reply : undefined} />
			{staffed.length > 0 && <RoomRate bots={staffed} home={home} line={line} />}
		</>
	);
	const spoken =
		model.needs.length > 0
			? t("workRail.needs", { count: model.needs.length })
			: model.running > 0
				? t("workRail.running", { count: model.running })
				: null;
	return (
		<RailFrame
			line={
				<SummaryLine
					facts
					sheet={({ open, onClose }) => <RoomRailSheet bots={bots} onClose={onClose} open={open} room={room} />}
					status={{ spoken, state: model.needs.length > 0 ? "waiting" : model.running > 0 ? "working" : "idle" }}
				>
					{counts(true)}
				</SummaryLine>
			}
			parts={counts(false)}
		/>
	);
}

/** Memoised: the box around it draws again at every key. */
export const RoomRail = memo(function RoomRail({
	room,
	members,
}: {
	room: Room;
	members: readonly (RoomMember & { bot?: Bot })[];
}) {
	const beside = usePanelHoldsWork();
	const bots = useMemo(() => members.flatMap(member => member.bot ?? []), [members]);
	if (beside) return null;
	return (
		<PanelErrorBoundary>
			<Rail bots={bots} room={room} />
		</PanelErrorBoundary>
	);
});
