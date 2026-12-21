import type { BotUsageDay, SessionStats } from "../../../shared/rpc-types";
import { formatCost, formatTokens, formatUsd } from "../../lib/format";

function hasPrice(day: BotUsageDay) {
	// Older hosts folded missing costs into zero, so only a positive amount is conclusive.
	return day.costKnown ?? day.cost > 0;
}

function price(cost: number, known = true, partial = false, format = (n: number) => formatCost(n, 2)) {
	if (!known) return "—";
	return `${partial ? "~" : ""}${format(cost)}`;
}

export function sessionCost(stats: Pick<SessionStats, "cost" | "costKnown" | "costPartial">) {
	return price(stats.cost, stats.costKnown, stats.costPartial, formatUsd);
}

export function usageCost(day: BotUsageDay) {
	return price(day.cost, hasPrice(day), day.costPartial);
}

/** Compare like units even when only one day has pricing. */
export function usagePair(today: BotUsageDay, yesterday: BotUsageDay) {
	const priced = hasPrice(today);
	const value = (day: BotUsageDay) => (priced ? usageCost(day) : formatTokens(day.tokens));
	return { today: value(today), yesterday: value(yesterday), priced };
}

export function usageSplit(today: BotUsageDay) {
	const { cost, tokens, workerCost, workerTokens } = today;
	if (!hasPrice(today)) return { main: formatTokens(tokens - workerTokens), workers: formatTokens(workerTokens) };
	return {
		main: price(Math.max(0, cost - workerCost), today.chatCostKnown, today.chatCostPartial),
		workers: price(workerCost, today.workerCostKnown, today.workerCostPartial),
	};
}
