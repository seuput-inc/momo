import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
import { supportedPrice } from "../omp-bump/api-prices";
import { runStock } from "./test-bridge-probe";

it("rejects invalid token rates and unsupported peak pricing", () => {
	const rates = { input: 2, output: 12, cacheRead: 0.2, cacheWrite: 0 };
	expect(supportedPrice(rates)).toBe(true);
	expect(supportedPrice({ input: 0, output: 0, cacheRead: 0, cacheWrite: 0 })).toBe(false);
	expect(supportedPrice({ ...rates, input: Number.NaN })).toBe(false);
	expect(supportedPrice({ ...rates, longContext: { ...rates, inputThreshold: 1000, cacheRead: -1 } })).toBe(false);
	expect(
		supportedPrice({ ...rates, timeBased: { peakWindows: [{}], offPeakMultiplier: 0.5, effectiveRates: [] } }),
	).toBe(false);
});

it("keeps the native token cards and the Rust billing examples in sync with the tested omp", () => {
	const { prices, totals } = runStock<{ prices: Record<string, unknown>; totals: number[] }>(`
		import { apiPrices } from "./scripts/omp-bump/api-prices";
		import { loadOmpModule } from "./resources/gui-bridge/omp-package";
		const prices = await apiPrices();
		const { calculateUsageCost } = await loadOmpModule("pi-catalog/models", "calculateUsageCost");
		const cost = (id, input = 40000, time = Date.UTC(2026, 11, 21), cacheWrite = 0) => calculateUsageCost(prices[id],
			{input, cacheRead: 60000, cacheWrite, output: 10000, cost:{}}, time).total;
		console.log(JSON.stringify({ prices, totals: [
			cost("gpt-5.4"), cost("gemini-3.1-pro-preview"), cost("claude-sonnet-4-6"),
			cost("gpt-6.3-astra", 212000), cost("gpt-6.3-astra", 212001),
			cost("gemini-4-carbon", 40000, Date.UTC(2026, 10, 30)), cost("gemini-4-carbon"),
			cost("claude-sonnet-4-6", 40000, undefined, 10000)
		] }));
	`);
	const file = "native/momo/crates/agent/src/agent/api-prices.json";
	expect(JSON.parse(readFileSync(file, "utf8")), "Regenerate with bun scripts/omp-bump/api-prices.ts").toEqual(prices);
	expect(prices["gemini-4-neon"]).toBeDefined();
	expect(prices["gemini-4-hydrogen"]).toBeDefined();
	expect(prices["text-embedding-3-large"]).toBeUndefined();
	const expected = [0.265, 0.212, 0.288, 2.12, 4.040016, 0.186, 0.372, 0.3255];
	for (const [index, value] of expected.entries()) expect(totals[index]).toBeCloseTo(value, 10);
});
