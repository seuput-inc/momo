/**
 * The particles `ParticleField.tsx` draws, and the scales its users map their figures with (a bot's item at work,
 * `bots/item-particles.ts`; the composer while its session works, `layout/composer/composer-workload.ts`). A field is
 * a seeded set of dots on up to three depths: the same seed draws the same field on every render and every device,
 * and a growing count adds dots without moving one.
 */

export const MAX_PARTICLES = 18;

/** Each particle's depth by its index, nearest (0) first, so a growing count adds particles and never moves one. */
const DEPTHS = [0, 0, 0, 0, 1, 0, 1, 1, 0, 2, 1, 2, 0, 1, 2, 1, 2, 2] as const;

export type ParticleDepth = 0 | 1 | 2;

/** What `ParticleField` draws: how many dots, how fast, how bright. */
export interface ParticleFieldShape {
	/** `idle` only breathes; `flowing` drifts at `periodMs`. */
	flow: "idle" | "flowing";
	/** How long the nearest layer takes to cross the box; deeper layers take longer. */
	periodMs: number;
	count: number;
	/** How many depths the particles sit on. */
	layers: 1 | 2 | 3;
	/** The wash's opacity. */
	glow: number;
	/** A particle's peak opacity. */
	opacity: number;
}

export interface Particle {
	depth: ParticleDepth;
	/** Where it sits along the box and down it, 0–1. */
	x: number;
	y: number;
	/** Its own share of the field's peak opacity, 0.55–1. */
	alpha: number;
}

export const clamp01 = (value: number) => Math.min(1, Math.max(0, value));
export const roundTo = (value: number, digits: number) => Number(value.toFixed(digits));
/** A figure that may be missing, negative or not a number, as zero. */
export const reading = (value: number | null | undefined) =>
	value != null && Number.isFinite(value) && value > 0 ? value : 0;

/** 0–1 from where `value` sits between `low` and `high` by its logarithm. */
export function logShare(value: number | null | undefined, low: number, high: number): number {
	const amount = reading(value);
	if (amount <= low) return 0;
	return clamp01(Math.log(amount / low) / Math.log(high / low));
}

/** The output rate at which a field is at full pace; faster output reads the same. */
export const PARTICLE_FULL_RATE = 80;
/** Readings under this are "no rate" (the figure itself is hidden below the same floor). */
const RATE_FLOOR = 0.05;

/** 0–1 from tok/s: the first tokens a second show at once, and the gain flattens toward the full rate. */
export function particleEnergy(tokensPerSecond: number | null | undefined): number {
	const rate = reading(tokensPerSecond);
	if (rate < RATE_FLOOR) return 0;
	return clamp01(Math.log1p(rate / 10) / Math.log1p(PARTICLE_FULL_RATE / 10));
}

/** The pace between two periods by `share`: speed, not period, follows it, so each step adds the same pace. */
export function driftPeriod(slowMs: number, fastMs: number, share: number): number {
	const slow = 1 / slowMs;
	return Math.round(1 / (slow + (1 / fastMs - slow) * clamp01(share)));
}

/** How many depths the first `count` particles sit on. */
export function particleLayers(count: number): 1 | 2 | 3 {
	return (Math.max(0, ...DEPTHS.slice(0, Math.max(0, count))) + 1) as 1 | 2 | 3;
}

/** A small seeded generator (mulberry32). */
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
export function fieldParticles(seed: string, count: number): Particle[] {
	const next = seeded(seed);
	const total = Math.min(MAX_PARTICLES, Math.max(0, Math.round(count)));
	return DEPTHS.slice(0, total).map((depth, index) => ({
		depth,
		// One slot each along the box with a jitter inside it, so a sparse field is still spread over all of it.
		x: roundTo(((index * 7) % MAX_PARTICLES) / MAX_PARTICLES + next() / MAX_PARTICLES, 4),
		y: roundTo(0.12 + next() * 0.76, 4),
		alpha: roundTo(0.55 + next() * 0.45, 3),
	}));
}
