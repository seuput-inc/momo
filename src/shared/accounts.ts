/**
 * Wire-contract types and `zod/mini` schemas for Momo's Account-First multi-account
 * registry (`crates/agent/src/accounts/**` <-> TypeScript).
 *
 * Every field name and discriminated-union tag matches the frozen Rust serde wire contract
 * verbatim (`serde(rename_all = "camelCase")`, enum variants `snake_case`, and `BackendId`
 * adjacent tagging `#[serde(tag = "kind", content = "provider", rename_all = "snake_case")]`
 * including `{ kind: "direct_api", provider: "google" }` and unit `{ kind: "omp" }`).
 */

import { z } from "zod/mini";
import registrationGated from "../../native/momo/crates/agent/src/accounts/omp-registration-gated.json";
import { ipcBackendDisplayName, ipcBackendKey } from "./account-channels";
import { accountListProvider, modelListKey } from "./account-provider";
import { type BackendId, BackendIdSchema } from "./agent-backends";
import { concreteModel, concreteModelId, concreteModels, legacyModelAlias } from "./model-restore";
import { type AccountModelRef, accountModelRefKey, SpeedModeSchema } from "./orchestration";
import type { UsageEntry } from "./usage-overview";

export type { AccountRuntimeKind } from "./account-channels";
export { accountListProvider, accountProviderKey } from "./account-provider";

export const ACCOUNT_RUNTIME_KINDS = ["provider_cli", "direct_api", "omp"] as const;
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
export type AccountModelDescriptor = z.infer<typeof AccountModelDescriptorSchema>;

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
export type RegisteredAccount = z.infer<typeof RegisteredAccountSchema>;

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
export type AccountsListResponse = z.infer<typeof AccountsListResponseSchema>;

export const AccountsProbeHostResponseSchema = z.object({
	clis: z.array(HostCliProbeItemSchema),
	ompInstalled: z.boolean(),
	ompVersion: z.optional(z.nullable(z.string())),
});
export type AccountsProbeHostResponse = z.infer<typeof AccountsProbeHostResponseSchema>;

export type AccountsAddCliStartRequest =
	| { mode: "reauthenticate"; id: string }
	| { mode: "submit_code"; loginId: string; code: string }
	| {
			backend: BackendId;
			label: string;
			mode: "fresh_login" | "import_host";
	  };

export const AccountsAddCliStartResponseSchema = z.object({
	loginId: z.optional(z.nullable(z.string())),
	account: z.optional(z.nullable(RegisteredAccountSchema)),
	authUrl: z.optional(z.nullable(z.string())),
	status: z.enum(["pending", "completed", "error"]),
	error: z.optional(z.nullable(z.string())),
});
export type AccountsAddCliStartResponse = z.infer<typeof AccountsAddCliStartResponseSchema>;

export interface AccountsCliLoginStatusRequest {
	loginId: string;
}

export interface AccountsCliLoginStatusResponse {
	loginId: string;
	accountId?: string | null;
	authUrl?: string | null;
	deviceCode?: string | null;
	status: "pending" | "completed" | "error" | "not_found";
	error?: string | null;
}

export interface AccountsAddCliCancelRequest {
	loginId: string;
}

export interface AccountsAddCliCancelResponse {
	ok: boolean;
	error?: string | null;
}

export interface AccountsAddApiRequest {
	backend: BackendId;
	label: string;
	apiKey: string;
	customBaseUrl?: string | null;
}

export interface AccountsAddOmpRequest {
	label: string;
	mode: "isolated" | "existing_host";
}

export interface AccountsUpdateRequest {
	apiKey?: string;
	id: string;
	label?: string;
	enabled?: boolean;
	customBaseUrl?: string | null;
}

export interface AccountsVerifyRequest {
	modelsOnly?: boolean;
	id: string;
}

export interface AccountsRemoveRequest {
	id: string;
}

export const AccountMutationResponseSchema = z.object({
	ok: z.boolean(),
	account: z.optional(z.nullable(RegisteredAccountSchema)),
	error: z.optional(z.nullable(z.string())),
});
export type AccountMutationResponse = z.infer<typeof AccountMutationResponseSchema>;

export const AccountsRemoveResponseSchema = z.object({
	ok: z.boolean(),
	clearedRoles: z.optional(z.array(z.string())),
	error: z.optional(z.nullable(z.string())),
});
export type AccountsRemoveResponse = z.infer<typeof AccountsRemoveResponseSchema>;

export interface AccountsTabSelectionRequest {
	tabId: string;
	accountId: string;
	modelId: string;
	subProvider?: string | null;
}

export interface AccountsTabSelectionResponse {
	ok: boolean;
	error?: string | null;
}

/** Whether `modelId` names this row: its own id or one of its aliases (Rust `AccountModelDescriptor::answers_to`). */
export function modelAnswersTo(model: AccountModelDescriptor, modelId: string): boolean {
	return model.id === modelId || (model.aliases ?? []).includes(modelId);
}

/**
 * The catalog row a saved model id names (on `subProvider` when one is given), its aliases included (a saved
 * Claude `default` names the row it was folded into). An Antigravity effort row's id saved
 * before Rust collapsed those rows into their family (`gemini-4-neon-high`) names the family row that offers that
 * level (`gemini-4-neon`), the same match Rust's `accounts::models::effort_variant_of` makes when a lane opens it.
 */
export function findAccountModel(
	models: readonly AccountModelDescriptor[],
	modelId: string,
	subProvider?: string | null,
): AccountModelDescriptor | undefined {
	const rows = subProvider ? models.filter(model => (model.subProvider ?? null) === subProvider) : models;
	if (modelId && !concreteModelId(modelId)) {
		// Only Claude's bare "default" names an alias. A stock role selector has no such binding.
		const target = legacyModelAlias(modelId)
			? rows.find(model => model.aliases?.some(legacyModelAlias) && concreteModelId(model.id))
			: undefined;
		return concreteModel(target ?? rows.find(model => concreteModelId(model.id)));
	}
	return concreteModel(
		rows.find(model => modelAnswersTo(model, modelId)) ??
			rows.find(
				model =>
					modelId.startsWith(`${model.id}-`) &&
					(model.reasoningEfforts ?? []).includes(modelId.slice(model.id.length + 1)),
			),
	);
}

/**
 * The catalog row and reasoning effort an orchestration role (or fallback step) names: the ref's own `effort`, else
 * the level an id saved on an Antigravity effort row implied (`gemini-4-neon-high` → `gemini-4-neon`, `high`), the
 * pair Rust's lane opens it with.
 */
export function roleModelEffort(
	accounts: readonly RegisteredAccount[],
	ref: AccountModelRef,
): { model: AccountModelDescriptor | undefined; effort: string | undefined } {
	const account = accounts.find(candidate => candidate.id === ref.accountId);
	const model = account && findAccountModel(account.cachedModels, ref.modelId, ref.subProvider);
	const implied =
		model && concreteModelId(ref.modelId) && !modelAnswersTo(model, ref.modelId)
			? ref.modelId.slice(model.id.length + 1)
			: undefined;
	return { model, effort: ref.effort ?? implied };
}

export const endpointOf = (account: RegisteredAccount) =>
	account.customBaseUrl?.trim().replace(/\/+$/, "") || undefined;

/** A custom endpoint is a distinct destination even if it advertises a public model id. */
export function modelTabOf(account: RegisteredAccount, provider?: string | null): string {
	const endpoint = endpointOf(account);
	if (!endpoint) return accountListProvider(account.backend, provider);
	const base = account.backend.kind === "omp" ? `omp:${provider}` : ipcBackendKey(account.backend);
	return `${base}@${endpoint}`;
}

export function accountModelKey(
	account: RegisteredAccount,
	model: Pick<AccountModelDescriptor, "id" | "provider" | "subProvider">,
) {
	return modelListKey(
		model.id,
		modelTabOf(account, model.subProvider ?? model.provider),
		Boolean(endpointOf(account)),
	);
}

/** Resolve saved effort variants and aliases before excluding a model across all its routes. */
export function roleModelKey(accounts: readonly RegisteredAccount[], ref: AccountModelRef): string {
	const account = accounts.find(candidate => candidate.id === ref.accountId);
	if (!account) return accountModelRefKey(ref);
	const { model } = roleModelEffort(accounts, ref);
	return accountModelKey(account, model ?? { id: ref.modelId, provider: ref.subProvider ?? "omp" });
}

export function uniqueRoleModels(
	accounts: readonly RegisteredAccount[],
	refs: readonly AccountModelRef[],
): AccountModelRef[] {
	const seen = new Set<string>();
	return refs.filter(ref => {
		const key = roleModelKey(accounts, ref);
		if (seen.has(key)) return false;
		seen.add(key);
		return true;
	});
}

/** Preserve registry order. One profile can have sign-ins and models at several providers. */
export function groupAccountsByProvider(
	accounts: readonly RegisteredAccount[],
	entries?: readonly UsageEntry[],
	profile?: { accountId: string; providers: string[] },
) {
	const groups = new Map<string, Map<RegisteredAccount, Set<string>>>();
	for (const account of accounts) {
		const providers = new Set<string>();
		if (account.backend.kind === "omp" && account.ompProviders) {
			// A session catalog can also contain local models and stale routes. Use the
			// profile's registrations even while its model or usage refresh is pending.
			for (const id of account.ompProviders) providers.add(id);
		} else if (account.backend.kind === "omp") {
			if (profile?.accountId === account.id) {
				for (const id of profile.providers) providers.add(id);
			}
			for (const entry of entries ?? []) {
				if (entry.accountId === account.id && entry.provider !== "omp") providers.add(entry.provider);
			}
			// A newly created profile's curated fallback catalog does not establish a sign-in.
			if (account.modelsSource !== "fallback")
				for (const model of account.cachedModels) {
					const id = model.subProvider || model.provider;
					if (id && id !== "omp") providers.add(id);
				}
		} else providers.add(account.backend.provider);
		for (const provider of providers.size ? providers : [undefined]) {
			const key = accountListProvider(account.backend, provider);
			const group = groups.get(key) ?? new Map<RegisteredAccount, Set<string>>();
			const routes = group.get(account) ?? new Set<string>();
			if (provider) routes.add(provider);
			group.set(account, routes);
			groups.set(key, group);
		}
	}
	return groups;
}

/**
 * Stock routes every OMP profile is offered without setting them up: Bedrock through the host's AWS credentials,
 * and Apple's on-device model on an Apple silicon Mac with Apple Intelligence on (#613). An isolated profile
 * serves one only once its own models.yml or credentials register it (`ompProviders`). The core already keeps
 * them out (`omp_policy.rs`); a paired host whose core predates that still sends the rows.
 */
const REGISTRATION_GATED: ReadonlySet<string> = new Set(registrationGated);

function unregisteredRoute(account: RegisteredAccount, model: AccountModelDescriptor): boolean {
	const registered = account.backend.kind === "omp" ? account.ompProviders : undefined;
	return (
		registered !== undefined &&
		[model.provider, model.subProvider].some(id => id && REGISTRATION_GATED.has(id) && !registered.includes(id))
	);
}

/** The rows an account can serve: concrete model ids, and no stock route its OMP profile never registered. */
export function withServableModels(account: RegisteredAccount): RegisteredAccount {
	const concrete = concreteModels(account.cachedModels);
	const cachedModels = concrete.some(model => unregisteredRoute(account, model))
		? concrete.filter(model => !unregisteredRoute(account, model))
		: concrete;
	return cachedModels === account.cachedModels ? account : { ...account, cachedModels };
}

/** Accounts eligible to serve models in Coordinator/Orchestration pickers. */
export function enabledAccounts(accounts: readonly RegisteredAccount[]): RegisteredAccount[] {
	return accounts.filter(account => account.enabled).map(withServableModels);
}

type OmpProfileKey = "accounts.storage.isolatedOmp" | "accounts.storage.existingOmp";

function primaryIdentity(account: RegisteredAccount, t?: (key: OmpProfileKey) => string): string {
	const who = account.identity?.email?.trim() || account.identity?.orgName?.trim();
	if (who) return who;
	if (account.storage.kind === "omp_profile") {
		const isolated = account.storage.isolated;
		return t?.(isolated ? "accounts.storage.isolatedOmp" : "accounts.storage.existingOmp") ?? "OMP";
	}
	if (account.backend.kind === "direct_api" && account.customBaseUrl) {
		try {
			const host = new URL(account.customBaseUrl).host;
			if (host) return host;
		} catch {
			// A malformed legacy endpoint has no displayable host.
		}
	}
	return ipcBackendDisplayName(account.backend);
}

/** Only equal names within the same backend need an ID. Extend a short suffix if it too collides. */
export function accountDisplayIdentity(
	account: RegisteredAccount,
	accounts: readonly RegisteredAccount[],
	t?: (key: OmpProfileKey) => string,
	service?: string,
): string {
	const primary = primaryIdentity(account, t);
	const name = service || primary;
	const key = ipcBackendKey(account.backend);
	const peers = accounts.filter(
		other => other.id !== account.id && ipcBackendKey(other.backend) === key && primaryIdentity(other, t) === primary,
	);
	if (!peers.length) return name;
	let length = 6;
	while (length < account.id.length && peers.some(other => other.id.slice(-length) === account.id.slice(-length)))
		length++;
	return `${name} · #${account.id.slice(-length)}`;
}

/** Validate a wire `accounts:list` response against the exact Rust serde schema. */
export function parseAccountsListResponse(raw: unknown): AccountsListResponse {
	return AccountsListResponseSchema.parse(raw);
}
