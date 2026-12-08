/**
 * Wire-contract types and `zod/mini` schemas for Momo's Orchestration & Multi-Account
 * Failover configuration (`crates/core/src/orchestration/**` <-> TypeScript).
 */

import { z } from "zod/mini";
import { emptyOrchestrationConfig as emptyConfig } from "./account-channels";
import { BackendIdSchema } from "./agent-backends";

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

export const ORCHESTRATION_ROLES = ["defaultCoordinator", "worker", "review", "fastHelper", "design"] as const;
export type OrchestrationRoleKey = (typeof ORCHESTRATION_ROLES)[number];

export function isOrchestrationRole(value: unknown): value is OrchestrationRoleKey {
	return ORCHESTRATION_ROLES.some(role => role === value);
}

/**
 * What kind of work a fresh delegation carries, read by core from its brief (`open.rs` `task_nature`): `complex` (core,
 * architecture, Rust, refactors, concurrency) leans toward a strong model of the role's pool, `light` (UI, copy, docs,
 * lookups) toward a light one. A soft preference only: quota headroom and running load decide first.
 */
export const WORKER_TASK_NATURES = ["complex", "light"] as const;
export type WorkerTaskNature = (typeof WORKER_TASK_NATURES)[number];

/** A fresh delegation's slot is allocated once by core, also used for its capability preflight. */
export const WorkerRouteSchema = z.object({
	role: z.optional(z.enum(ORCHESTRATION_ROLES)),
	slot: z.int().check(z.minimum(0)),
	nature: z.optional(z.enum(WORKER_TASK_NATURES)),
	parent: z.optional(
		z.object({
			backend: BackendIdSchema,
			accountId: z.optional(z.string()),
			modelId: z.string(),
			subProvider: z.optional(z.string()),
			effort: z.optional(z.string()),
		}),
	),
});
export type WorkerRoute = z.infer<typeof WorkerRouteSchema>;

export const FallbackConfigSchema = z.object({
	enabled: z.boolean(),
	triggers: z.array(FallbackTriggerSchema),
	defaultChain: z.array(AccountModelRefSchema),
	roleChains: z.record(z.string(), z.array(AccountModelRefSchema)),
});
export type FallbackConfig = z.infer<typeof FallbackConfigSchema>;

export const ROTATION_STRATEGIES = ["quota", "drain"] as const;
export const RotationStrategySchema = z.enum(ROTATION_STRATEGIES);
export type RotationStrategy = z.infer<typeof RotationStrategySchema>;

export const OrchestrationConfigSchema = z.object({
	rotateOnUsageLimit: z.optional(z.boolean()),
	rotationStrategy: z.optional(RotationStrategySchema),
	defaultCoordinator: z.optional(z.nullable(AccountModelRefSchema)),
	worker: z.optional(z.nullable(AccountModelRefSchema)),
	review: z.optional(z.nullable(AccountModelRefSchema)),
	design: z.optional(z.nullable(AccountModelRefSchema)),
	roleAlternates: z.optional(z.record(z.string(), z.array(AccountModelRefSchema))),
	fastHelper: z.optional(z.nullable(AccountModelRefSchema)),
	fallback: FallbackConfigSchema,
});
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
	return emptyConfig();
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
