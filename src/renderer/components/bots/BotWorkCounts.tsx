/**
 * A bot's sidebar row reads its own counts, a group's row all of its members' together.
 */
import { type ReactNode, useMemo } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Bot } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { listedBotItems, useBotsStore } from "../../stores/bots";
import { botsLive, botWorkCounts } from "./bot-view";
import { ItemStatusIcon, statusName, workName } from "./items/ItemStatusIcon";

const WORK_ORDER = ["working", "needs_you", "review", "waiting", "planned"] as const;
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
		const details = { starting: 0, queued: 0, reviewing: 0, merge: 0 };
		for (const bot of bots) {
			const own = items.filter(item => item.bot === bot.id && item.device === bot.device);
			const work = botWorkCounts(own, bot.workers);
			for (const status of WORK_ORDER) counts[status] += work.counts[status];
			for (const key of ["starting", "queued", "reviewing", "merge"] as const) details[key] += work.details[key];
		}
		const active = WORK_ORDER.filter(status => counts[status] > 0);
		// Keep one line at the sidebar's minimum width. Describe each phase under its own glyph.
		const words: string[] = [];
		function add(label: string, count: number) {
			if (count) words.push(`${label} ${count}`);
		}
		add(t("bots.workers.state.working"), counts.working - details.starting);
		add(workName("starting", t), details.starting);
		add(statusName("needs_you", t), counts.needs_you);
		add(workName("review", t), counts.review - details.reviewing - details.merge);
		add(workName("reviewing", t), details.reviewing);
		add(workName("merge", t), details.merge);
		add(workName("queued", t), details.queued);
		add(statusName("waiting", t), counts.waiting - details.queued);
		add(statusName("planned", t), counts.planned);
		const label = words.join(" · ");
		return { counts, active, live: botsLive(bots, items), label };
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
