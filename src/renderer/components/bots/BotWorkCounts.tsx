/**
 * A bot's sidebar row reads its own counts, a group's row all of its members' together.
 */
import { GitMerge } from "lucide-react";
import { type ReactNode, useMemo } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Bot } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { useMinuteTick } from "../../lib/now-tick";
import { listedBotItems, useBotsStore } from "../../stores/bots";
import { botsLive, botWorkCounts } from "./bot-view";
import { ItemStatusIcon } from "./items/ItemStatusGlyph";
import { isSnoozed, statusName } from "./items/item-status";

const WORK_ORDER = ["working", "review", "merge", "waiting", "planned"] as const;
type Counts = Record<(typeof WORK_ORDER)[number], number>;

export interface BotWork {
	counts: Counts;
	/** Those there are any of, in the order they are drawn. */
	active: (typeof WORK_ORDER)[number][];
	/** Any of it is being done now. */
	live: boolean;
	/** The same in words; empty for none. */
	label: string;
}

/** The open work of `bots` (the same array while they are the same bots). */
export function useBotWork(bots: readonly Bot[]): BotWork {
	const t = useT();
	// ItemFeed replaces individual slots in place. Keep these bots' snapshot between unrelated updates.
	const items = useBotsStore(useShallow(s => bots.flatMap(bot => listedBotItems(s.state, bot.device, bot.id))));
	// A snooze can expire without a feed update. As on Home, only those rows need a minute tick.
	const now = Date.now();
	const asOf = items.some(item => item.status === "working" && isSnoozed(item, now)) ? now : undefined;
	useMinuteTick(asOf !== undefined);
	return useMemo(() => {
		const counts: Counts = { working: 0, review: 0, merge: 0, waiting: 0, planned: 0 };
		for (const bot of bots) {
			const own = items.filter(item => item.bot === bot.id && item.device === bot.device);
			const work = botWorkCounts(own, bot.workers, bot.paused, asOf);
			for (const status of WORK_ORDER) counts[status] += work.counts[status];
		}
		const active = WORK_ORDER.filter(status => counts[status] > 0);
		const label = active.map(status => `${statusName(status, t)} ${counts[status]}`).join(" · ");
		return { counts, active, live: botsLive(bots, items), label };
	}, [bots, items, t, asOf]);
}

export function BotWorkCounts({
	work,
	live = work.live,
	children,
}: {
	work: BotWork;
	/** The icon of the work in progress turns. */
	live?: boolean;
	children?: ReactNode;
}) {
	const { active, counts, label } = work;
	return (
		<span className="omp-sidebar-bot-counts" role="img" aria-label={label} title={label}>
			{active.map(status => (
				<span className="inline-flex items-center" data-bot-count={status} key={status}>
					{status === "merge" ? (
						<GitMerge aria-hidden className="bot-item-mark" data-item-glyph="merge" />
					) : (
						<ItemStatusIcon status={status} live={status === "working" && live} />
					)}
					{counts[status]}
				</span>
			))}
			{children}
		</span>
	);
}
