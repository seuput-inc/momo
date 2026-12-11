/**
 * Settings, model catalog, providers, usage and model roles. Stock omp has no
 * RPC for most of these (its `get_available_models` lacks discovery state), so
 * each one is answered by the gui-bridge's `settings` methods over the live
 * session, keeping the fork's wire shapes. Provider accounts reuse stock
 * `get_logout_accounts` / `logout` and add only the per-account quota stock lacks.
 */

import { z } from "zod";
import { isClaudeKeyProvider } from "../../../resources/gui-bridge/claude-key-id";
import type { ClaudeKeyAdditions } from "../../../resources/gui-bridge/claude-key-models";
import type { AccountModelDescriptor } from "../../shared/accounts";
import type {
	AccountCredits,
	AccountUsageState,
	ModelReleaseDatesResult,
	ProviderAccount,
	ProviderAccountsResult,
	ResetPasses,
	ResetPassRedeemResult,
	UsageLimit,
} from "../../shared/rpc-types";
import { core } from "../core/process";
import { extendClaudeKeyModels } from "../models-config";
import { withDeadline } from "../preview/preview-check";
import { loopbackCallback } from "../sign-in-callback";
import { stockHelperRequest } from "../stock-helper";
import { readUsageIntoBook } from "../usage-book";
import { LocalCommandError, type LocalHandler } from "./types";

/** Stock `get_logout_accounts` row (`LogoutAccount`). */
export interface StockLogoutAccount {
	credentialId: number;
	label: string;
	detail: string;
	type: "oauth" | "api_key";
	active: boolean;
}

/** gui-bridge `provider_accounts` result (resources/gui-bridge/settings.ts). */
export interface BridgeProviderAccounts {
	providerId: string;
	pinnedCredentialId?: number;
	/** Only on omp with account pools (bridge feature `accountPools`). */
	credentialProvider?: string;
	accounts: Array<{
		credentialId: number;
		state: AccountUsageState;
		remainingFraction?: number;
		resetsAt?: number;
		limits: UsageLimit[];
		/** The account's stock usage report `fetchedAt`; absent while stock has none. */
		fetchedAt?: number;
		/** Only on omp with account pools; `null` when the account has no identity. */
		identityKey?: string | null;
		/** The account's saved rate-limit resets (bridge feature `resetPasses`). */
		resetPasses?: ResetPasses;
		/** What the account has left to spend, while above zero. */
		credits?: AccountCredits;
	}>;
}

/**
 * Stock's account list joined with the bridge's per-account quota by
 * credentialId. "In use" is the session's actual pin: stock's `active` falls
 * back to the first account before the session has used any. Identity keys
 * pass through only when the bridge reported them (omp with account pools).
 */
export function mergeProviderAccounts(
	providerId: string,
	stock: readonly StockLogoutAccount[],
	usage: BridgeProviderAccounts | undefined,
	usageError?: string,
): ProviderAccountsResult {
	const usageById = new Map(usage?.accounts.map(account => [account.credentialId, account]));
	const pools = usage?.credentialProvider !== undefined;
	const accounts = stock.map((account): ProviderAccount => {
		const quota = usageById.get(account.credentialId);
		return {
			credentialId: account.credentialId,
			label: account.label,
			detail: account.detail,
			type: account.type,
			inUse: usage?.pinnedCredentialId === account.credentialId,
			state: quota?.state ?? "unknown",
			...(quota?.remainingFraction !== undefined ? { remainingFraction: quota.remainingFraction } : {}),
			...(quota?.state === "depleted" && quota.resetsAt !== undefined ? { limitedUntil: quota.resetsAt } : {}),
			limits: quota?.limits ?? [],
			...(quota?.fetchedAt !== undefined ? { fetchedAt: quota.fetchedAt } : {}),
			...(pools ? { identityKey: quota?.identityKey ?? null } : {}),
			...(quota?.resetPasses ? { resetPasses: quota.resetPasses } : {}),
			...(quota?.credits ? { credits: quota.credits } : {}),
		};
	});
	return {
		providerId,
		accounts,
		...(usageError ? { usageError } : {}),
		...(usage?.credentialProvider !== undefined ? { credentialProvider: usage.credentialProvider } : {}),
	};
}

/**
 * How long the account list waits for its quotas: under the renderer's 60 s for `get_provider_accounts`
 * (rpc-client.ts), so a quota read stuck on a provider never takes the accounts stock already listed down with it.
 */
export const ACCOUNT_QUOTA_WAIT_MS = 45_000;

const providerIdParam = z.string().min(1);

/** What a history read passes on: the command's own `id` and `type` stay here. */
const historyRead = z.object({ limit: z.number().int().optional(), cwd: z.string().optional() });
const historySearch = historyRead.extend({ query: z.string() });
const historyRecord = z.object({ prompt: z.string(), cwd: z.string().optional() });

/**
 * The composer's prompt history (↑, ⌃R) on a tab of another backend (Claude Code, Codex, Antigravity): its lane has
 * no omp and no bridge, so the core keeps it in Momo's own store (`<userData>/prompt-history.sqlite3`,
 * `agent/prompt_history.rs`), which needs no omp installed and outlives a restart. The core keeps a secret-carrying
 * prompt out as stock's `shouldSkipHistory` does, and a write carries the lane's session id.
 */
export const promptHistoryWithoutOmp: Readonly<
	Record<string, (command: unknown, sessionId: string | undefined) => Promise<unknown>>
> = {
	history_recent: async command => (await core().call("agent.historyRecent", historyRead.parse(command))).result,
	history_search: async command => (await core().call("agent.historySearch", historySearch.parse(command))).result,
	history_record: async (command, sessionId) =>
		(
			await core().call("agent.historyRecord", {
				...historyRecord.parse(command),
				...(sessionId ? { sessionId } : {}),
			})
		).result,
};

/**
 * Ends a browser sign-in stock's `login` RPC is waiting on. That RPC takes no
 * cancel (rpc-mode `login` passes its flow no signal), an empty answer to the
 * code paste it races against the callback only makes it ask again, and while
 * it waits it holds omp's serial command queue, up to the flow's 5-minute
 * callback timeout. The one stop stock has is the one a provider's Deny button
 * takes: its loopback callback reached with `error` and the flow's `state`
 * rejects the login at once (pi-ai callback-server.ts `#handleCallback`).
 * Runs where omp runs (a paired host's main for its tabs), so the loopback
 * address is omp's own.
 */
export async function cancelBrowserLogin(authorizationUrl: string): Promise<void> {
	const flow = loopbackCallback(authorizationUrl);
	if (!flow) throw new LocalCommandError("This sign-in has no loopback callback to end", "no_loopback_callback");
	await core().call("remotebytes.signInCancel", { url: flow.url.href, state: flow.state });
}

export type OmpModelsCatalogObserver = (models: AccountModelDescriptor[], accountId?: string) => void;

export type OmpModelsCatalogAccountResolver = (accountId?: string) => { id: string; label: string } | undefined;

export interface HostCatalogAccountEntry {
	id: string;
	label: string;
	enabled: boolean;
	backend: { kind: string; provider?: string };
	cachedModels: Array<{
		id: string;
		name: string;
		provider: string;
		subProvider?: string | null;
		reasoning?: boolean;
		contextWindow?: number | null;
	}>;
}

export type OmpAccountSwitchHandler = (params: {
	tabId?: string;
	accountId: string;
	provider?: string;
	modelId: string;
	subProvider?: string | null;
	currentSelection?: import("./types").LocalCommandContext["currentSelection"];
	applyAccountSelection?: import("./types").LocalCommandContext["applyAccountSelection"];
	snapshotHistoryForSwitch?: import("./types").LocalCommandContext["snapshotHistoryForSwitch"];
	waitForSwitchSettlement?: import("./types").LocalCommandContext["waitForSwitchSettlement"];
	invalidateAccount?: import("./types").LocalCommandContext["invalidateAccount"];
}) => Promise<{ model: { id: string; provider: string; name?: string; accountId?: string }; accountId: string }>;

let ompModelsCatalogObserver: OmpModelsCatalogObserver | undefined;
let ompModelsCatalogAccountResolver: OmpModelsCatalogAccountResolver | undefined;
let ompModelsCatalogAllAccountsProvider: (() => HostCatalogAccountEntry[]) | undefined;
let ompAccountSwitchHandler: OmpAccountSwitchHandler | undefined;

/** Registers an observer notified whenever a live OMP tab fetches `models_catalog`. */
export function setOmpModelsCatalogObserver(observer: OmpModelsCatalogObserver | undefined): void {
	ompModelsCatalogObserver = observer;
}

/** Registers a host account lookup used to stamp `accountId` + `accountLabel` onto served OMP catalog rows. */
export function setOmpModelsCatalogAccountResolver(resolver: OmpModelsCatalogAccountResolver | undefined): void {
	ompModelsCatalogAccountResolver = resolver;
}

/** Registers a host catalog provider returning all enabled accounts so `get_providers` exposes multi-account models to remote pickers. */
export function setOmpModelsCatalogAllAccountsProvider(provider: (() => HostCatalogAccountEntry[]) | undefined): void {
	ompModelsCatalogAllAccountsProvider = provider;
}

/** Registers a host account switch handler used when remote `set_model` targets a different registered account. */
export function setOmpAccountSwitchHandler(handler: OmpAccountSwitchHandler | undefined): void {
	ompAccountSwitchHandler = handler;
}

function enrichCatalogModelsWithAccount(result: unknown, accountId?: string, includeOtherHostAccounts = false): void {
	if (!result || typeof result !== "object") return;
	const container = result as { models?: unknown; providers?: unknown };
	const rawModels = container.models;
	if (!Array.isArray(rawModels)) return;
	const acct = ompModelsCatalogAccountResolver?.(accountId);
	const effectiveId = acct?.id ?? accountId;
	if (effectiveId || acct?.label) {
		for (const entry of rawModels) {
			if (!entry || typeof entry !== "object") continue;
			const item = entry as Record<string, unknown>;
			if (effectiveId && !item.accountId) item.accountId = effectiveId;
			if (acct?.label && !item.accountLabel) item.accountLabel = acct.label;
		}
	}
	// R7 P1-9: Merge cached catalogs from OTHER enabled host accounts into `get_providers` so
	// remote pickers can see and select any registered host account exposing the same or other models!
	if (!includeOtherHostAccounts || !ompModelsCatalogAllAccountsProvider) return;
	const allAccounts = ompModelsCatalogAllAccountsProvider();
	const seenKeys = new Set<string>();
	for (const entry of rawModels) {
		if (!entry || typeof entry !== "object") continue;
		const item = entry as Record<string, unknown>;
		seenKeys.add(`${String(item.accountId ?? "")}|${String(item.provider ?? "")}|${String(item.id ?? "")}`);
	}
	const providersList = Array.isArray(container.providers)
		? (container.providers as Array<Record<string, unknown>>)
		: null;
	const knownProviders = new Set<string>(
		providersList ? providersList.map(p => String(p?.id ?? "")).filter(Boolean) : [],
	);
	for (const other of allAccounts) {
		if (!other.enabled || (effectiveId && other.id === effectiveId)) continue;
		for (const model of other.cachedModels) {
			const providerId = model.subProvider?.trim() || model.provider || other.backend.provider || other.backend.kind;
			const key = `${other.id}|${providerId}|${model.id}`;
			if (seenKeys.has(key)) continue;
			seenKeys.add(key);
			rawModels.push({
				id: model.id,
				name: model.name || model.id,
				provider: providerId,
				...(model.subProvider ? { subProvider: model.subProvider } : {}),
				reasoning: model.reasoning === true,
				...(typeof model.contextWindow === "number" ? { contextWindow: model.contextWindow } : {}),
				accountId: other.id,
				accountLabel: other.label,
			});
			if (providersList && providerId && !knownProviders.has(providerId)) {
				knownProviders.add(providerId);
				providersList.push({
					id: providerId,
					name: providerId,
					authenticated: true,
					disabled: false,
				});
			}
		}
	}
}

/** Stock's model catalog carries its concrete effort list in thinking.efforts. */
export function ompAccountCatalog(rawModels: unknown): AccountModelDescriptor[] {
	if (!Array.isArray(rawModels)) return [];
	const parsed: AccountModelDescriptor[] = [];
	for (const entry of rawModels) {
		if (!entry || typeof entry !== "object") continue;
		const item = entry as Record<string, unknown>;
		const id = typeof item.id === "string" ? item.id.trim() : "";
		const provider = typeof item.provider === "string" ? item.provider.trim() : "";
		if (!id || !provider || id === "@default") continue;
		const efforts =
			item.thinking && typeof item.thinking === "object" && "efforts" in item.thinking
				? item.thinking.efforts
				: undefined;
		parsed.push({
			id,
			name: typeof item.name === "string" && item.name.trim() ? item.name.trim() : id,
			provider,
			subProvider:
				typeof item.subProvider === "string" && item.subProvider.trim() ? item.subProvider.trim() : provider,
			reasoning: item.reasoning === true,
			...(item.reasoning === true && Array.isArray(efforts)
				? {
						reasoningEfforts: efforts.filter(
							(e): e is string => typeof e === "string" && e !== "auto" && e !== "",
						),
					}
				: {}),
			contextWindow: typeof item.contextWindow === "number" ? item.contextWindow : null,
		});
	}
	return parsed;
}

function notifyOmpModelsCatalog(result: unknown, accountId?: string): void {
	if (!ompModelsCatalogObserver || !result || typeof result !== "object" || !("models" in result)) return;
	const parsed = ompAccountCatalog(result.models);
	if (parsed.length > 0) ompModelsCatalogObserver(parsed, accountId);
}

function catalog(method: "models_catalog" | "providers"): LocalHandler {
	return async (command, ctx) => {
		const retryKey = command.retryKey;
		if (
			retryKey !== undefined &&
			(method !== "providers" || typeof retryKey !== "string" || !isClaudeKeyProvider(retryKey))
		)
			throw new LocalCommandError("Invalid Claude API key provider", "invalid_params");
		const result = await ctx.bridge.request<{ claudeKeyAdditions?: ClaudeKeyAdditions }>(method, {
			forceRefresh: retryKey === undefined && command.forceRefresh === true,
			...(retryKey === undefined ? {} : { retryKey }),
		});
		if (!result?.claudeKeyAdditions) {
			enrichCatalogModelsWithAccount(result, ctx.accountId, method === "providers");
			if (method === "models_catalog") {
				notifyOmpModelsCatalog(result, ctx.accountId);
			}
			return result;
		}
		const { stamp } = result.claudeKeyAdditions;
		const saved = await extendClaudeKeyModels(result.claudeKeyAdditions).catch(() => null);
		const refreshed = await ctx.bridge.request(method, { previousKeyStamp: stamp, savedKeyStamp: saved });
		enrichCatalogModelsWithAccount(refreshed, ctx.accountId, method === "providers");
		if (method === "models_catalog") {
			notifyOmpModelsCatalog(refreshed, ctx.accountId);
		}
		return refreshed;
	};
}

export function switchAccountForModel(
	command: Record<string, unknown>,
	ctx: Pick<
		import("./types").LocalCommandContext,
		| "accountId"
		| "tabId"
		| "currentSelection"
		| "applyAccountSelection"
		| "snapshotHistoryForSwitch"
		| "waitForSwitchSettlement"
		| "invalidateAccount"
	>,
) {
	const targetAccountId =
		typeof command.accountId === "string" && command.accountId.trim() ? command.accountId.trim() : undefined;
	const modelId = typeof command.modelId === "string" ? command.modelId.trim() : "";
	if (targetAccountId && targetAccountId !== ctx.accountId && ompAccountSwitchHandler) {
		if (!modelId) return Promise.reject(new LocalCommandError("Model ID is required", "invalid_params"));
		return ompAccountSwitchHandler({
			tabId: ctx.tabId,
			accountId: targetAccountId,
			provider: typeof command.provider === "string" ? command.provider : undefined,
			modelId,
			subProvider:
				typeof command.subProvider === "string" || command.subProvider === null ? command.subProvider : undefined,
			currentSelection: ctx.currentSelection,
			applyAccountSelection: ctx.applyAccountSelection,
			snapshotHistoryForSwitch: ctx.snapshotHistoryForSwitch,
			waitForSwitchSettlement: ctx.waitForSwitchSettlement,
			invalidateAccount: ctx.invalidateAccount,
		});
	}
}

export const handlers: Record<string, LocalHandler> = {
	get_settings: (command, ctx) => {
		const backend = ctx.currentSelection?.().backend;
		if (backend && backend.kind !== "omp") return ctx.send(command);
		return ctx.bridge.request("settings_get", { paths: command.paths });
	},
	set_setting: (command, ctx) => {
		const backend = ctx.currentSelection?.().backend;
		if (backend && backend.kind !== "omp") return ctx.send(command);
		return ctx.bridge.request("settings_set", { path: command.path, value: command.value });
	},
	get_available_models: catalog("models_catalog"),
	// The core fetches and keeps them (`crates/core/src/models/release_dates.rs`); never an error, unknown dates are absent.
	get_model_release_dates: async () => (await core().call<ModelReleaseDatesResult>("models.releaseDates", {})).result,
	get_providers: catalog("providers"),
	// R7 P1-9: Route cross-account `set_model` (e.g. from a remote picker choosing another host
	// account) through the host's account switch path; same-account switches forward straight to stock OMP.
	set_model: (command, ctx) => switchAccountForModel(command, ctx) ?? ctx.send(command),
	login_cancel: async command => cancelBrowserLogin(z.string().url().parse(command.url)),
	// One account goes through stock `logout`; the whole provider only when asked for explicitly.
	logout: async (command, ctx) => {
		const providerId = providerIdParam.parse(command.providerId);
		if (command.all === true) return ctx.bridge.request("provider_logout", { providerId });
		const credentialId = z.number().int().parse(command.credentialId);
		return ctx.send({ type: "logout", providerId, credentialId });
	},
	set_claude_key_enabled: async (command, ctx) =>
		ctx.bridge.request("claude_key_enabled", {
			providerId: providerIdParam.refine(isClaudeKeyProvider).parse(command.providerId),
			enabled: z.boolean().parse(command.enabled),
		}),
	pin_provider_account: async (command, ctx) =>
		ctx.bridge.request("provider_account_pin", {
			providerId: providerIdParam.parse(command.providerId),
			credentialId: z.number().int().parse(command.credentialId),
		}),
	get_provider_accounts: async (command, ctx) => {
		const providerId = providerIdParam.parse(command.providerId);
		const [stock, usage] = await Promise.allSettled([
			ctx.send<{ accounts: StockLogoutAccount[] }>({ type: "get_logout_accounts", providerId }),
			withDeadline(
				ctx.bridge.request<BridgeProviderAccounts>("provider_accounts", {
					providerId,
					refresh: command.refresh === true,
				}),
				ACCOUNT_QUOTA_WAIT_MS,
			),
		]);
		if (stock.status === "rejected") throw stock.reason;
		if (usage.status === "fulfilled" && usage.value) {
			return mergeProviderAccounts(providerId, stock.value.accounts, usage.value);
		}
		const usageError =
			usage.status === "fulfilled"
				? `The quota read took over ${ACCOUNT_QUOTA_WAIT_MS / 1000} s`
				: usage.reason instanceof Error
					? usage.reason.message
					: String(usage.reason);
		return mergeProviderAccounts(providerId, stock.value.accounts, undefined, usageError);
	},
	// Through the tab's own bridge, so a paired host's tab spends the host's account.
	redeem_reset_pass: async (command, ctx) =>
		ctx.bridge.request<ResetPassRedeemResult>("reset_pass_redeem", {
			providerId: providerIdParam.parse(command.providerId),
			credentialId: z.number().int().parse(command.credentialId),
			creditId: z.string().min(1).optional().parse(command.creditId),
		}),
	// Also feeds the core's usage book (src/main/usage-book.ts) before the page sees the answer, so a re-read of the
	// overview after it lands has it.
	get_usage: (command, ctx) =>
		readUsageIntoBook(ctx.accountId, () => ctx.bridge.request("usage", { refresh: command.refresh === true })),
	get_model_roles: (command, ctx) => ctx.bridge.request("model_roles", { compact: command.compact === true }),
	set_model_role: (command, ctx) =>
		ctx.bridge.request("model_role_set", { role: command.role, modelId: command.modelId ?? null }),
	get_compaction_points: (command, ctx) =>
		ctx.bridge.request("compaction_points", command.selector === undefined ? {} : { selector: command.selector }),
	compaction_limits: (command, ctx) => ctx.bridge.request("compaction_limits", command),
	set_output_style: async (command, ctx) =>
		ctx.bridge.request("output_style_set", { style: z.object({ style: z.string() }).parse(command).style }),
	// The draft holds stock's idle compaction and idle recap back (gui-bridge idle-maintenance.ts).
	set_idle_compaction_draft: async (command, ctx) =>
		ctx.bridge.request("idle_maintenance_draft", { empty: z.object({ empty: z.boolean() }).parse(command).empty }),
	// Reads go to the stock helper's one handle on the history.db every omp on this computer writes: never through the
	// tab's omp, whose thread is busy mid-turn (stock-helper/history.ts). The write stays there, for the session id.
	history_recent: async command => stockHelperRequest("history.recent", historyRead.parse(command)),
	history_search: async command => stockHelperRequest("history.search", historySearch.parse(command)),
	history_record: (command, ctx) => ctx.bridge.request("history_record", command),
};
