import { describe, expect, it } from "vitest";
import type { BotUsageDay } from "../../../shared/rpc-types";
import { usagePair, usageSplit } from "./session-metrics";

const paid: BotUsageDay = {
	cost: 2.82,
	tokens: 2_200_000,
	cacheHitPercent: 60,
	durationMs: 5000,
	workers: 14,
	workerCost: 2.4,
	workerTokens: 1_800_000,
};
const unpriced = { ...paid, cost: 0, tokens: 1_500_000, workerCost: 0, workerTokens: 900_000 };

describe("bot session metrics", () => {
	it("keeps prices comparable across days and separates today's worker share", () => {
		expect(usagePair(paid, unpriced)).toEqual({ today: "$2.82", yesterday: "—", priced: true });
		expect(usageSplit(paid)).toEqual({ main: "$0.42", workers: "$2.40" });
	});
	it("distinguishes a reported zero from missing prices and marks a partial total", () => {
		const free = { ...unpriced, costKnown: true };
		const partial = { ...paid, costKnown: true, costPartial: true };
		expect(usagePair(free, partial)).toEqual({ today: "$0.00", yesterday: "~$2.82", priced: true });
		expect(usagePair(partial, { ...unpriced, costKnown: false })).toEqual({
			today: "~$2.82",
			yesterday: "—",
			priced: true,
		});
	});
	it("marks each share by its own price coverage", () => {
		const partial = { ...paid, costPartial: true, chatCostKnown: true, workerCostKnown: true };
		expect(usageSplit({ ...partial, chatCostPartial: true })).toEqual({ main: "~$0.42", workers: "$2.40" });
		expect(usageSplit({ ...partial, workerCostPartial: true, chatCostKnown: false, workerCost: paid.cost })).toEqual({
			main: "—",
			workers: "~$2.82",
		});
		expect(usageSplit({ ...partial, workerCostKnown: false, workerCost: 0 })).toEqual({
			main: "$2.82",
			workers: "—",
		});
	});
	it("uses tokens for both days and the split when today's usage has no price", () => {
		expect(usagePair(unpriced, paid)).toEqual({ today: "1.5M", yesterday: "2.2M", priced: false });
		expect(usageSplit(unpriced)).toEqual({ main: "600.0k", workers: "900.0k" });
	});
	it("keeps rounding error from turning the main chat's zero share into a negative price", () => {
		expect(usageSplit({ ...paid, cost: 0.3, workerCost: 0.1 + 0.2 })).toEqual({ main: "$0.00", workers: "$0.30" });
	});
});
