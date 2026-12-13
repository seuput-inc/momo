/**
 * How hard the composer's session works, as one figure from 0 to 1, and the particle field the composer box draws from
 * it (`ComposerLive.tsx` `ComposerParticles`, over `common/ParticleField.tsx`). Three readings the app already holds
 * make the figure: the turn's live output rate (tok/s), how many things work at once (its running tool calls, working
 * subagents, background shells and the sessions it opened) and how much the session holds so far (tokens, by their
 * logarithm). A turn that waits on its first token is a light field that barely moves; fast output from several
 * workers deep into a long session is the full one.
 */
import {
	clamp01,
	driftPeriod,
	logShare,
	MAX_PARTICLES,
	type ParticleFieldShape,
	particleEnergy,
	particleLayers,
	reading,
	roundTo,
} from "../../common/particle-field";

/** What each reading weighs in the figure. */
const RATE_WEIGHT = 0.5;
const ACTIVITY_WEIGHT = 0.3;
const TOKENS_WEIGHT = 0.2;
/** This many things working at once read as full; more read the same. */
const ACTIVITY_FULL = 6;
/** The session sizes the fullness runs between, on a log scale: light up to 10k tokens, full from 1M. */
const TOKENS_LIGHT = 10_000;
const TOKENS_FULL = 1_000_000;
/** One crossing of the box by the nearest layer: afloat at rest, brisk but readable at full work. */
const REST_PERIOD_MS = 90_000;
const FULL_PERIOD_MS = 10_000;
const MIN_PARTICLES = 3;
/** The most dots the composer's field holds (its `capacity`). */
export const COMPOSER_PARTICLES = MAX_PARTICLES;
/** How long the shown figure takes to close most of the way to a new reading: quick to rise, slow to settle. */
const RISE_MS = 900;
const FALL_MS = 2200;
/** The shown figure moves in steps of this, and lands once it is this close. */
export const WORKLOAD_STEP_MS = 200;
const LANDED = 0.01;

export interface ComposerWorkload {
	/** The running turn's live output rate; none between turns. */
	tokensPerSecond: number | null | undefined;
	/** Tool calls, subagents, shells and opened sessions at work now. */
	activity: number;
	/** The tokens the session holds so far. */
	tokens: number | null | undefined;
}

/** 0–1 from how many things work at once: the first one shows at once, and the gain flattens toward `ACTIVITY_FULL`. */
export function activityShare(activity: number): number {
	return clamp01(Math.log1p(reading(activity)) / Math.log1p(ACTIVITY_FULL));
}

/** The session's work as one figure, 0 (it only waits) to 1 (fast output, many workers, a long session). */
export function workloadIntensity(workload: ComposerWorkload): number {
	return roundTo(
		clamp01(
			RATE_WEIGHT * particleEnergy(workload.tokensPerSecond) +
				ACTIVITY_WEIGHT * activityShare(workload.activity) +
				TOKENS_WEIGHT * logShare(workload.tokens, TOKENS_LIGHT, TOKENS_FULL),
		),
		3,
	);
}

/** The shown figure `elapsedMs` later on its way to `target`: an exponential approach, so no reading makes it jump. */
export function easeIntensity(shown: number, target: number, elapsedMs: number): number {
	const next = target + (shown - target) * Math.exp(-elapsedMs / (target > shown ? RISE_MS : FALL_MS));
	return Math.abs(target - next) < LANDED ? target : roundTo(next, 3);
}

export interface ComposerParticleField extends ParticleFieldShape {
	intensity: number;
	/** The rim glow's opacity. */
	rim: number;
}

/** The composer's field at `intensity`: every part rises with it, and none past what a draft reads over. */
export function composerParticleField(intensity: number): ComposerParticleField {
	const share = clamp01(reading(intensity));
	const count = Math.round(MIN_PARTICLES + (COMPOSER_PARTICLES - MIN_PARTICLES) * share);
	return {
		intensity: roundTo(share, 3),
		flow: "flowing",
		periodMs: driftPeriod(REST_PERIOD_MS, FULL_PERIOD_MS, share),
		count,
		layers: particleLayers(count),
		glow: roundTo(0.15 + 0.75 * share, 3),
		opacity: roundTo(0.18 + 0.22 * share, 3),
		rim: roundTo(0.3 + 0.7 * share, 3),
	};
}
