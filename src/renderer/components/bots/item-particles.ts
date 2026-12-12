/**
 * What an item at work draws behind its row (`ItemParticles.tsx`), from the two figures the row already shows: its
 * worker's live output rate (tok/s) and the tokens it has used so far. The rate is how lively the field is (drift
 * speed, glow, brightness); the total is how full it is (how many particles, how many depths). Nothing here is
 * decoration with a life of its own: with no rate the field only breathes, and a small item stays nearly empty.
 */

/** The rate at which the field is at full speed; faster output reads the same. */
export const PARTICLE_FULL_RATE = 80;
/** Readings under this are the row's "no rate" (it hides the figure below the same floor). */
const RATE_FLOOR = 0.05;
/** The totals the fullness runs between, on a log scale: light up to 50k, full from 10M. */
const TOKENS_LIGHT = 50_000;
const TOKENS_FULL = 10_000_000;
/** One crossing of the row by the nearest layer: barely moving while idle, brisk but readable at full rate. */
const IDLE_PERIOD_MS = 120_000;
const FULL_PERIOD_MS = 9_000;
const MIN_PARTICLES = 4;
const MAX_PARTICLES = 18;

/** Each particle's depth by its index, nearest (0) first, so a growing total adds particles and never moves one. */
const DEPTHS = [0, 0, 0, 0, 1, 0, 1, 1, 0, 2, 1, 2, 0, 1, 2, 1, 2, 2] as const;

export type ParticleDepth = 0 | 1 | 2;

export interface ItemParticleField {
	/** 0 (no output) to 1 (`PARTICLE_FULL_RATE` tok/s or more). */
	energy: number;
	/** 0 (50k tokens or fewer) to 1 (10M or more), by the total's logarithm. */
	richness: number;
	/** `idle` only breathes; `flowing` drifts at `periodMs`. */
	flow: "idle" | "flowing";
	/** How long the nearest layer takes to cross the row; deeper layers take longer. */
	periodMs: number;
	count: number;
	/** How many depths the particles sit on. */
	layers: 1 | 2 | 3;
	/** The accent wash's opacity. */
	glow: number;
	/** A particle's peak opacity. */
	opacity: number;
}

const clamp01 = (value: number) => Math.min(1, Math.max(0, value));
const round = (value: number, digits: number) => Number(value.toFixed(digits));
const reading = (value: number | undefined) => (value !== undefined && Number.isFinite(value) && value > 0 ? value : 0);

/** 0–1 from tok/s: the first tokens a second show at once, and the gain flattens toward the full rate. */
export function particleEnergy(tokensPerSecond: number | undefined): number {
	const rate = reading(tokensPerSecond);
	if (rate < RATE_FLOOR) return 0;
	return clamp01(Math.log1p(rate / 10) / Math.log1p(PARTICLE_FULL_RATE / 10));
}

/** 0–1 from the tokens used, by their logarithm between 50k and 10M. */
export function particleRichness(tokens: number | undefined): number {
	const total = reading(tokens);
	if (total <= TOKENS_LIGHT) return 0;
	return clamp01(Math.log(total / TOKENS_LIGHT) / Math.log(TOKENS_FULL / TOKENS_LIGHT));
}

export function itemParticleField(tokensPerSecond: number | undefined, tokens: number | undefined): ItemParticleField {
	const energy = particleEnergy(tokensPerSecond);
	const richness = particleRichness(tokens);
	// Speed, not period, follows the energy, so each step of the rate adds the same pace.
	const idleSpeed = 1 / IDLE_PERIOD_MS;
	const speed = idleSpeed + (1 / FULL_PERIOD_MS - idleSpeed) * energy;
	const count = Math.round(MIN_PARTICLES + (MAX_PARTICLES - MIN_PARTICLES) * richness);
	return {
		energy: round(energy, 3),
		richness: round(richness, 3),
		flow: energy > 0 ? "flowing" : "idle",
		periodMs: Math.round(1 / speed),
		count,
		layers: (Math.max(...DEPTHS.slice(0, count)) + 1) as 1 | 2 | 3,
		glow: round(0.2 + 0.6 * energy + 0.2 * richness, 3),
		opacity: round(0.18 + 0.2 * energy + 0.07 * richness, 3),
	};
}

export interface ItemParticle {
	depth: ParticleDepth;
	/** Where it sits along the row and down it, 0–1. */
	x: number;
	y: number;
	/** Its own share of the field's peak opacity, 0.55–1. */
	alpha: number;
}

/** A small seeded generator (mulberry32): the same item draws the same field on every render and every device. */
function seeded(seed: string): () => number {
	let state = 2166136261;
	for (let index = 0; index < seed.length; index += 1) state = Math.imul(state ^ seed.charCodeAt(index), 16777619);
	return () => {
		state = (state + 0x6d2b79f5) | 0;
		let mixed = Math.imul(state ^ (state >>> 15), 1 | state);
		mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
		return ((mixed ^ (mixed >>> 14)) >>> 0) / 4294967296;
	};
}

/** The first `count` particles of `seed`'s field: a larger count keeps every earlier particle where it was. */
export function itemParticles(seed: string, count: number): ItemParticle[] {
	const next = seeded(seed);
	const total = Math.min(MAX_PARTICLES, Math.max(0, Math.round(count)));
	return DEPTHS.slice(0, total).map((depth, index) => ({
		depth,
		// One slot each along the row with a jitter inside it, so a sparse field is still spread over the whole row.
		x: round(((index * 7) % MAX_PARTICLES) / MAX_PARTICLES + next() / MAX_PARTICLES, 4),
		y: round(0.12 + next() * 0.76, 4),
		alpha: round(0.55 + next() * 0.45, 3),
	}));
}
