/**
 * Wire-contract types for Momo's Orchestration & Multi-Account Failover configuration
 * (`crates/core/src/orchestration/**` <-> TypeScript). Their schemas are in `orchestration-schema.ts`: this module is
 * on the phone's first screen, which carries no zod.
 */

import type { z } from "zod/mini";
import { emptyOrchestrationConfig as emptyConfig } from "./account-channels";
import type {
	AccountModelRefSchema,
	FallbackConfigSchema,
	FallbackTriggerSchema,
	OrchestrationConfigSchema,
	OrchestrationGetResponseSchema,
	OrchestrationUpdateResponseSchema,
	SpeedModeSchema,
	WorkerRouteSchema,
} from "./orchestration-schema";

/** One speed tier (Rust `agent::speed::SpeedMode`): Standard, the provider's Fast/priority tier, OpenAI's Ultrafast. */
export const SPEED_MODES = ["standard", "fast", "ultrafast"] as const;
export type SpeedMode = z.infer<typeof SpeedModeSchema>;

export type AccountModelRef = z.infer<typeof AccountModelRefSchema>;

export const FALLBACK_TRIGGERS = ["rate_limit", "quota_exhausted", "auth_error", "overloaded", "unavailable"] as const;
export type FallbackTrigger = z.infer<typeof FallbackTriggerSchema>;

/** The home repo has its own engine. It is never a session or a delegation target. */
export const SESSION_ROLES = ["defaultCoordinator", "worker", "review", "fastHelper", "design", "image"] as const;
export const ORCHESTRATION_ROLES = [...SESSION_ROLES, "curator"] as const;
export type OrchestrationRoleKey = (typeof ORCHESTRATION_ROLES)[number];

/**
 * What kind of work a fresh delegation carries, read by core from its brief (`open.rs` `task_nature`): `complex` (core,
 * architecture, Rust, refactors, concurrency) leans toward a strong model of the role's pool, `light` (UI, copy, docs,
 * lookups) toward a light one. A soft preference only: quota headroom and running load decide first.
 */
export const WORKER_TASK_NATURES = ["complex", "light"] as const;

export type WorkerRoute = z.infer<typeof WorkerRouteSchema>;

export type FallbackConfig = z.infer<typeof FallbackConfigSchema>;

export const ROTATION_STRATEGIES = ["quota", "drain"] as const;

export type OrchestrationConfig = z.infer<typeof OrchestrationConfigSchema>;

/** The first entry retains the original single-model wire format. */
export function roleModels(config: OrchestrationConfig, role: OrchestrationRoleKey): AccountModelRef[] {
	const first = config[role];
	return [...(first ? [first] : []), ...(config.roleAlternates?.[role] ?? [])];
}

export function withRoleModels(
	config: OrchestrationConfig,
	role: OrchestrationRoleKey,
	models: AccountModelRef[],
): OrchestrationConfig {
	const { roleAlternates, ...rest } = config;
	const alternates = { ...roleAlternates };
	if (models.length > 1) alternates[role] = models.slice(1);
	else delete alternates[role];
	return { ...rest, [role]: models[0] ?? null, ...(Object.keys(alternates).length && { roleAlternates: alternates }) };
}

export type OrchestrationGetResponse = z.infer<typeof OrchestrationGetResponseSchema>;

export interface OrchestrationUpdateRequest {
	config: OrchestrationConfig;
	expectedRevision?: number;
}

export type OrchestrationUpdateResponse = z.infer<typeof OrchestrationUpdateResponseSchema>;

export function emptyOrchestrationConfig(): OrchestrationConfig {
	return emptyConfig();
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
	let next: OrchestrationConfig = {
		...config,
		fallback: {
			enabled: config.fallback.enabled,
			triggers: [...config.fallback.triggers],
			defaultChain: config.fallback.defaultChain.filter(ref => ref.accountId !== accountId),
			roleChains: {},
		},
	};
	for (const role of ORCHESTRATION_ROLES) {
		const models = roleModels(next, role);
		const kept = models.filter(ref => ref.accountId !== accountId);
		if (kept.length !== models.length) {
			next = withRoleModels(next, role, kept);
			clearedRoles.push(role);
		}
	}
	for (const [role, chain] of Object.entries(config.fallback.roleChains)) {
		const filtered = chain.filter(ref => ref.accountId !== accountId);
		if (filtered.length > 0) next.fallback.roleChains[role] = filtered;
	}
	return { config: next, clearedRoles };
}
