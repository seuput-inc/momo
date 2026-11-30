/**
 * Model roles Momo adds beyond stock's built-ins (dependency-free: main, the
 * renderer and the packaged bridge import this one file).
 *
 * An Momo role is stock's own `modelRoles.<id>` held as a runtime override
 * on every omp Momo runs (`momo-roles.ts`): never written to config.yml,
 * so the omp CLI stays stock, and never over a value the user's config.yml or
 * project config sets for the id. While nothing is picked the role follows its
 * chain (`chain` after the role itself); a pick goes first and the chain stays
 * behind it, so `@<id>` always lands on a model the account can run. Stock's
 * `@<id>` resolution, subagent inheritance and the agent `model:` lists then
 * treat it like any role.
 *
 * Picks live in one JSON file per computer (`OMP_GUI_MOMO_ROLES`, a path in
 * Momo's userData) that every omp this computer runs reads at each turn, so
 * a pick on any tab, or a paired device's tab on this host, reaches them all.
 */

export interface MomoRole {
	id: string;
	/** Stock-style English display name (the renderer translates it like a built-in role's). */
	name: string;
	/** `@<id>` first, then the roles it follows while empty, in order. */
	chain: readonly string[];
}

export const MOMO_ROLES: readonly MomoRole[] = [
	// Cross-family code review: the advisor is stock's "distinct strong model", so an empty review follows it.
	{ id: "review", name: "Review", chain: ["@review", "@advisor", "@slow", "@task"] },
];

export const MOMO_ROLE_IDS: readonly string[] = MOMO_ROLES.map(role => role.id);

/** Stock model roles that `momo-roles.json` may also hold as optional runtime overrides (e.g. Orchestration `fastHelper` -> `smol`). */
export const OPTIONAL_STOCK_ROLE_OVERRIDES = ["smol"] as const;

/** Account-binding metadata keys persisted beside role model picks in `momo-roles.json`. */
export const ROLE_ACCOUNT_ID_KEYS = ["reviewAccountId", "smolAccountId"] as const;

/**
 * Bundled stock agents that ship without a `model:` line and so run on the parent session's model, held to a
 * tier through stock's `task.agentModelOverrides` (agent name → model list, first available wins). The security
 * reviewer leads with Thinking: on the P5 eval it found more than the review role's cross-family model (1.000 vs
 * 0.933, within noise), and a cheap parent model must never run a security review.
 */
export const AGENT_TIERS: Readonly<Record<string, readonly string[]>> = {
	"security-reviewer": ["@slow", "@review"],
};

/** Env var naming the picks file (absolute path) for every omp Momo spawns. */
export const MOMO_ROLES_ENV = "OMP_GUI_MOMO_ROLES";

/** File name of the picks file in Momo's userData. */
export const MOMO_ROLES_FILE = "momo-roles.json";

/** The runtime value held for `role`: the pick (if any), then the chain after the role itself. */
export function heldRoleValue(role: MomoRole, pick: string | undefined): string {
	return [...(pick ? [pick] : []), ...role.chain.slice(1)].join(",");
}

/** The picks file's content as role id → model selector; anything else in it is ignored. */
export function parseRolePicks(raw: unknown): Record<string, string> {
	const picks: Record<string, string> = {};
	if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return picks;
	for (const id of [...MOMO_ROLE_IDS, ...OPTIONAL_STOCK_ROLE_OVERRIDES]) {
		const value = (raw as Record<string, unknown>)[id];
		// A selector is one model (`provider/id[:level]`): no list, no role alias, nothing to inject.
		if (typeof value === "string" && /^[^\s,@]+$/.test(value)) picks[id] = value;
	}
	return picks;
}

/** Reads optional account-id bindings (`reviewAccountId`, `smolAccountId`) preserved alongside picks in `momo-roles.json`. */
export function parseRoleAccountIds(raw: unknown): Record<string, string> {
	const accounts: Record<string, string> = {};
	if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return accounts;
	for (const key of ROLE_ACCOUNT_ID_KEYS) {
		const value = (raw as Record<string, unknown>)[key];
		if (typeof value === "string" && value.trim().length > 0) accounts[key] = value.trim();
	}
	return accounts;
}

export interface CrossAccountRoleConflict {
	roleId: string;
	boundAccountId: string;
	sessionAccountId: string;
}

/**
 * R8 P1-4: Detects when an orchestration role (`review` or `smol`) is bound to a DIFFERENT account
 * than a live OMP session's active `OMP_GUI_ACCOUNT_ID`.
 */
export function crossAccountRoleConflict(
	roleId: string,
	roleAccountIds: Readonly<Record<string, string>>,
	sessionAccountId: string | undefined,
): CrossAccountRoleConflict | undefined {
	const activeId = sessionAccountId?.trim();
	if (!activeId) return undefined;
	const boundAccountId = roleAccountIds[`${roleId}AccountId`]?.trim();
	if (!boundAccountId || boundAccountId === activeId) return undefined;
	return { roleId, boundAccountId, sessionAccountId: activeId };
}

/** Explicit refusal message surfaced when a cross-account role would otherwise execute under the parent account. */
export function crossAccountRoleRefusal(conflict: CrossAccountRoleConflict): string {
	return (
		`Cross-account role '${conflict.roleId}' is bound to account '${conflict.boundAccountId}', ` +
		`which differs from this session's active account '${conflict.sessionAccountId}'. ` +
		`Refusing to silently execute '${conflict.roleId}' under account '${conflict.sessionAccountId}'; ` +
		`bind '${conflict.roleId}' to '${conflict.sessionAccountId}' or switch the tab to '${conflict.boundAccountId}'.`
	);
}

/** Inspects a subagent/tool invocation's agent name, model selector(s), modelRole, and patterns for any cross-account role reference. */
export function findCrossAccountRoleForInvocation(
	agentName: unknown,
	modelSpec: unknown,
	roleAccountIds: Readonly<Record<string, string>>,
	sessionAccountId: string | undefined,
	extra?: { modelRole?: unknown; patterns?: unknown },
): CrossAccountRoleConflict | undefined {
	const referencedRoles = new Set<string>();
	const inspectRoleString = (raw: unknown): void => {
		if (typeof raw !== "string") return;
		const normalized = raw.trim().toLowerCase().replace(/^@/, "");
		if (normalized === "review" || normalized.startsWith("review:")) referencedRoles.add("review");
		if (normalized === "smol" || normalized.startsWith("smol:")) referencedRoles.add("smol");
	};
	if (typeof agentName === "string") {
		const lower = agentName.trim().toLowerCase();
		if (lower === "reviewer" || lower === "code-reviewer" || lower === "security-reviewer") {
			referencedRoles.add("review");
		}
		const tier = AGENT_TIERS[agentName.trim()];
		if (tier) {
			for (const entry of tier) {
				if (entry === "@review") referencedRoles.add("review");
				if (entry === "@smol") referencedRoles.add("smol");
			}
		}
	}
	inspectRoleString(extra?.modelRole);
	const models: unknown[] = [
		...(Array.isArray(modelSpec) ? modelSpec : typeof modelSpec === "string" ? [modelSpec] : []),
		...(Array.isArray(extra?.patterns)
			? extra.patterns
			: typeof extra?.patterns === "string"
				? [extra.patterns]
				: []),
	];
	for (const entry of models) {
		if (typeof entry !== "string") continue;
		for (const part of entry.split(",")) {
			const trimmed = part.trim().toLowerCase();
			if (trimmed === "@review" || trimmed.startsWith("@review:")) referencedRoles.add("review");
			if (trimmed === "@smol" || trimmed.startsWith("@smol:")) referencedRoles.add("smol");
		}
	}
	for (const roleId of referencedRoles) {
		const conflict = crossAccountRoleConflict(roleId, roleAccountIds, sessionAccountId);
		if (conflict) return conflict;
	}
	return undefined;
}
