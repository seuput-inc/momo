/**
 * Settings, model catalog, providers, usage and model roles over the live
 * session. Ported from the fork's rpc-extensions.ts / rpc-model-roles.ts /
 * rpc-mode.ts (settings, catalog, logout cases). Wire shapes match
 * `src/shared/rpc-types.ts` (SettingsSchemaResult, ProvidersResult, …).
 *
 * Stock modules load where an action uses them: this module serves many capabilities (capabilities.ts), and a
 * vanished stock export must cost only the actions that call it.
 */

import * as fs from "node:fs";
import * as path from "node:path";
import type { UsageLimit, UsageReport } from "@oh-my-pi/pi-ai";
import type { AgentSession } from "@oh-my-pi/pi-coding-agent/session/agent-session";
import type { AccountCredits, ModelInfo } from "../../src/shared/rpc-types";
import { accountCredits, creditKind, creditLimitId, creditsInRaw, rawCredits } from "./account-credits";
import { matchReportAccount, type StoredAccount } from "./accounts-core";
import { requireFn } from "./capabilities";
import {
	discoverClaudeKeys,
	keyAdditionsSaved,
	keyContextWindow,
	keyDiscoveryStates,
	keyOffer,
} from "./claude-key-catalog";
import { isClaudeKeyProvider } from "./claude-key-id";
import { pickerAccounts, refreshForeignCatalog, wireModel } from "./codex-picker";
import { creditSpendEnabled } from "./credit-spend-core";
import { guard, probe } from "./health";
import { lastFetchedCredits, lastReports, showReport } from "./last-reports";
import { availableLoginProviders } from "./login-providers";
import { compactModelRoles } from "./model-role-contracts";
import { releaseDelegationForWrite } from "./modes/delegation";
import { MOMO_ROLES } from "./momo-role-contracts";
import { type RoleSettings, readRolePicks, roleConfigured, settleMomoRoles, writeRolePick } from "./momo-roles";
import { asRecord, requiredString } from "./params";
import { type ResetPasses, shapeResetPasses } from "./reset-passes-core";
import { effectiveMomoRole, effectiveRole, type RoleStock } from "./role-effective";
import { shownRoleValue, storedRoleValue } from "./role-values";
import {
	byPath,
	provenanceReader,
	type SettingsLayers,
	type StockSettingHandle,
	type StockSettingsCatalog,
	settingsSchemaOf,
	settingValuesOf,
} from "./settings-core";
import { heldDefaultNotes, releaseThinkingDefaultFor, syncThinkingDefault } from "./thinking-default";
import type { BridgeEnv, BridgeMethods } from "./types";
import { usageStanding } from "./usage-standing";

type Rec = Record<string, unknown>;

// ============================================================================
// Settings
// ============================================================================

interface SettingLike {
	id: string;
	segments: readonly string[];
	type: string;
	default: unknown;
	enumValues?: readonly string[];
	ui?: Rec & { options?: unknown };
	isCredential?: boolean;
	definition?: Rec;
	get(scope: unknown): unknown;
	set(scope: unknown, value: unknown): void;
	assertWritable?(value: unknown): void;
	/** Runtime-only layer (not persisted); stock 18.7+. */
	override?(scope: unknown, value: unknown): void;
	clearOverride?(scope: unknown): void;
	/** Whether the environment or any settings layer sets this value. */
	isConfigured?(scope: unknown): boolean;
}

// ============================================================================
// Image generation: on whenever a connected account can make images
// ============================================================================

const IMAGE_SETTING = "generate_image.enabled";
/** Settings instances whose image-tool switch this bridge holds as a runtime override. */
const autoImageOverrides = new WeakSet<object>();

/**
 * Stock ships `generate_image` off. While the user has not decided either way
 * (no layer configures the setting) and an image model is reachable with the
 * user's credentials (e.g. a ChatGPT login brings `openai-codex/gpt-image-2`),
 * hold it on as a runtime override: never written to config.yml, dropped again
 * when the last image model goes away, and released the moment the user sets it
 * in Settings. Stock's tool-gate listener adds or removes the tool live.
 */
export async function syncImageGeneration(session: AgentSession): Promise<void> {
	const [{ lookup }, { roleCandidatePool }] = await Promise.all([
		import("./omp/pi-coding-agent/config/registry"),
		import("./omp/pi-coding-agent/config/model-roles"),
	]);
	const setting = lookup(IMAGE_SETTING) as unknown as SettingLike | undefined;
	if (
		!setting ||
		typeof setting.override !== "function" ||
		typeof setting.clearOverride !== "function" ||
		typeof setting.isConfigured !== "function"
	)
		return;
	const scope = session.settings as unknown as object;
	const reachable = roleCandidatePool("image", session.settings, session.modelRegistry).length > 0;
	if (autoImageOverrides.has(scope)) {
		if (reachable) return;
		setting.clearOverride(scope);
		autoImageOverrides.delete(scope);
		return;
	}
	if (!reachable || setting.isConfigured(scope)) return;
	setting.override(scope, true);
	autoImageOverrides.add(scope);
}

/** The user's own write replaces an automatic choice (image tool, thinking default, delegation strength) instead of hiding under it. */
async function releaseAutoOverride(session: AgentSession, setting: SettingLike): Promise<void> {
	const scope = session.settings as unknown as object;
	await releaseThinkingDefaultFor(setting.id, scope);
	await releaseDelegationForWrite(setting.id, scope);
	if (setting.id !== IMAGE_SETTING || !autoImageOverrides.has(scope)) return;
	setting.clearOverride?.(scope);
	autoImageOverrides.delete(scope);
}

interface CredentialsLike {
	generation: number;
	reload(): Promise<void>;
	onGeneration?(listener: (generation: number) => void): () => void;
}

/** Credential stores already watched (one listener per process, whatever the session). */
const watchedCredentials = new WeakSet<object>();

/** Re-read the catalog after a login/logout, then follow it. */
async function followCredentials(session: AgentSession): Promise<void> {
	const registry = session.modelRegistry;
	registry.refreshInBackground("online-if-uncached");
	await registry.awaitBackgroundRefresh();
	await syncImageGeneration(session);
}

/**
 * Connecting an account turns image generation on without a restart, wherever
 * the login happened: a login in this omp (`/login`, Settings in this tab) bumps
 * the credential generation, which we watch; a login in another tab's omp is
 * only on disk, so main asks every tab to re-read (`image_generation_sync`).
 */
export async function refreshImageGeneration(session: AgentSession): Promise<void> {
	const credentials = session.modelRegistry.authStorage.credentials as unknown as CredentialsLike;
	if (!watchedCredentials.has(credentials) && typeof credentials.onGeneration === "function") {
		watchedCredentials.add(credentials);
		credentials.onGeneration(() => {
			void followCredentials(session).catch(() => {});
		});
	}
	const before = credentials.generation;
	await credentials.reload();
	// reload() bumps the generation when the store changed, and the watcher follows.
	if (credentials.generation === before) await syncImageGeneration(session);
}

interface SettingsLike extends SettingsLayers {
	flush?(): Promise<void>;
}

async function globalConfigPath(): Promise<string> {
	const { getAgentDir, MAIN_CONFIG_FILENAMES } = await import("./omp/pi-utils");
	const dir = getAgentDir();
	const files = MAIN_CONFIG_FILENAMES.map(name => path.join(dir, name));
	return files.find(file => fs.existsSync(file)) ?? files[0];
}

async function settingsSchema(session: AgentSession) {
	await syncThinkingDefault(session.settings);
	const [{ orderedSettings }, { SETTING_TABS, TAB_GROUPS }, { SETTINGS_PAGES }, globalPath] = await Promise.all([
		import("./omp/pi-coding-agent/config/all-settings"),
		import("./omp/pi-coding-agent/config/settings-defs"),
		import("./omp/pi-coding-agent/ui/overlays/settings/pages"),
		globalConfigPath(),
	]);
	const catalog = { orderedSettings, SETTING_TABS, TAB_GROUPS, SETTINGS_PAGES } as unknown as StockSettingsCatalog;
	return settingsSchemaOf(catalog, session.settings as unknown as SettingsLike, globalPath, heldDefaultNotes());
}

function advisorState(session: AgentSession): { advisorEnabled?: boolean; advisorActive?: boolean } {
	const advisor = session as unknown as { isAdvisorEnabled?(): boolean; isAdvisorActive?(): boolean };
	return {
		...(typeof advisor.isAdvisorEnabled === "function" ? { advisorEnabled: advisor.isAdvisorEnabled() } : {}),
		...(typeof advisor.isAdvisorActive === "function" ? { advisorActive: advisor.isAdvisorActive() } : {}),
	};
}

// The global preference exists even on fixed-window models. Only stock knows whether the
// current model has a larger window after applying catalog overrides.
async function extendedContextState(env: BridgeEnv, session: AgentSession) {
	if ((await probe(env, ["extendedContext"])).length) return;
	const model = session.model;
	if (!model) return;
	try {
		const tiers = session.modelRegistry.contextWindowTiers(model);
		return {
			extendedContextModel: `${model.provider}/${model.id}`,
			extendedContextSupported:
				!!tiers &&
				Number.isSafeInteger(tiers.standard) &&
				Number.isSafeInteger(tiers.extended) &&
				tiers.standard > 0 &&
				tiers.extended > tiers.standard,
		};
	} catch {
		// A catalog lookup failure must leave the other settings readable.
		return;
	}
}

async function getSettings(env: BridgeEnv, paths: string[] | undefined) {
	const session = env.session();
	await syncThinkingDefault(session.settings);
	const { lookup } = await import("./omp/pi-coding-agent/config/registry");
	// Stock's whole list only when the caller names no path.
	const ids =
		paths ?? (await import("./omp/pi-coding-agent/config/all-settings")).orderedSettings().map(setting => setting.id);
	return {
		...settingValuesOf(
			ids,
			id => lookup(id) as unknown as StockSettingHandle | undefined,
			session.settings as unknown as SettingsLike,
			await globalConfigPath(),
		),
		...advisorState(session),
		...(ids.includes("extendedContext") ? await extendedContextState(env, session) : undefined),
	};
}

async function setSetting(
	env: BridgeEnv,
	session: AgentSession,
	id: string,
	value: unknown,
	update?: (current: unknown) => unknown,
) {
	const { lookup } = await import("./omp/pi-coding-agent/config/registry");
	const setting = lookup(id) as unknown as SettingLike | undefined;
	if (!setting) throw new Error(`Unknown setting path: ${id}`);
	// `undefined` removes the global override (stock `Setting.set` unsets it); stock
	// `assertWritable` rejects it as a value, so only a real value is validated.
	if (!update && value !== undefined) setting.assertWritable?.(value);
	await releaseAutoOverride(session, setting);
	if (update) {
		value = update(setting.get(session.settings));
		setting.assertWritable?.(value);
	}
	setting.set(session.settings, value);
	const settings = session.settings as unknown as SettingsLike;
	const intended = settings.overlayLayers && byPath(settings.overlayLayers().global, setting.segments);
	await settings.flush?.();
	// Stock's save skips a change it takes for stale after an external config.yml
	// edit and adopts the file, so the write silently reverts. Its own previous
	// write has tripped that check on Windows; the user's edit is the newest, so
	// apply it once more against the file as it now is.
	if (settings.overlayLayers && !Bun.deepEquals(byPath(settings.overlayLayers().global, setting.segments), intended)) {
		setting.set(session.settings, value);
		await settings.flush?.();
	}
	// A reset (`undefined`) leaves the thinking level unset again: Momo's default returns.
	await syncThinkingDefault(session.settings);
	env.emit({ type: "config_update", model: session.model, thinkingLevel: session.thinkingLevel });
	const provenance = provenanceReader(settings, await globalConfigPath());
	return {
		path: id,
		value: setting.get(session.settings),
		savedValue: value,
		provenance: provenance(setting),
		...(id === "advisor.enabled" ? advisorState(session) : {}),
	};
}

// ============================================================================
// Model catalog / providers
// ============================================================================

const DISCOVERY_WAIT_MS = 4_000;
// A forced model read must finish before a paired picker reloads its host's
// accounts. Match the registry's discovery budget within the command timeout.
const MANUAL_MODEL_WAIT_MS = 20_000;
/** Monotonic across sidecar restarts too: the renderer drops snapshots older than the last applied one. */
let lastGeneration = 0;
const nextGeneration = () => {
	lastGeneration = Math.max(lastGeneration + 1, Date.now());
	return lastGeneration;
};
let watchedRefresh: Promise<void> | undefined;

function discoveryStates(session: AgentSession) {
	const registry = session.modelRegistry as unknown as {
		getDiscoverableProviders?(): string[];
		getProviderDiscoveryState?(provider: string): Rec | undefined;
	};
	const keys = keyDiscoveryStates(session);
	if (typeof registry.getDiscoverableProviders !== "function") return keys;
	const states: Rec[] = [];
	for (const provider of registry.getDiscoverableProviders()) {
		if (keys.some(state => state.provider === provider)) continue;
		const state = registry.getProviderDiscoveryState?.(provider);
		if (!state) continue;
		states.push({
			provider,
			status: state.status,
			optional: state.optional === true,
			stale: state.stale === true,
			...(typeof state.fetchedAt === "number" ? { fetchedAt: state.fetchedAt } : {}),
			models: Array.isArray(state.models) ? state.models : [],
			...(typeof state.error === "string" ? { error: state.error } : {}),
		});
	}
	return keys.length ? [...states, ...keys] : states;
}

async function catalogSnapshot(session: AgentSession, refreshPending: boolean) {
	const generation = nextGeneration();
	const rows = session.getAvailableModels();
	const accounts = await pickerAccounts(session, rows);
	const boundAccountId = process.env.MOMO_ACCOUNT_ID?.trim() || undefined;
	return {
		models: rows.flatMap<ModelInfo>(model => {
			const offered = keyOffer(session, model);
			if (offered === false) return [];
			const row = wireModel(model, accounts);
			const withAccount = boundAccountId ? { ...row, accountId: boundAccountId } : row;
			if (!offered) return [withAccount];
			return [
				{
					...withAccount,
					contextWindow: keyContextWindow(session, model),
					pickerAvailability: "account-verified" as const,
				},
			];
		}),
		discoveryStates: discoveryStates(session),
		refreshPending,
		generation,
	};
}

async function buildProviders(session: AgentSession) {
	const [oauth, { isManagedMCPOAuthCredentialId }, { lookup }] = await Promise.all([
		import("./omp/pi-ai/oauth"),
		import("./omp/pi-coding-agent/mcp/oauth-flow"),
		import("./omp/pi-coding-agent/config/registry"),
	]);
	const authStorage = session.modelRegistry.authStorage;
	const loginProviders = availableLoginProviders(oauth, authStorage.credentials);
	const loginIds = new Set(loginProviders.map(provider => provider.id));
	const loginNameById = new Map(loginProviders.map(provider => [provider.id, provider.name]));
	const modelCount = new Map<string, number>();
	for (const model of session.getAvailableModels()) {
		const available = keyOffer(session, model) !== false;
		modelCount.set(model.provider, (modelCount.get(model.provider) ?? 0) + (available ? 1 : 0));
	}
	const ids = new Set<string>([...modelCount.keys(), ...loginIds]);
	const stored = new Set<string>();
	try {
		// An MCP server's sign-in shares the store (its provider column is the credential id): no model provider.
		for (const credential of authStorage.credentials.list()) {
			if (isManagedMCPOAuthCredentialId(credential.provider)) continue;
			ids.add(credential.provider);
			stored.add(credential.provider);
		}
	} catch {
		// Credential listing is best-effort; providers with models still show.
	}
	const disabled = new Set((lookup("disabledProviders")?.get(session.settings) as string[] | undefined) ?? []);
	for (const id of disabled) if (isClaudeKeyProvider(id)) ids.add(id);
	const providers = [...ids].map(id => {
		const authenticated = authStorage.keys.source(id) !== undefined;
		const identity = authenticated ? authStorage.oauth.identity(id, session.sessionId) : undefined;
		return {
			id,
			name: loginNameById.get(id) ?? id,
			authenticated,
			authKind: authenticated ? (identity ? "oauth" : "apikey") : undefined,
			account: identity?.email ?? identity?.accountId,
			loginAvailable: loginIds.has(id),
			storedCredentials: stored.has(id),
			disabled: disabled.has(id),
			baseUrl: session.modelRegistry.getProviderBaseUrl(id),
			modelCount: modelCount.get(id) ?? 0,
		};
	});
	providers.sort((a, b) => {
		if (a.authenticated !== b.authenticated) return a.authenticated ? -1 : 1;
		return b.modelCount - a.modelCount;
	});
	return providers;
}

async function emitCatalogUpdate(env: BridgeEnv, session: AgentSession): Promise<void> {
	// Logins, logouts and settled refreshes all land here: the image tool follows.
	await syncImageGeneration(session);
	const providers = await buildProviders(session);
	env.emit({ type: "model_catalog_update", ...(await catalogSnapshot(session, false)), providers });
}

/** Push the catalog once a refresh that outlived the bounded wait settles (fork `watchCatalogRefresh`). */
function watchRefresh(env: BridgeEnv, session: AgentSession, refresh: Promise<void>): void {
	if (watchedRefresh === refresh) return;
	watchedRefresh = refresh;
	void refresh
		.catch(() => undefined)
		.finally(() => {
			if (watchedRefresh === refresh) watchedRefresh = undefined;
			// Session gone (switch/shutdown): the next catalog read reports the state.
			return emitCatalogUpdate(env, session).catch(() => undefined);
		});
}

// Stock get_available_models blocks on refresh; this richer bounded catalog is required for responsive GUI discovery.
async function refreshCatalog(env: BridgeEnv, session: AgentSession, params: Rec, modelRead = false) {
	if (typeof params.previousKeyStamp === "string") {
		const stamp = typeof params.savedKeyStamp === "string" ? params.savedKeyStamp : null;
		await keyAdditionsSaved(session, params.previousKeyStamp, stamp);
		return catalogSnapshot(session, session.modelRegistry.isBackgroundRefreshPending());
	}
	if (typeof params.retryKey === "string") {
		const additions = await discoverClaudeKeys(session, false, params.retryKey);
		const snapshot = await catalogSnapshot(session, session.modelRegistry.isBackgroundRefreshPending());
		return additions ? { ...snapshot, claudeKeyAdditions: additions } : snapshot;
	}
	const forceRefresh = params.forceRefresh === true;
	const registry = session.modelRegistry;
	const credentials = registry.authStorage.credentials;
	const before = credentials.generation;
	await credentials.reload();
	const authChanged = credentials.generation !== before;
	const online = forceRefresh || authChanged;
	const joined = online && registry.isBackgroundRefreshPending();
	registry.refreshInBackground(online ? "online" : "online-if-uncached");
	const refresh = registry
		.awaitBackgroundRefresh()
		.then(() => refreshForeignCatalog(session, online && !joined, joined));
	const timeout = Promise.withResolvers<false>();
	const manual = modelRead && forceRefresh;
	const timer = setTimeout(() => timeout.resolve(false), manual ? MANUAL_MODEL_WAIT_MS : DISCOVERY_WAIT_MS);
	const completed = await Promise.race([
		refresh.then(
			() => true,
			error => {
				if (manual) throw error;
				return true;
			},
		),
		timeout.promise,
	]).finally(() => clearTimeout(timer));
	if (!completed) watchRefresh(env, session, refresh);
	await syncImageGeneration(session);
	const additions = await discoverClaudeKeys(session, forceRefresh);
	const snapshot = await catalogSnapshot(session, !completed);
	return additions ? { ...snapshot, claudeKeyAdditions: additions } : snapshot;
}

// ============================================================================
// Usage
// ============================================================================

/** Stock's reading of a limit, bound once per read: shaping a list of limits stays synchronous. */
async function limitShaper() {
	const { resolveUsedFraction } = await import("./omp/pi-ai");
	return (limit: UsageLimit, credits?: AccountCredits) => {
		// A balance is no window: Factory's `used: 0` against itself would read as a 0 % gauge.
		const balance = creditKind(limit.id) === "balance";
		return {
			id: credits && creditLimitId(limit) === credits.limitId ? credits.limitId : limit.id,
			label: limit.label,
			...(balance
				? {}
				: {
						usedFraction: resolveUsedFraction(limit),
						used: limit.amount.used,
						limit: limit.amount.limit,
						remainingFraction: limit.amount.remainingFraction,
					}),
			unit: limit.amount.unit,
			windowId: limit.window?.id ?? limit.scope.windowId,
			windowLabel: limit.window?.label,
			resetsAt: limit.window?.resetsAt,
			status: limit.status,
			notes: limit.notes,
		};
	};
}

/** Lazy loading isolates a missing reset export from the other usage/account features. */
async function resetProjector(
	env: BridgeEnv,
): Promise<((report: UsageReport, account: StoredAccount | undefined) => ResetPasses | undefined) | undefined> {
	if ((await probe(env, ["resetPasses"])).length > 0) return undefined;
	const { toResetUsageAccounts } = await import("./omp/pi-coding-agent/slash-commands/helpers/reset-usage");
	return (report, account) => {
		if (!report.resetCredits) return undefined;
		const [selected] = toResetUsageAccounts([
			{
				...report.resetCredits,
				provider: report.provider,
				credentialId: account?.credentialId ?? 0,
				...account,
				active: account?.active ?? false,
				credits: report.resetCredits.credits ?? [],
			},
		]);
		return shapeResetPasses(selected, report.resetCredits.credits ?? []);
	};
}

/**
 * The least time between two credit fetches of a provider that only a fetch's `raw` can read the credits from
 * (ChatGPT's balance), outside an explicit refresh. Claude's usage endpoint answers 429 for a minute after a burst
 * (pi-ai usage/claude.ts `FAILURE_BACKOFF_MS`), so repeated reads would spend the account's probes for nothing.
 */
const REFRESH_FRESH_MS = 60_000;

/** `UsageReport` in src/shared/rpc-types.ts, minus the limits' shape this module owns (shapeLimit). */
interface WireUsageReport {
	provider: string;
	fetchedAt: number;
	limits: Rec[];
	resetAt?: number;
	limitedUntil?: number;
	planSpentUntil?: number;
	credits?: AccountCredits;
	notes?: string[];
	/** The account's paid plan ("Max 20x"), when stock resolved one (`metadata.subscriptionPlan`). */
	plan?: string;
	account?: string;
	credentialId?: number;
	active?: boolean;
	lastUsedAt?: number;
	resetPasses?: ResetPasses;
	/** Why this session is on this account: the rotation's last decision (see UsageReport.rotation). */
	rotation?: { why: string; moved: boolean; phase: string; at: number };
}

/**
 * When the account last served a request, from the three signals stock and the GUI keep: the pin of this session
 * (`lastUsedAtMs`), the response headers stock merged into the account's report (`headersUpdatedAt`, shared by
 * every omp through stock's cache) and even rotation's ledger of assignments. Undefined when none names it.
 */
function lastUsedAt(
	report: UsageReport,
	account: StoredAccount | undefined,
	assigned: ReadonlyMap<number, number>,
): number | undefined {
	const headers = report.metadata?.headersUpdatedAt;
	const times = [
		account?.lastUsedAtMs,
		typeof headers === "number" ? headers : undefined,
		account ? assigned.get(account.credentialId) : undefined,
	].filter((time): time is number => typeof time === "number" && Number.isFinite(time));
	return times.length > 0 ? Math.max(...times) : undefined;
}

/** A report's wire shape, with stock's helpers bound once per read (as {@link limitShaper}). */
async function reportShaper() {
	const [shapeLimit, { usageResetAtMs }, { formatActiveAccountLabel }] = await Promise.all([
		limitShaper(),
		import("./omp/pi-ai/auth/usage-report"),
		import("./omp/pi-coding-agent/slash-commands/helpers/active-oauth-account"),
	]);
	return (
		report: UsageReport,
		account: StoredAccount | undefined,
		projectReset: ((report: UsageReport, account: StoredAccount | undefined) => ResetPasses | undefined) | undefined,
		assigned: ReadonlyMap<number, number>,
	): WireUsageReport => {
		const resetPasses = projectReset?.(report, account);
		const usedAt = lastUsedAt(report, account, assigned);
		const now = Date.now();
		const standing = usageStanding(report, { now, creditSpend: creditSpendEnabled(), resetAtMs: usageResetAtMs });
		// ChatGPT's balance is only in a fetch's `raw`: this read's, else the account's last fetch through this bridge.
		const credits =
			accountCredits(report.limits, account ? report : undefined) ??
			rawCredits(report.provider, report.raw) ??
			(account ? lastFetchedCredits(report.provider, account.credentialId) : undefined) ??
			undefined;
		// Stock's `usageSubscriptionPlan` reads the same field; its module (`@oh-my-pi/pi-ai` `usage.ts`) is the package
		// root's, which the bridge reaches only through a bundled path, so the one string is read here.
		const plan = typeof report.metadata?.subscriptionPlan === "string" ? report.metadata.subscriptionPlan.trim() : "";
		return {
			provider: report.provider,
			fetchedAt: report.fetchedAt,
			limits: report.limits.map(limit => shapeLimit(limit, credits)),
			...(plan ? { plan } : {}),
			// When every exhausted window has reset (stock's own rule, every row): what a wait for a limit reads.
			resetAt: usageResetAtMs(report.limits, now),
			...standing,
			...(credits ? { credits } : {}),
			notes: report.notes,
			account:
				formatActiveAccountLabel(account) ??
				(account ? `#${account.credentialId}` : formatActiveAccountLabel(report.metadata)),
			...(account ? { credentialId: account.credentialId } : {}),
			...(account?.active ? { active: true } : {}),
			...(usedAt !== undefined ? { lastUsedAt: usedAt } : {}),
			...(resetPasses ? { resetPasses } : {}),
		};
	};
}

/**
 * One report per stored account; each keeps the identity its own metadata
 * names. `refresh` is stock's user-requested refresh (`omp usage invalidate`)
 * for every provider with a report, whatever its age: a person pressing
 * Refresh sees the fresh result at once. Its cache goes and stock probes its
 * accounts again, one after another. An account left without a report shows
 * its last one (`lastReports`).
 */
async function usage(env: BridgeEnv, session: AgentSession, refresh: boolean) {
	const reports: WireUsageReport[] = [];
	const [shapeReport, { reportMatchesActiveAccount }] = await Promise.all([
		reportShaper(),
		import("./omp/pi-coding-agent/slash-commands/helpers/active-oauth-account"),
	]);
	try {
		const authStorage = session.modelRegistry.authStorage;
		const projectReset = await resetProjector(env).catch(() => undefined);
		// Dynamic on purpose (as resetProjector): account-rotation.ts needs omp internals a static import would make
		// settings.ts depend on; an omp lacking them just contributes no assignment times or decision.
		const rotation = await import("./account-rotation").catch(() => undefined);
		const ledger = rotation?.ledgerAssignedAt;
		const assignedOf = (provider: string, accounts: readonly StoredAccount[]): ReadonlyMap<number, number> => {
			try {
				return ledger?.(provider, accounts) ?? new Map();
			} catch {
				return new Map();
			}
		};
		let raw = (await session.fetchUsageReports()) ?? [];
		// A person's refresh is answered at once: every provider's cache goes, whatever the age of its report. The
		// refresh is explicit only (the button; the poll never sets it), so it stays as bounded as the clicks.
		const stale = new Set(refresh ? raw.map(report => report.provider) : []);
		if (stale.size > 0) {
			for (const provider of stale) await authStorage.usage.invalidate(provider);
			raw = (await session.fetchUsageReports()) ?? [];
		}
		const reportCount = new Map<string, number>();
		for (const report of raw) reportCount.set(report.provider, (reportCount.get(report.provider) ?? 0) + 1);
		const accountsByProvider = new Map<string, StoredAccount[]>();
		const accountsOf = (provider: string) => {
			let accounts = accountsByProvider.get(provider);
			if (!accounts) {
				accounts = authStorage.oauth.accounts(provider, session.sessionId);
				accountsByProvider.set(provider, accounts);
			}
			return accounts;
		};
		const shown = new Set<string>();
		for (const report of raw) {
			const account = matchReportAccount(
				report,
				accountsOf(report.provider),
				reportCount.get(report.provider) ?? 0,
				reportMatchesActiveAccount,
				typeof report.metadata?.accountId === "string" ? report.metadata.accountId : undefined,
			);
			if (account) {
				showReport(report.provider, account.credentialId, report);
				shown.add(`${report.provider}\0${account.credentialId}`);
			}
			reports.push(
				shapeReport(report, account, projectReset, assignedOf(report.provider, accountsOf(report.provider))),
			);
		}
		for (const key of lastReports.keys()) {
			if (shown.has(key)) continue;
			const [provider = "", id] = key.split("\0");
			const account = accountsOf(provider).find(entry => entry.credentialId === Number(id));
			const last = account && showReport(provider, account.credentialId, null);
			if (last) reports.push(shapeReport(last, account, projectReset, assignedOf(provider, accountsOf(provider))));
		}
		// Why this session is on its account, from the rotation core's last decision (none before its first turn).
		const decision = rotation?.decisionOf(session.sessionId);
		if (decision) {
			for (const report of reports) {
				if (report.active) {
					report.rotation = { why: decision.why, moved: decision.moved, phase: decision.phase, at: decision.at };
				}
			}
		}
	} catch {
		// Provider usage fetch is best-effort; local session tallies always answer.
	}
	const stats = session.sessionManager.getUsageStatistics();
	return {
		reports,
		// The Credit use of the omp that read them: whether the plans its reports show used up are run on credits here.
		creditSpend: creditSpendEnabled(),
		session: {
			input: stats.input,
			output: stats.output,
			cacheRead: stats.cacheRead,
			cacheWrite: stats.cacheWrite,
			totalTokens: stats.totalTokens,
			orchestrationTokens: stats.orchestrationInput + stats.orchestrationOutput + stats.orchestrationCacheRead,
			premiumRequests: stats.premiumRequests,
			cost: stats.cost,
		},
	};
}

/** Stock `UsageService.report` (one stored credential); not on the `UsageApi` interface. */
interface CredentialUsageReporter {
	report(provider: string, credential: unknown, options?: { baseUrl?: string }): Promise<UsageReport | null>;
}

/** When providerAccounts last fetched a provider for the credits of its `raw`, per provider. */
const creditsFetchedAt = new Map<string, number>();

type IdentityKeyResolver = (provider: string, credential: { type: string }) => string | null;

/**
 * Stock `resolveCredentialIdentityKey` (exported since omp 18.8.1, with
 * `task.agentAccountPools`), or `undefined` on an omp without account pools.
 * Loaded lazily: a static import of the missing export would fail this whole
 * module on older omp.
 */
async function identityKeyResolver(env: BridgeEnv): Promise<IdentityKeyResolver | undefined> {
	if ((await probe(env, ["accountPools"])).length > 0) return undefined;
	// The package root: omp's bundle does not export `pi-ai/auth-storage`, whose import would be a second copy.
	const auth: Rec = await import("./omp/pi-ai");
	const resolve = auth.resolveCredentialIdentityKey;
	return typeof resolve === "function"
		? (provider, credential) => {
				const key: unknown = resolve(provider, credential);
				return typeof key === "string" && key ? key : null;
			}
		: undefined;
}

/**
 * Per-account quota and health for one login provider: what stock RPC lacks
 * next to `get_logout_accounts` (main joins the two by credentialId). Health
 * is stock's own view (`health.model`): an account blocked by a usage limit is
 * `depleted` with `resetsAt` = when stock tries it again. On an omp with
 * account pools each account also carries its token-free identity key (the
 * string `omp usage accounts` prints; `null` for an API key or an OAuth
 * account without identity) and the result names the credential provider id
 * pools are keyed by. An account whose report lists saved rate-limit resets
 * carries them as `resetPasses` (reset-passes-core.ts), one with money or
 * credits left carries it as `credits` (account-credits.ts).
 */
async function providerAccounts(env: BridgeEnv, session: AgentSession, loginProviderId: string, refresh: boolean) {
	const [{ getOAuthCredentialProvider }, shapeLimit] = await Promise.all([import("./omp/pi-ai/oauth"), limitShaper()]);
	const provider = getOAuthCredentialProvider(loginProviderId);
	const authStorage = session.modelRegistry.authStorage;
	await authStorage.credentials.reload();
	const [identityKey, projectReset] = await Promise.all([
		identityKeyResolver(env),
		resetProjector(env).catch(() => undefined),
	]);
	const sessionId = session.sessionId;
	// Stock keys its per-credential usage cache by base URL. fetchUsageReports, the
	// rate-limit headers every response feeds in, and credential selection all read
	// the provider's base URL; without it these reads hit a separate `default` entry
	// that no turn ever refreshes (stale quotas, and a second upstream probe).
	const baseUrl = session.modelRegistry.getProviderBaseUrl(provider);
	const pinned = authStorage.oauth.accounts(provider, sessionId).find(account => account.active)?.credentialId;
	const rows = authStorage.credentials.list(provider);
	const reporter = authStorage.usage as unknown as CredentialUsageReporter;
	const read = async (row: (typeof rows)[number]) =>
		showReport(provider, row.id, await reporter.report(provider, row.credential, { baseUrl }).catch(() => null));
	// `refresh`, as usage() explains: a person's refresh drops the provider's cache whatever the age of its reports. A
	// provider whose credits are only in a fetch's `raw` (ChatGPT) is fetched whatever `refresh` says while no fetch
	// of one of its accounts passed through this bridge (stock's cache, filled by a turn or another omp, answered), at
	// most once per REFRESH_FRESH_MS: its credits would otherwise wait for the next refresh.
	const now = Date.now();
	const viaRaw = creditsInRaw(provider);
	if (refresh || viaRaw) {
		const reports = await Promise.all(rows.map(read));
		const stale = refresh && rows.length > 0;
		// An account with no report has nothing to read credits from.
		const unread =
			viaRaw &&
			rows.some((row, index) => reports[index] && lastFetchedCredits(provider, row.id) === undefined) &&
			now - (creditsFetchedAt.get(provider) ?? 0) >= REFRESH_FRESH_MS;
		if (stale || unread) {
			creditsFetchedAt.set(provider, now);
			await authStorage.usage.invalidate(provider);
			// One after another, as stock's aggregate read probes an invalidated provider, and each through `read`:
			// only the caller of a fetch gets its `raw`.
			for (const row of rows) await read(row);
		}
	}
	const health = await authStorage.health
		.model(provider, {
			baseUrl,
			modelId: session.model?.provider === provider ? session.model.id : undefined,
			sessionId,
			// Not finite: stock applies the configured default reserve (`retry.usageReservePct`).
			reserveFraction: Number.NaN,
		})
		.catch(() => ({ state: "unknown" as const, accounts: [] }));
	const healthById = new Map(health.accounts.map(account => [account.credentialId, account]));
	// After `health.model`, these reads answer from stock's per-credential usage cache.
	const accounts = await Promise.all(
		rows.map(async row => {
			const report = await read(row);
			const accountHealth = healthById.get(row.id);
			// The credits are said once, as `credits`, never as a quota window.
			const credits = report
				? (accountCredits(report.limits, row.credential.type === "oauth" ? report : undefined) ??
					lastFetchedCredits(provider, row.id) ??
					undefined)
				: undefined;
			const limits = report
				? report.limits
						.filter(limit => creditLimitId(limit) !== credits?.limitId && !creditKind(limit.id))
						.map(limit => shapeLimit(limit))
				: [];
			const stored = authStorage.oauth
				.accounts(provider, sessionId)
				.find(account => account.credentialId === row.id);
			const resetPasses = report && projectReset?.(report, stored);
			return {
				credentialId: row.id,
				state: accountHealth?.state ?? "unknown",
				remainingFraction: accountHealth?.remainingFraction,
				resetsAt: accountHealth?.resetsAt,
				limits,
				...(report ? { fetchedAt: report.fetchedAt } : {}),
				...(identityKey
					? { identityKey: row.credential.type === "oauth" ? identityKey(provider, row.credential) : null }
					: {}),
				...(resetPasses ? { resetPasses } : {}),
				...(credits ? { credits } : {}),
			};
		}),
	);
	return {
		providerId: loginProviderId,
		...(identityKey ? { credentialProvider: provider } : {}),
		...(pinned !== undefined ? { pinnedCredentialId: pinned } : {}),
		accounts,
	};
}

// ============================================================================
// Model roles
// ============================================================================

/**
 * Every role of the running omp's `MODEL_ROLE_IDS`, with what stock knows of it: name, tag, section, `hidden`, the
 * model kinds its `accepts` takes in the catalog and its built-in priority list (`rolePriorityDefaults`), so a role
 * a newer omp adds is listed with no change to Momo; then Momo's own runtime roles (momo-role-contracts.ts),
 * whose `defaults` is their chain. A `modelRoles.<id>` the user set outside Momo stays in config.yml and stock
 * still resolves it as `@id`, but Momo neither lists nor offers it.
 */
export async function roleMetadata(session: AgentSession) {
	await settleMomoRoles(session.settings as unknown as RoleSettings);
	const [{ getKnownRoleIds, getRoleInfo, MODEL_ROLE_IDS }, { rolePriorityDefaults }, { modelKind }] =
		await Promise.all([
			import("./omp/pi-coding-agent/config/model-roles"),
			import("./omp/pi-coding-agent/config/model-resolver"),
			import("./omp/pi-catalog/types"),
		]);
	const catalog = session.modelRegistry.getAll("all");
	const roleInfo = (id: string) => {
		const info = getRoleInfo(id, session.settings);
		const { name, tag, color, hidden, section } = info;
		const accepts = [...new Set(catalog.filter(model => info.accepts(model)).map(model => modelKind(model)))];
		return { name, tag, color, hidden, section, accepts };
	};
	const stock = MODEL_ROLE_IDS.map(id => ({
		id,
		...roleInfo(id),
		defaults: rolePriorityDefaults(id),
		origin: "stock" as const,
	}));
	const known = getKnownRoleIds(session.settings);
	const momo = MOMO_ROLES.filter(role => known.includes(role.id)).map(role => ({
		id: role.id,
		...roleInfo(role.id),
		name: role.name,
		defaults: [...role.chain],
		origin: "momo" as const,
	}));
	return [...stock, ...momo];
}

/** Stock's resolution bound to this session; each role resolves over its own candidate pool, as its stock caller does. */
async function roleStock(session: AgentSession): Promise<RoleStock> {
	const [
		{ CHAT_MODEL_ROLE_IDS, getRoleInfo, roleCandidatePool },
		{ disabledProviderIds, resolveModelOverride, resolveRoleChain, resolveRoleSelection },
		{ modelKind },
	] = await Promise.all([
		import("./omp/pi-coding-agent/config/model-roles"),
		import("./omp/pi-coding-agent/config/model-resolver"),
		import("./omp/pi-catalog/types"),
	]);
	const { settings, modelRegistry } = session;
	const pool = (role: string) => roleCandidatePool(role, settings, modelRegistry);
	return {
		resolve: (role, selectors) => resolveModelOverride(selectors, { getAvailable: () => pool(role) }, settings),
		selectRole: (role, roles) => resolveRoleSelection(roles, settings, pool(role)),
		chatRoleIds: CHAT_MODEL_ROLE_IDS,
		configured: role => settings.getModelRole(role)?.trim() || undefined,
		sessionModel: () => session.model,
		chains: role => {
			const info = getRoleInfo(role, settings);
			const off = disabledProviderIds(settings);
			const chain = (models: Parameters<typeof resolveRoleChain>[2]) =>
				resolveRoleChain(role, settings, models).map(({ model }) => ({
					provider: model.provider,
					id: model.id,
					name: model.name,
					kind: modelKind(model),
				}));
			return {
				preferred: chain(
					modelRegistry.getAll("all").filter(model => info.accepts(model) && !off.has(model.provider)),
				),
				usable: chain(pool(role)),
			};
		},
	};
}

/** An Momo role's own value: the user's config.yml/project value, else Momo's pick. */
function momoRolePick(session: AgentSession, id: string): string | undefined {
	const settings = session.settings as unknown as RoleSettings;
	return roleConfigured(settings, id) ? session.settings.getModelRole(id) : readRolePicks()[id];
}

async function modelRoles(session: AgentSession) {
	const stock = await roleStock(session);
	const roles = await roleMetadata(session);
	const [{ roleCandidatePool }, { modelKind }] = await Promise.all([
		import("./omp/pi-coding-agent/config/model-roles"),
		import("./omp/pi-catalog/types"),
	]);
	return roles.map(role => {
		const chain = role.origin === "momo" ? MOMO_ROLES.find(entry => entry.id === role.id)?.chain : undefined;
		const pick = chain ? momoRolePick(session, role.id) : undefined;
		return {
			...role,
			model: chain ? pick : shownRoleValue(role.id, session.settings.getModelRole(role.id)),
			source: session.settings.getModelRoleSource(role.id),
			effective: chain ? effectiveMomoRole(stock, role.id, chain, pick) : effectiveRole(stock, role.id),
			candidates: roleCandidatePool(role.id, session.settings, session.modelRegistry).map(model => ({
				provider: model.provider,
				id: model.id,
				name: model.name,
				kind: modelKind(model),
			})),
		};
	});
}

// ============================================================================
// Methods
// ============================================================================

// One guard per action (capabilities.ts): a missing internal refuses only the methods that use it.
export const methods: BridgeMethods = {
	// Schema, reads and writes re-check Momo's thinking defaults (syncThinkingDefault).
	...guard(["settingsSchema", "thinkingDefault"], {
		settings_schema: async (_params, env) => settingsSchema(env.session()),
	}),
	...guard(["settings", "thinkingDefault"], {
		settings_get: async (params, env) => {
			const paths = asRecord(params).paths;
			return getSettings(
				env,
				Array.isArray(paths) ? paths.filter((path): path is string => typeof path === "string") : undefined,
			);
		},
		claude_key_enabled: async (params, env) => {
			const id = requiredString(params, "providerId");
			const enabled = asRecord(params).enabled;
			if (!isClaudeKeyProvider(id) || typeof enabled !== "boolean")
				throw new Error("Expected a saved Claude key and an enabled flag");
			const session = env.session();
			const { lookup } = await import("./omp/pi-coding-agent/config/registry");
			const setting = lookup("disabledProviders");
			const layer = setting && session.settings.getProvenance?.(setting);
			if (layer === "project" || layer === "overlay" || layer === "runtime")
				throw new Error("Disabled providers are overridden in this session");
			// Merge with the current value in the same synchronous step as the settings write.
			return setSetting(env, session, "disabledProviders", undefined, current => {
				if (!Array.isArray(current)) throw new Error("Expected a list of disabled providers");
				const ids = new Set(current);
				if (enabled) ids.delete(id);
				else ids.add(id);
				return [...ids];
			});
		},
		settings_set: async (params, env) =>
			setSetting(env, env.session(), requiredString(params, "path"), asRecord(params).value),
	}),
	...guard("imageGeneration", {
		/** Main calls this when the bridge connects and after any tab's login or logout. */
		image_generation_sync: async (_params, env) => {
			await refreshImageGeneration(env.session());
			return {};
		},
	}),
	...guard("models", {
		models_catalog: async (params, env) => refreshCatalog(env, env.session(), asRecord(params), true),
	}),
	...guard("providers", {
		providers: async (params, env) => {
			const session = env.session();
			const catalog = await refreshCatalog(env, session, asRecord(params));
			return { providers: await buildProviders(session), ...catalog };
		},
	}),
	...guard("providerLogout", {
		/**
		 * Explicit "disconnect the provider": removes every stored account (one account: stock `logout`). Stock's
		 * `logoutCredential` takes the session (omp 18.18.2; a model registry and session id before): it also refreshes
		 * the session's scoped models itself.
		 */
		provider_logout: async (params, env) => {
			const session = env.session();
			const providerId = requiredString(params, "providerId");
			const { listLogoutAccounts, logoutCredential } = await import(
				"./omp/pi-coding-agent/slash-commands/helpers/logout"
			);
			const accounts = await listLogoutAccounts(session.modelRegistry.authStorage, providerId, session.sessionId);
			for (const account of accounts) {
				await logoutCredential(session, providerId, account.credentialId);
			}
			await emitCatalogUpdate(env, session);
			return { providerId };
		},
	}),
	...guard("providerAccountPin", {
		provider_account_pin: async (params, env) => {
			const { getOAuthCredentialProvider } = await import("./omp/pi-ai/oauth");
			const provider = getOAuthCredentialProvider(requiredString(params, "providerId"));
			const id = asRecord(params).credentialId;
			const session = env.session();
			const storage = session.modelRegistry.authStorage;
			await storage.credentials.reload();
			if (
				session.isStreaming ||
				typeof id !== "number" ||
				!Number.isInteger(id) ||
				!storage.sessions.pin(provider, session.sessionId, id)
			)
				throw new Error("Cannot pin this account to the session");
			return { credentialId: id };
		},
	}),
	...guard("providerAccounts", {
		provider_accounts: async (params, env) =>
			providerAccounts(env, env.session(), requiredString(params, "providerId"), asRecord(params).refresh === true),
	}),
	...guard("usage", {
		usage: async (params, env) => usage(env, env.session(), asRecord(params).refresh === true),
	}),
	...guard("modelRoles", {
		model_roles: async (params, env) => {
			const roles = await modelRoles(env.session());
			return asRecord(params).compact === true ? compactModelRoles(roles) : { roles };
		},
	}),
	...guard("modelRoleMetadata", {
		model_role_metadata: async (_params, env) => ({ roles: await roleMetadata(env.session()) }),
	}),
	...guard("modelRoleSet", {
		model_role_set: async (params, env) => {
			const session = env.session();
			const role = requiredString(params, "role");
			const modelId = asRecord(params).modelId;
			const { extractExplicitThinkingSelector } = await import("./omp/pi-coding-agent/config/model-resolver");
			const value = storedRoleValue(role, typeof modelId === "string" && modelId ? modelId : undefined, value =>
				extractExplicitThinkingSelector(value, session.settings, {
					isLiteralModelId: (provider, id) =>
						session.modelRegistry
							.getAll()
							.some(model => (provider === undefined || model.provider === provider) && model.id === id),
				}),
			);
			// An Momo role is held at runtime, never written to config.yml; a value the user's config sets stays in
			// force (settleMomoRoles yields to it), so a pick then waits in the picks file until that value is gone.
			if (MOMO_ROLES.some(entry => entry.id === role)) {
				writeRolePick(role, value);
				await settleMomoRoles(session.settings as unknown as RoleSettings);
			} else {
				const [{ createModelBrowserSource }, presets] = await Promise.all([
					import("./omp/pi-coding-agent/modes/model-browser-source"),
					import("./omp/pi-coding-agent/config/model-presets"),
				]);
				// Stock keeps edits on a session with a preset even when the configured scope is global or project.
				if (createModelBrowserSource(session.settings).modelRoleStorage === "session") {
					requireFn(presets, "editSessionModelRole", "modelRoleSet", "model-presets");
					requireFn(session, "setModelPreset", "modelRoleSet");
					presets.editSessionModelRole(session.settings, session, role, value);
				} else {
					session.settings.setModelRole(role, value);
					await session.settings.flush();
				}
			}
			env.emit({ type: "config_update", model: session.model, thinkingLevel: session.thinkingLevel });
			return { role, modelId: typeof modelId === "string" ? modelId : null };
		},
	}),
};
