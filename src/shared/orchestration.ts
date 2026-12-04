/**
 * Wire-contract types and `zod/mini` schemas for Momo's Orchestration & Multi-Account
 * Failover configuration (`crates/core/src/orchestration/**` <-> TypeScript).
 */

import { z } from "zod/mini";

/** One speed tier (Rust `agent::speed::SpeedMode`): Standard, the provider's Fast/priority tier, OpenAI's Ultrafast. */
export const SPEED_MODES = ["standard", "fast", "ultrafast"] as const;
export const SpeedModeSchema = z.enum(SPEED_MODES);
export type SpeedMode = z.infer<typeof SpeedModeSchema>;

export const AccountModelRefSchema = z.object({
	accountId: z.string(),
	modelId: z.string(),
	subProvider: z.optional(z.nullable(z.string())),
	/** The role's speed tier; absent = Standard. Rust keeps it only where the model offers it (`accounts::store`). */
	speed: z.optional(SpeedModeSchema),
	/**
	 * The role's reasoning effort, a concrete level or `auto`; unset uses auto on an adjustable model. Rust keeps it only
	 * where the model offers it (`accounts::store`) and opens the role's lane with it (`sidecar.open {effort}`).
	 */
	effort: z.optional(z.string()),
});
export type AccountModelRef = z.infer<typeof AccountModelRefSchema>;

export const FALLBACK_TRIGGERS = ["rate_limit", "quota_exhausted", "auth_error", "overloaded", "unavailable"] as const;
export const FallbackTriggerSchema = z.enum(FALLBACK_TRIGGERS);
export type FallbackTrigger = z.infer<typeof FallbackTriggerSchema>;

export const ORCHESTRATION_ROLES = ["defaultCoordinator", "worker", "review", "fastHelper"] as const;
export type OrchestrationRoleKey = (typeof ORCHESTRATION_ROLES)[number];

export const FallbackConfigSchema = z.object({
	enabled: z.boolean(),
	triggers: z.array(FallbackTriggerSchema),
	defaultChain: z.array(AccountModelRefSchema),
	roleChains: z.record(z.string(), z.array(AccountModelRefSchema)),
});
export type FallbackConfig = z.infer<typeof FallbackConfigSchema>;

export const OrchestrationConfigSchema = z.object({
	rotateOnUsageLimit: z.optional(z.boolean()),
	defaultCoordinator: z.optional(z.nullable(AccountModelRefSchema)),
	worker: z.optional(z.nullable(AccountModelRefSchema)),
	review: z.optional(z.nullable(AccountModelRefSchema)),
	fastHelper: z.optional(z.nullable(AccountModelRefSchema)),
	fallback: FallbackConfigSchema,
});
export type OrchestrationConfig = z.infer<typeof OrchestrationConfigSchema>;

export const OrchestrationGetResponseSchema = z.object({
	config: OrchestrationConfigSchema,
	revision: z.number(),
	coreInstanceId: z.optional(z.string()),
});
export type OrchestrationGetResponse = z.infer<typeof OrchestrationGetResponseSchema>;

export interface OrchestrationUpdateRequest {
	config: OrchestrationConfig;
	expectedRevision?: number;
}

export const OrchestrationUpdateResponseSchema = z.object({
	ok: z.boolean(),
	config: z.optional(z.nullable(OrchestrationConfigSchema)),
	revision: z.optional(z.number()),
	coreInstanceId: z.optional(z.string()),
	error: z.optional(z.nullable(z.string())),
});
export type OrchestrationUpdateResponse = z.infer<typeof OrchestrationUpdateResponseSchema>;

export function emptyOrchestrationConfig(): OrchestrationConfig {
	return {
		defaultCoordinator: null,
		worker: null,
		review: null,
		fastHelper: null,
		fallback: {
			enabled: false,
			triggers: ["rate_limit", "quota_exhausted", "overloaded"],
			defaultChain: [],
			roleChains: {},
		},
	};
}

export function accountModelRefsEqual(
	a: AccountModelRef | null | undefined,
	b: AccountModelRef | null | undefined,
): boolean {
	if (!a || !b) return false;
	return a.accountId === b.accountId && a.modelId === b.modelId && (a.subProvider ?? null) === (b.subProvider ?? null);
}

export function accountModelRefKey(ref: AccountModelRef): string {
	return ref.subProvider ? `${ref.accountId}:${ref.subProvider}/${ref.modelId}` : `${ref.accountId}:${ref.modelId}`;
}

/** Remove all references to `accountId` from an `OrchestrationConfig`, returning the pruned config and cleared role keys. */
export function pruneAccountFromOrchestration(
	config: OrchestrationConfig,
	accountId: string,
): { config: OrchestrationConfig; clearedRoles: OrchestrationRoleKey[] } {
	const clearedRoles: OrchestrationRoleKey[] = [];
	const next: OrchestrationConfig = {
		defaultCoordinator: config.defaultCoordinator ?? null,
		worker: config.worker ?? null,
		review: config.review ?? null,
		fastHelper: config.fastHelper ?? null,
		fallback: {
			enabled: config.fallback.enabled,
			triggers: [...config.fallback.triggers],
			defaultChain: config.fallback.defaultChain.filter(ref => ref.accountId !== accountId),
			roleChains: {},
		},
	};
	for (const role of ORCHESTRATION_ROLES) {
		if (next[role]?.accountId === accountId) {
			next[role] = null;
			clearedRoles.push(role);
		}
	}
	for (const [role, chain] of Object.entries(config.fallback.roleChains)) {
		const filtered = chain.filter(ref => ref.accountId !== accountId);
		if (filtered.length > 0) next.fallback.roleChains[role] = filtered;
	}
	return { config: next, clearedRoles };
}
