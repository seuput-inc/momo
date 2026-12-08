/**
 * The scoring rules of a worker's model pick across a role pool (`AccountsCoreBridge.workerSelection`): quota headroom
 * normalized to 0..1 and capped at "roomy" (no reset-period divisor, so a 5h provider and a 7d one compare on what they
 * have left), minus the
 * running load on the model's accounts, with the task's nature as a soft preference. Pure: the bridge measures and
 * calls these.
 */
import type { OrchestrationRoleKey, WorkerTaskNature } from "../shared/orchestration";

/**
 * Room at or above this is simply roomy: two models both past it share work by load and turn (#161: Gemini at 95% left
 * must not take every worker from Opus at 50%), and only a model running lower falls behind.
 */
export const ROOMY_HEADROOM = 0.5;
/** What a model's accounts have left when no reading exists yet: neither preferred nor avoided. */
export const UNKNOWN_HEADROOM = 0.5;
/** The score one running worker takes from its model's accounts (divided over the accounts that share it). */
export const LOAD_PENALTY = 0.15;
/** A model whose 5h window is at 85% or more stays behind any cooler one with room. */
export const HOT_PENALTY = 0.4;
/** The task-nature preference: enough to break a near tie, never to beat real headroom or load. */
export const NATURE_BONUS = 0.1;
/** Below this headroom, or at this load per account, a preferred model gets no bonus. */
export const PREFERENCE_MIN_HEADROOM = 0.3;
export const PREFERENCE_MAX_LOAD = 2;

export type ModelTier = "strong" | "standard" | "light";

/** A model's weight class from its id and effort: a heuristic, no catalog. */
export function modelTier(modelId: string | undefined, effort?: string): ModelTier {
	const id = (modelId ?? "").toLowerCase();
	if (/haiku|flash|mini|nano|lite|small|fast/.test(id)) return "light";
	if (/opus|fable|ultra|pro\b|-pro|codex|large/.test(id)) return "strong";
	const level = (effort ?? "").toLowerCase();
	if (level === "high" || level === "xhigh" || level === "max") return "strong";
	if (level === "low" || level === "minimal" || level === "none") return "light";
	return "standard";
}

/** The nature a route asks for: its own, else the Fast helper role's light default. */
export function routeNature(role: OrchestrationRoleKey | undefined, nature: WorkerTaskNature | undefined) {
	return nature ?? (role === "fastHelper" ? "light" : undefined);
}

/** The preference of `nature` for a model of `tier`, before the guard of {@link candidateScore}. */
export function natureAffinity(nature: WorkerTaskNature | undefined, tier: ModelTier): number {
	if (!nature) return 0;
	if (nature === "complex") return tier === "strong" ? 1 : tier === "light" ? -1 : 0;
	return tier === "light" ? 1 : tier === "strong" ? -0.5 : 0.5;
}

export interface CandidateFacts {
	/** The best normalized room left among the model's available accounts (0..1), undefined when none is measured. */
	headroom: number | undefined;
	/** Whether every measured account of the model is hot (5h ≥ 85%). */
	hot: boolean;
	/** Workers running or just assigned on the model's accounts. */
	load: number;
	/** The model's accounts that can take a worker now (at least 1). */
	capacity: number;
	tier: ModelTier;
}

export function candidateScore(facts: CandidateFacts, nature: WorkerTaskNature | undefined): number {
	const headroom = facts.headroom ?? UNKNOWN_HEADROOM;
	const perAccount = facts.load / Math.max(1, facts.capacity);
	let score = Math.min(headroom, ROOMY_HEADROOM) - LOAD_PENALTY * perAccount - (facts.hot ? HOT_PENALTY : 0);
	const roomy = !facts.hot && headroom >= PREFERENCE_MIN_HEADROOM && perAccount < PREFERENCE_MAX_LOAD;
	const affinity = natureAffinity(nature, facts.tier);
	// A preferred model short on quota or busy gets no pull; a disfavored one is never pushed further down than that.
	if (affinity > 0 ? roomy : affinity < 0) score += NATURE_BONUS * affinity;
	return score;
}
