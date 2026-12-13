/**
 * Lazy-loaded Settings mutation actions for `useAccountsStore` and `useOrchestrationStore`.
 * Consolidated into one dynamic chunk so neither store bloats the phone's first-screen JS bundle.
 */

import type {
	AccountMutationResponse,
	AccountsAddApiRequest,
	AccountsAddCliCancelResponse,
	AccountsAddCliStartRequest,
	AccountsAddCliStartResponse,
	AccountsAddOmpRequest,
	AccountsCliLoginStatusResponse,
	AccountsProbeHostResponse,
	AccountsRemoveResponse,
	AccountsUpdateRequest,
	RegisteredAccount,
} from "../../shared/accounts";
import { withConcreteModels } from "../../shared/accounts";
import {
	type AccountModelRef,
	type FallbackTrigger,
	ORCHESTRATION_ROLES,
	type OrchestrationConfig,
	type OrchestrationRoleKey,
	type OrchestrationUpdateResponse,
	pruneAccountFromOrchestration,
	roleModels,
	withRoleModels,
} from "../../shared/orchestration";
import { roleEffortOptions } from "../lib/role-effort";
import type { AccountsStoreState } from "./accounts";
import type { OrchestrationStoreState } from "./orchestration";

type StoreSet<S> = (partial: Partial<S> | ((state: S) => Partial<S> | S)) => void;

export interface AccountsOpCtx {
	getApi: typeof accountsApi;
	set: StoreSet<AccountsStoreState>;
	get: () => AccountsStoreState;
	ensureSync: () => void;
	pruneSelectionByTab: (
		selectionByTab: Record<string, AccountModelRef>,
		accounts: readonly RegisteredAccount[],
	) => Record<string, AccountModelRef>;
	getCoreInstanceEpoch: () => number;
	isRetiredCoreInstance: (id: string | null | undefined) => boolean;
}

export interface OrchestrationOpCtx {
	getAccounts: () => AccountsStoreState;
	getApi: typeof orchestrationApi;
	set: StoreSet<OrchestrationStoreState>;
	get: () => OrchestrationStoreState;
	ensureSync: () => void;
	getCoreInstanceEpoch: () => number;
	isRetiredCoreInstance: (id: string | null | undefined) => boolean;
}

const accountsApi = () => (typeof window !== "undefined" ? window.omp?.accounts : undefined);
const orchestrationApi = () => (typeof window !== "undefined" ? window.omp?.orchestration : undefined);

export async function probeHostAction(api: ReturnType<typeof accountsApi>): Promise<AccountsProbeHostResponse | null> {
	return api ? api.probeHost() : null;
}

export async function addCliStartAction(
	ctx: AccountsOpCtx,
	request: AccountsAddCliStartRequest,
): Promise<AccountsAddCliStartResponse> {
	const api = ctx.getApi();
	if (!api) return { loginId: "", status: "error", error: "Accounts API unavailable" };
	ctx.ensureSync();
	const response = await api.addCliStart(request);
	if (response.account) await ctx.get().load(true);
	return response;
}

export async function addCliCancelAction(
	loginId: string,
	api: ReturnType<typeof accountsApi>,
): Promise<AccountsAddCliCancelResponse> {
	if (!api) return { ok: false, error: "Accounts API unavailable" };
	return api.addCliCancel({ loginId });
}

export async function cliLoginStatusAction(
	loginId: string,
	api: ReturnType<typeof accountsApi>,
): Promise<AccountsCliLoginStatusResponse | null> {
	if (!api || typeof api.cliLoginStatus !== "function") return null;
	return api.cliLoginStatus({ loginId });
}

async function addAccount(
	ctx: AccountsOpCtx,
	add: (api: Window["omp"]["accounts"]) => Promise<AccountMutationResponse>,
): Promise<AccountMutationResponse> {
	const api = ctx.getApi();
	if (!api) return { ok: false, error: "Accounts API unavailable" };
	ctx.ensureSync();
	const response = await add(api);
	if (response.ok) await ctx.get().load(true);
	return response.account ? { ...response, account: withConcreteModels(response.account) } : response;
}

export const addApiAction = (ctx: AccountsOpCtx, request: AccountsAddApiRequest) =>
	addAccount(ctx, api => api.addApi(request));

export const addOmpAction = (ctx: AccountsOpCtx, request: AccountsAddOmpRequest) =>
	addAccount(ctx, api => api.addOmp(request));

/** R10 P2-9: apply a mutation only while its core and revision still own the account list. */
function beginAccountChange(ctx: AccountsOpCtx) {
	ctx.ensureSync();
	const { revision, coreInstanceId } = ctx.get();
	const epoch = ctx.getCoreInstanceEpoch();
	return (change: (accounts: RegisteredAccount[]) => RegisteredAccount[], prune: boolean) => {
		ctx.set(state => {
			if (
				ctx.getCoreInstanceEpoch() !== epoch ||
				state.coreInstanceId !== coreInstanceId ||
				state.revision > revision
			)
				return state;
			const accounts = change(state.accounts);
			return {
				accounts,
				revision: state.revision + 1,
				loaded: true,
				...(prune && { selectionByTab: ctx.pruneSelectionByTab(state.selectionByTab, accounts) }),
			};
		});
	};
}

export async function updateAccountAction(
	ctx: AccountsOpCtx,
	request: AccountsUpdateRequest,
): Promise<AccountMutationResponse> {
	const api = ctx.getApi();
	if (!api) return { ok: false, error: "Accounts API unavailable" };
	const apply = beginAccountChange(ctx);
	const response = await api.update(request);
	// Key storage leaves the document revision unchanged. Verification updates its readiness and revision.
	if (request.apiKey !== undefined && response.ok) return ctx.get().verifyAccount(request.id);
	if (response.ok && response.account) {
		const updated = withConcreteModels(response.account);
		apply(accounts => accounts.map(item => (item.id === updated.id ? updated : item)), true);
	}
	return response;
}

export async function verifyAccountAction(ctx: AccountsOpCtx, id: string): Promise<AccountMutationResponse> {
	const api = ctx.getApi();
	if (!api) return { ok: false, error: "Accounts API unavailable" };
	const apply = beginAccountChange(ctx);
	const response = await api.verify({ id });
	if (response.ok && response.account) {
		const verified = withConcreteModels(response.account);
		apply(accounts => accounts.map(item => (item.id === verified.id ? verified : item)), false);
	}
	return response;
}

export async function removeAccountAction(ctx: AccountsOpCtx, id: string): Promise<AccountsRemoveResponse> {
	const api = ctx.getApi();
	if (!api) return { ok: false, error: "Accounts API unavailable" };
	const apply = beginAccountChange(ctx);
	const response = await api.remove({ id });
	if (response.ok) apply(accounts => accounts.filter(item => item.id !== id), true);
	return response;
}

/** The latest `saveOrchestrationAction`: only it settles `saving` / `saveError` (R11 P2-11). */
const orchestrationSaves = new WeakMap<OrchestrationOpCtx["set"], number>();

function orchestrationRefs(config: OrchestrationConfig) {
	return [
		...ORCHESTRATION_ROLES.flatMap(role => roleModels(config, role)),
		...config.fallback.defaultChain,
		...Object.values(config.fallback.roleChains).flat(),
	];
}

/** Older hosts may return dangling roles and then refuse the entire save. Confirm missing
 * accounts against the target computer before removing anything from its saved pool. */
async function prepareOrchestration(ctx: OrchestrationOpCtx, config: OrchestrationConfig) {
	const target = ctx.getAccounts();
	if (!target.loaded) return config;
	const saved = ctx.get();
	const missing = new Set(
		orchestrationRefs(saved.config)
			.map(ref => ref.accountId)
			.filter(id => !target.accounts.some(account => account.id === id)),
	);
	let next = structuredClone(config);
	if (missing.size) {
		await target.load(true);
		const refreshed = ctx.getAccounts();
		if (refreshed.loaded && !refreshed.error && refreshed.coreInstanceId === saved.coreInstanceId) {
			for (const id of missing) {
				if (!refreshed.accounts.some(account => account.id === id))
					next = pruneAccountFromOrchestration(next, id).config;
			}
		}
	}
	const { accounts } = ctx.getAccounts();
	for (const ref of orchestrationRefs(next)) {
		if (ref.effort === "auto" && !roleEffortOptions(accounts, ref).includes("auto")) delete ref.effort;
	}
	return next;
}

export async function saveOrchestrationAction(
	ctx: OrchestrationOpCtx,
	nextConfig: OrchestrationConfig,
): Promise<OrchestrationUpdateResponse> {
	const api = ctx.getApi();
	if (!api) return { ok: false, error: "Orchestration API unavailable" };
	ctx.ensureSync();
	const expectedRevision = ctx.get().loaded ? ctx.get().revision : undefined;
	const epochBefore = ctx.getCoreInstanceEpoch();
	const save = (orchestrationSaves.get(ctx.set) ?? 0) + 1;
	orchestrationSaves.set(ctx.set, save);
	const settle = (patch: Partial<OrchestrationStoreState>) => {
		if (save === orchestrationSaves.get(ctx.set)) ctx.set(patch);
	};
	ctx.set({ saving: true, saveError: null });
	try {
		const res = await api.update({
			config: await prepareOrchestration(ctx, nextConfig),
			...(expectedRevision !== undefined ? { expectedRevision } : {}),
		});
		const current = ctx.get();
		const resInstance = res.coreInstanceId ?? null;
		// R10 P2-9 / R11 P2-11: A response from a retired/previous Core instance changes nothing: not the config, and
		// not the error of a save that is still in flight.
		if (
			(resInstance && ctx.isRetiredCoreInstance(resInstance)) ||
			(ctx.getCoreInstanceEpoch() !== epochBefore && (!resInstance || resInstance !== current.coreInstanceId))
		) {
			settle({ saving: false, saveError: null });
			// R12 P2-8: Not a failure of this screen: the store is the current Core's, and the save went to one that is
			// gone. The caller reads the current state instead of the retired Core's refusal.
			return {
				ok: true,
				config: current.config,
				revision: current.revision,
				...(current.coreInstanceId ? { coreInstanceId: current.coreInstanceId } : {}),
				error: null,
			};
		}
		// R12 P2-7: A newer save owns the store's state: an older save's answer (even a same-revision success, whose
		// snapshot would clear the newer save's error) only goes back to its caller.
		if (save !== orchestrationSaves.get(ctx.set)) return res;
		// R11 P2-10: Only a revisioned snapshot is applied (and `applySnapshot` drops one older than the latest
		// observed): a response without a revision never outranks what the store already saw.
		const apply = (config: OrchestrationConfig) => {
			if (res.revision === undefined) return;
			ctx.get().applySnapshot({
				config,
				revision: res.revision,
				...(resInstance ? { coreInstanceId: resInstance } : {}),
			});
		};
		if (res.ok && res.config) {
			apply(res.config);
			settle({ saving: false, saveError: null });
		} else if (res.error === "revision_conflict" && res.config) {
			apply(res.config);
			settle({
				saving: false,
				saveError: "Orchestration settings changed in another window; refreshed latest configuration.",
			});
		} else {
			settle({ saving: false, saveError: res.error ?? "Failed to update orchestration settings" });
		}
		return res;
	} catch (cause) {
		const message = cause instanceof Error ? cause.message : String(cause);
		settle({ saving: false, saveError: message });
		return { ok: false, error: message };
	}
}

export function setRoleAction(
	ctx: OrchestrationOpCtx,
	role: OrchestrationRoleKey,
	ref: AccountModelRef | AccountModelRef[] | null,
): Promise<OrchestrationUpdateResponse> {
	return saveOrchestrationAction(
		ctx,
		withRoleModels(ctx.get().config, role, Array.isArray(ref) ? ref : ref ? [ref] : []),
	);
}

export function setFallbackEnabledAction(
	ctx: OrchestrationOpCtx,
	enabled: boolean,
): Promise<OrchestrationUpdateResponse> {
	const current = ctx.get().config;
	return saveOrchestrationAction(ctx, { ...current, fallback: { ...current.fallback, enabled } });
}

export function toggleFallbackTriggerAction(
	ctx: OrchestrationOpCtx,
	trigger: FallbackTrigger,
): Promise<OrchestrationUpdateResponse> {
	const current = ctx.get().config;
	const exists = current.fallback.triggers.includes(trigger);
	const nextTriggers = exists
		? current.fallback.triggers.filter(item => item !== trigger)
		: [...current.fallback.triggers, trigger];
	return saveOrchestrationAction(ctx, { ...current, fallback: { ...current.fallback, triggers: nextTriggers } });
}

export function setDefaultFallbackChainAction(
	ctx: OrchestrationOpCtx,
	chain: AccountModelRef[],
): Promise<OrchestrationUpdateResponse> {
	const current = ctx.get().config;
	return saveOrchestrationAction(ctx, { ...current, fallback: { ...current.fallback, defaultChain: chain } });
}

export function setRoleFallbackChainAction(
	ctx: OrchestrationOpCtx,
	role: string,
	chain: AccountModelRef[],
): Promise<OrchestrationUpdateResponse> {
	const current = ctx.get().config;
	const nextRoleChains = { ...current.fallback.roleChains };
	if (chain.length === 0) delete nextRoleChains[role];
	else nextRoleChains[role] = chain;
	return saveOrchestrationAction(ctx, { ...current, fallback: { ...current.fallback, roleChains: nextRoleChains } });
}
