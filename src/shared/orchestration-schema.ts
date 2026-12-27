/** The `zod/mini` schemas of the orchestration contract (`orchestration.ts`). */
import { z } from "zod/mini";
import { BackendIdSchema } from "./agent-backends-schema";
import {
	FALLBACK_TRIGGERS,
	ROTATION_STRATEGIES,
	SESSION_ROLES,
	SPEED_MODES,
	WORKER_TASK_NATURES,
} from "./orchestration";

export const SpeedModeSchema = z.enum(SPEED_MODES);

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

export const FallbackTriggerSchema = z.enum(FALLBACK_TRIGGERS);

/** A fresh delegation's slot is allocated once by core, also used for its capability preflight. */
export const WorkerRouteSchema = z.object({
	role: z.optional(z.enum(SESSION_ROLES)),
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

export const FallbackConfigSchema = z.object({
	enabled: z.boolean(),
	triggers: z.array(FallbackTriggerSchema),
	defaultChain: z.array(AccountModelRefSchema),
	roleChains: z.record(z.string(), z.array(AccountModelRefSchema)),
});

export const RotationStrategySchema = z.enum(ROTATION_STRATEGIES);

export const OrchestrationConfigSchema = z.object({
	rotateOnUsageLimit: z.optional(z.boolean()),
	rotationStrategy: z.optional(RotationStrategySchema),
	defaultCoordinator: z.optional(z.nullable(AccountModelRefSchema)),
	worker: z.optional(z.nullable(AccountModelRefSchema)),
	review: z.optional(z.nullable(AccountModelRefSchema)),
	design: z.optional(z.nullable(AccountModelRefSchema)),
	image: z.optional(z.nullable(AccountModelRefSchema)),
	/** With no model in this pool the home repo uses local rules, including when the coordinator is set. */
	curator: z.optional(z.nullable(AccountModelRefSchema)),
	roleAlternates: z.optional(z.record(z.string(), z.array(AccountModelRefSchema))),
	fastHelper: z.optional(z.nullable(AccountModelRefSchema)),
	fallback: FallbackConfigSchema,
});

export const OrchestrationGetResponseSchema = z.object({
	config: OrchestrationConfigSchema,
	revision: z.number(),
	coreInstanceId: z.optional(z.string()),
});

export const OrchestrationUpdateResponseSchema = z.object({
	ok: z.boolean(),
	config: z.optional(z.nullable(OrchestrationConfigSchema)),
	revision: z.optional(z.number()),
	coreInstanceId: z.optional(z.string()),
	error: z.optional(z.nullable(z.string())),
});
