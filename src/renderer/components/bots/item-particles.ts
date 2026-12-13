/**
 * What an item at work draws behind its row (`common/ParticleField.tsx`), from the two figures the row already shows:
 * its worker's live output rate (tok/s) and the tokens it has used so far. The rate is how lively the field is (drift
 * speed, glow, brightness); the total is how full it is (how many particles, how many depths). Nothing here is
 * decoration with a life of its own: with no rate the field only breathes, and a small item stays nearly empty.
 */
import {
	driftPeriod,
	logShare,
	MAX_PARTICLES,
	type ParticleFieldShape,
	particleEnergy,
	particleLayers,
	roundTo,
} from "../common/particle-field";

export { PARTICLE_FULL_RATE, particleEnergy } from "../common/particle-field";

/** The totals the fullness runs between, on a log scale: light up to 50k, full from 10M. */
const TOKENS_LIGHT = 50_000;
const TOKENS_FULL = 10_000_000;
/** One crossing of the row by the nearest layer: barely moving while idle, brisk but readable at full rate. */
const IDLE_PERIOD_MS = 120_000;
const FULL_PERIOD_MS = 9_000;
const MIN_PARTICLES = 4;

export interface ItemParticleField extends ParticleFieldShape {
	/** 0 (no output) to 1 (`PARTICLE_FULL_RATE` tok/s or more). */
	energy: number;
	/** 0 (50k tokens or fewer) to 1 (10M or more), by the total's logarithm. */
	richness: number;
}

/** 0–1 from the tokens used, by their logarithm between 50k and 10M. */
export function particleRichness(tokens: number | undefined): number {
	return logShare(tokens, TOKENS_LIGHT, TOKENS_FULL);
}

export function itemParticleField(tokensPerSecond: number | undefined, tokens: number | undefined): ItemParticleField {
	const energy = particleEnergy(tokensPerSecond);
	const richness = particleRichness(tokens);
	const count = Math.round(MIN_PARTICLES + (MAX_PARTICLES - MIN_PARTICLES) * richness);
	return {
		energy: roundTo(energy, 3),
		richness: roundTo(richness, 3),
		flow: energy > 0 ? "flowing" : "idle",
		periodMs: driftPeriod(IDLE_PERIOD_MS, FULL_PERIOD_MS, energy),
		count,
		layers: particleLayers(count),
		glow: roundTo(0.2 + 0.6 * energy + 0.2 * richness, 3),
		opacity: roundTo(0.18 + 0.2 * energy + 0.07 * richness, 3),
	};
}
