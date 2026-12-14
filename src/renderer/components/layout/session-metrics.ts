import type { BotUsageDay } from "../../../shared/rpc-types";
import { formatCost, formatTokens } from "../../lib/format";

/** Compare like units even when only one day has pricing. */
export function usagePair(today: BotUsageDay, yesterday: BotUsageDay) {
	const priced = today.cost > 0;
	const value = (day: BotUsageDay) => (priced ? formatCost(day.cost, 2) : formatTokens(day.tokens));
	return { today: value(today), yesterday: value(yesterday), priced };
}

export function usageSplit(today: BotUsageDay) {
	const { cost, tokens, workerCost, workerTokens } = today;
	return cost > 0
		? { main: formatCost(Math.max(0, cost - workerCost), 2), workers: formatCost(workerCost, 2) }
		: { main: formatTokens(tokens - workerTokens), workers: formatTokens(workerTokens) };
}
