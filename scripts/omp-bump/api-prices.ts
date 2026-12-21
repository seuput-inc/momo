/**
 * Regenerate with `bun scripts/omp-bump/api-prices.ts` after a tested omp bump (requires build:native).
 * Native CLI sessions can run without omp. Embed only the tested catalog's published API token
 * rates, including its dated cards and long-context thresholds, for those synchronous events.
 */
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { loadOmpModule, ompModuleFile } from "../../resources/gui-bridge/omp-package";
import tested from "../../src/shared/omp-tested.json";
import { writeFileAtomic } from "../tooling/atomic-file";
import { stopCore } from "../tooling/core/process";
import { INSTALLED_OMP_ROOT } from "./dictionaries";

type Rates = { input: number; output: number; cacheRead: number; cacheWrite: number };
type Card = Rates & { longContext?: Rates & { inputThreshold: number } };
type Price = Card & {
	timeBased?: {
		effectiveRates: (Card & { effectiveFrom: number })[];
		peakWindows: unknown[];
		offPeakMultiplier: number;
	};
};
interface Model {
	id: string;
	kind?: string;
	cost: Price;
}
interface Catalog {
	getBundledModels(provider: string): Model[];
	getModelPricingStatus(model: Model): string;
}

function validRates(rates: Rates): boolean {
	const values = [rates.input, rates.output, rates.cacheRead, rates.cacheWrite];
	return values.every(n => Number.isFinite(n) && n >= 0) && values.some(n => n > 0);
}

function validCard(card: Card): boolean {
	const tier = card.longContext;
	return (
		validRates(card) &&
		(!tier || (Number.isSafeInteger(tier.inputThreshold) && tier.inputThreshold > 0 && validRates(tier)))
	);
}

export function supportedPrice(price: Price): boolean {
	const schedule = price.timeBased;
	return (
		validCard(price) &&
		(!schedule ||
			(schedule.offPeakMultiplier === 1 &&
				schedule.peakWindows?.length === 0 &&
				Array.isArray(schedule.effectiveRates) &&
				schedule.effectiveRates.every(card => Number.isSafeInteger(card.effectiveFrom) && validCard(card))))
	);
}

export async function apiPrices() {
	process.env.OMP_PACKAGE_ROOT ??= INSTALLED_OMP_ROOT;
	for (const dir of [process.env.OMP_PACKAGE_ROOT, dirname(dirname(ompModuleFile("pi-catalog/models")))]) {
		const { version } = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
		if (version !== tested.version)
			throw new Error(`Expected omp and pi-catalog ${tested.version}, found ${version} in ${dir}`);
	}
	const catalog = await loadOmpModule<Catalog>("pi-catalog/models", "getBundledModels", "getModelPricingStatus");
	const prices = new Map<string, Price>();
	for (const provider of ["openai", "google", "anthropic"]) {
		const previous = prices.size;
		for (const model of catalog.getBundledModels(provider)) {
			// Stock marks non-chat rows (images, transcription, embeddings, judges) with a kind.
			if (
				model.kind ||
				!model.id ||
				!model.cost ||
				!supportedPrice(model.cost) ||
				catalog.getModelPricingStatus(model) !== "fixed"
			)
				continue;
			const id = model.id.toLowerCase();
			if (prices.has(id)) throw new Error(`Ambiguous API price for ${id}`);
			prices.set(id, model.cost);
		}
		if (prices.size === previous) throw new Error(`No API token prices for ${provider}`);
	}
	return Object.fromEntries([...prices].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
}

if (import.meta.main) {
	const path = resolve(import.meta.dirname, "../../native/momo/crates/agent/src/agent/api-prices.json");
	const text = `${JSON.stringify(await apiPrices(), null, "\t")}\n`;
	if (!existsSync(path) || readFileSync(path, "utf8") !== text) {
		try {
			await writeFileAtomic(path, text);
		} finally {
			await stopCore();
		}
	}
}
