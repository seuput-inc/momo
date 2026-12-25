/**
 * What bots have at hand as icons with counts: what needs the person, waits for its merge, is worked on, waits and is
 * planned. A bot's sidebar row reads its own, a group's row and tab all of its members' together.
 */
import { type ReactNode, useMemo } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Bot } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { listedBotItems, useBotsStore } from "../../stores/bots";
import { botWorkCounts, itemLive } from "./bot-view";
import { ItemStatusIcon, reviewName, statusName } from "./items/ItemStatusIcon";

const WORK_ORDER = ["needs_you", "review", "working", "waiting", "planned"] as const;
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
	return useMemo(() => {
		const counts: Counts = { needs_you: 0, review: 0, working: 0, waiting: 0, planned: 0 };
		let reviewOnly = 0;
		for (const bot of bots) {
			const own = items.filter(item => item.bot === bot.id && item.device === bot.device);
			const work = botWorkCounts(own, bot.workers);
			for (const status of WORK_ORDER) counts[status] += work.counts[status];
			reviewOnly += work.reviewOnly;
		}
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
		const live =
			items.some(itemLive) || bots.some(bot => bot.workers?.some(worker => worker.state === "working") === true);
		return { counts, active, live, label };
	}, [bots, items, t]);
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
					<ItemStatusIcon status={status} live={status === "working" && live} />
					{counts[status]}
				</span>
			))}
			{children}
		</span>
	);
}
