/** The `zod/mini` schemas of the accounts contract (`accounts.ts`). */
import { z } from "zod/mini";
import { ACCOUNT_RUNTIME_KINDS } from "./accounts";
import { BackendIdSchema } from "./agent-backends-schema";
import { SpeedModeSchema } from "./orchestration-schema";

export const AccountRuntimeKindSchema = z.enum(ACCOUNT_RUNTIME_KINDS);

export const AccountStatusSchema = z.discriminatedUnion("state", [
	z.object({ state: z.literal("ready") }),
	z.object({ state: z.literal("needs_auth") }),
	z.object({ state: z.literal("binary_missing") }),
	z.object({ state: z.literal("error"), message: z.string() }),
]);

export const AccountIdentitySchema = z.object({
	email: z.optional(z.nullable(z.string())),
	planTier: z.optional(z.nullable(z.string())),
	orgName: z.optional(z.nullable(z.string())),
	orgId: z.optional(z.nullable(z.string())),
	subject: z.optional(z.nullable(z.string())),
});

export const AccountModelDescriptorSchema = z.object({
	id: z.string(),
	name: z.string(),
	provider: z.string(),
	subProvider: z.optional(z.nullable(z.string())),
	reasoningEfforts: z.optional(z.array(z.string())),
	reasoning: z.optional(z.boolean()),
	contextWindow: z.optional(z.nullable(z.number())),
	/** Service tiers the provider's catalog reports for the model (Codex `serviceTiers`); absent = not reported. */
	serviceTiers: z.optional(z.nullable(z.array(z.string()))),
	/** The faster tiers Rust offers for the model on its account (`speed_support`); absent/empty = Standard only. */
	speedModes: z.optional(z.array(SpeedModeSchema)),
	/** Other ids that name this row (Claude Code's `default` alias folded into the model it resolves to). */
	aliases: z.optional(z.array(z.string())),
});

export const AccountStorageSummarySchema = z.discriminatedUnion("kind", [
	z.object({ kind: z.literal("managed_cli_home"), isolated: z.boolean() }),
	z.object({ kind: z.literal("encrypted_secret") }),
	z.object({ kind: z.literal("omp_profile"), isolated: z.boolean() }),
]);

export const RegisteredAccountSchema = z.object({
	id: z.string(),
	kind: AccountRuntimeKindSchema,
	backend: BackendIdSchema,
	label: z.string(),
	enabled: z.boolean(),
	identity: z.optional(z.nullable(AccountIdentitySchema)),
	storage: AccountStorageSummarySchema,
	customBaseUrl: z.optional(z.nullable(z.string())),
	modelsRefreshedAt: z.optional(z.nullable(z.number())),
	modelsSource: z.optional(z.enum(["live", "fallback"])),
	/** Only the registered routes of an isolated profile. An empty list means no sign-in. */
	ompProviders: z.optional(z.array(z.string())),
	modelsCliVersion: z.optional(z.nullable(z.string())),
	cachedModels: z.array(AccountModelDescriptorSchema),
	status: AccountStatusSchema,
	createdAtMs: z.number(),
	updatedAtMs: z.number(),
	lastVerifiedAtMs: z.optional(z.nullable(z.number())),
});

export const HostCliProbeItemSchema = z.object({
	backend: BackendIdSchema,
	installed: z.boolean(),
	version: z.optional(z.nullable(z.string())),
	hasExistingHostLogin: z.boolean(),
});

export const AccountsListResponseSchema = z.object({
	accounts: z.array(RegisteredAccountSchema),
	revision: z.number(),
	coreInstanceId: z.optional(z.string()),
});

export const AccountsProbeHostResponseSchema = z.object({
	clis: z.array(HostCliProbeItemSchema),
	ompInstalled: z.boolean(),
	ompVersion: z.optional(z.nullable(z.string())),
});

export const AccountsAddCliStartResponseSchema = z.object({
	loginId: z.optional(z.nullable(z.string())),
	account: z.optional(z.nullable(RegisteredAccountSchema)),
	authUrl: z.optional(z.nullable(z.string())),
	status: z.enum(["pending", "completed", "error"]),
	error: z.optional(z.nullable(z.string())),
});

export const AccountMutationResponseSchema = z.object({
	ok: z.boolean(),
	account: z.optional(z.nullable(RegisteredAccountSchema)),
	error: z.optional(z.nullable(z.string())),
});

export const AccountsRemoveResponseSchema = z.object({
	ok: z.boolean(),
	clearedRoles: z.optional(z.array(z.string())),
	error: z.optional(z.nullable(z.string())),
});
