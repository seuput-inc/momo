/**
 * A bot's automations (Orca's `BotUpcomingSection.tsx`, `bot-automation-card.ts:144-200`): this computer's schedules
 * that run in its folder or wake one of its chats, ranked failed first, then running, then the soonest next start;
 * one with no next start keeps its place, a paused one goes last. Its own Look around and memory upkeep are named
 * apart (they always show, outside the cap).
 */
import { AGENT_SCHEDULE_PREFIX } from "../../../shared/agent-control";
import { isBotSchedule } from "../../../shared/bot-connectors";
import type { Bot } from "../../../shared/bots";
import type { Schedule, ScheduleRun, SchedulesState } from "../../../shared/schedules";

export { useSchedulesOf } from "../../hooks/use-schedules";

export interface BotAutomation {
	schedule: Schedule;
	/** Its newest run. */
	last: ScheduleRun | undefined;
	next: string | null;
	state: "failed" | "running" | "paused" | "scheduled";
	/** The bot's own routine. */
	own: "lookAround" | "tidy" | null;
}

export function botAutomations(bot: Bot, state: SchedulesState): BotAutomation[] {
	const rows = state.schedules
		.filter(schedule => isBotSchedule(bot, schedule))
		.map(schedule => ({ schedule, last: state.runs.find(run => run.scheduleId === schedule.id) }))
		.filter(({ schedule, last }) => !spentAgentOnce(schedule, last))
		.map(({ schedule, last }): BotAutomation => {
			const next = state.nextRuns[schedule.id] ?? null;
			return {
				schedule,
				last,
				next,
				state:
					last?.status === "running"
						? "running"
						: last?.status === "failed"
							? "failed"
							: !schedule.enabled || state.paused
								? "paused"
								: "scheduled",
				own: schedule.id === bot.lookAround ? "lookAround" : schedule.id === bot.tidy ? "tidy" : null,
			};
		});
	const rank = { failed: 0, running: 1, scheduled: 2, paused: 3 } as const;
	return rows
		.map((row, index) => ({ row, index }))
		.toSorted(
			(a, b) =>
				rank[a.row.state] - rank[b.row.state] ||
				(a.row.next && b.row.next ? Date.parse(a.row.next) - Date.parse(b.row.next) : 0) ||
				a.index - b.index,
		)
		.map(({ row }) => row);
}

/**
 * An agent's one-time schedule or wait (`[agent] …`: `at`, `in_minutes`, a wait with a deadline or a GitHub run wait)
 * that spent its start and whose newest run ended, however it ended (succeeded, failed, stopped, skipped as missed):
 * it never starts again and the core deletes it as that run ends (`drop_ended_agent_once`), so a bot's routines never
 * list one (a journal from before #620 or an older host included). The owner's own and an agent's repeating routines
 * stay with their failures; an agent's alarm still to come, or one a person paused before it ran, stays too. Mirrors
 * `spent_agent_once` in the core's `items_feed.rs`.
 */
export function spentAgentOnce(schedule: Schedule, last: ScheduleRun | undefined): boolean {
	const frequency = schedule.frequency;
	const oneTime =
		frequency.kind === "once" ||
		(frequency.kind === "event" &&
			(frequency.by !== undefined || (frequency.event.source === "github" && frequency.event.run !== undefined)));
	return (
		oneTime &&
		!schedule.enabled &&
		schedule.name.startsWith(AGENT_SCHEDULE_PREFIX) &&
		last !== undefined &&
		last.status !== "running"
	);
}

/**
 * Why the schedule `id` is off when the app turned it off after failed runs in a row (the core's `wake_failures`
 * records a skipped run saying so): the newest failure's error, "" when it gave none; null when it is on or the owner
 * turned it off.
 */
export function turnedOffAfterFailures(state: SchedulesState, id: string): string | null {
	const schedule = state.schedules.find(entry => entry.id === id);
	if (!schedule || schedule.enabled) return null;
	const runs = state.runs.filter(run => run.scheduleId === id);
	if (runs[0]?.status !== "skipped" || !runs[0].error?.startsWith("Turned off after")) return null;
	return runs.find(run => run.status === "failed")?.error ?? "";
}

/** A schedule's name as a bot's row says it: without the agent marker and the bot's own name in front. */
export function automationName(name: string, bot: string): string {
	for (const prefix of [AGENT_SCHEDULE_PREFIX, `${bot}: `]) {
		if (name.startsWith(prefix)) name = name.slice(prefix.length);
	}
	return name;
}
