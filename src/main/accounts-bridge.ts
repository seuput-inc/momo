/**
 * Thin read-through mirror and runtime orchestration resolver backed 100% by Rust `momo-core`.
 *
 * Rust `momo-core` (`crates/agent/src/accounts/**`, `Route::Core`) is the SOLE authoritative owner
 * of `accounts.json`, `orchestration.json`, encrypted secrets, and all 12 `accounts:*` /
 * `orchestration:*` / `tabs:set-selection` IPC channels.
 *
 * This bridge:
 * 1. Subscribes to Rust Core (`accounts.subscribe`, `accounts.changed`, `orchestration.changed`)
 *    at startup and across core restarts so Main never reads a separate stale TS JSON snapshot.
 * 2. Fans out `accounts:changed` and `orchestration:changed` push events to all authorized
 *    desktop windows and paired web pages.
 * 3. Propagates disabled/removed accounts to open local sidecars (`invalidateAccount`).
 * 4. Exposes live runtime orchestration resolution (`defaultCoordinatorSelection`,
 *    `resolveRoleSelection`, `resolveFallbackChain`) for new tabs, workers, reviews, and failover.
 * 5. Runs upgrade-only v0.1.0 migration strictly for genuine pre-Account-First users (NEVER on
 *    fresh installs!), writing exclusively through Rust Core RPCs.
 */

import * as fs from "node:fs";
import path from "node:path";
import { ACCOUNTS_CHANGED, ipcBackendsEqual, ORCHESTRATION_CHANGED } from "../shared/account-channels";
import { type AccountRotationMode, parseAccountRotationPref } from "../shared/account-rotation";
import {
	type AccountModelDescriptor,
	type AccountsListResponse,
	accountDisplayIdentity,
	accountProviderKey,
	modelAnswersTo,
	type RegisteredAccount,
} from "../shared/accounts";
import { backendKey } from "../shared/agent-backends";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import {
	type AccountModelRef,
	emptyOrchestrationConfig,
	type FallbackTrigger,
	type OrchestrationConfig,
	type OrchestrationGetResponse,
	type OrchestrationRoleKey,
	roleModels,
	type WorkerRoute,
} from "../shared/orchestration";
import type { UsageEntry, UsageOverview, UsageWindowInfo } from "../shared/usage-overview";
import { hub, sharedInstance } from "./core/hub";
import type { ResolvedAccountSelection } from "./tab-account-selection";

export type UsageRotationDecision =
	| { action: "stay" }
	| { action: "stop"; resetAtMs?: number | null }
	| { action: "switch"; accountId: string; label: string; modelId?: string; subProvider?: string | null };

export interface CoreAccountsClient {
	call<T = unknown>(
		method: string,
		params?: Record<string, unknown>,
		opts?: { timeoutMs?: number },
	): Promise<{ result: T }>;
	on(event: string, listener: (data: unknown) => void): () => void;
}

interface SubscribeSnapshot {
	coreInstanceId?: string;
	accounts: AccountsListResponse;
	orchestration: OrchestrationGetResponse;
	usage?: UsageOverview;
	accountsError?: string | null;
	orchestrationError?: string | null;
}

interface AccountsChangedEvent {
	coreInstanceId?: string;
	accounts: RegisteredAccount[];
	revision: number;
	disabledAccountId?: string;
	removedAccountId?: string;
}

interface OrchestrationChangedEvent {
	coreInstanceId?: string;
	config: OrchestrationConfig;
	revision: number;
}

export const ACCOUNTS_INITIALIZED_PREF = "accountsInitialized";

export interface AccountsStoreInitOptions {
	userDataDir: string;
	/** Persists `accountsInitialized = true` once the profile's accounts store exists. */
	markInitialized?: () => void;
}

/** Classifies a provider/sidecar error into an `OrchestrationConfig.fallback` trigger when applicable. */
export function classifyFallbackTrigger(code?: string, message?: string): FallbackTrigger | undefined {
	const text = `${code ?? ""} ${message ?? ""}`.toLowerCase();
	if (/rate[_ -]?limit|429|too many requests/.test(text)) return "rate_limit";
	if (
		/quota|usage[_ -]?(?:limit|pricing)|(?:plan|session|weekly) limit|resource[_ -]?exhausted|billing|credit|payment[_ -]?required|prepaid balance|spend(?:ing)?[_ -]?(?:limit|cap)|\b402\b|http_402/.test(
			text,
		)
	)
		return "quota_exhausted";
	if (/auth|unauthori[sz]ed|401|403|invalid[_ -]?api[_ -]?key|(?:token|session)\s*expired/.test(text))
		return "auth_error";
	if (/overload|529|capacity/.test(text)) return "overloaded";
	if (/unavailable|503|502|504|service unavailable|bad gateway/.test(text)) return "unavailable";
	return undefined;
}

/** How long a worker pick counts as load before its tab is running (a tab that never started stops counting). */
const PENDING_WORKER_MS = 2 * 60 * 1000;
/** How long one open's route keeps its pick (the core's pre-flight, then the launch). */
const ROUTE_PICK_MS = 2 * 60 * 1000;

/**
 * What `workerSelection` weighs for one pool model, measured here: the core scores (`crates/agent/src/usage/distribution.rs`,
 * hub kind `distribution`).
 */
interface CandidateFacts {
	/** The best normalized room left among the model's available accounts (0..1), null when none is measured. */
	headroom: number | null;
	/** Whether every measured account of the model is hot (5h ≥ 85%). */
	hot: boolean;
	/** Workers running or just assigned on the model's accounts. */
	load: number;
	/** The model's accounts that can take a worker now (at least 1). */
	capacity: number;
	modelId: string;
	effort?: string;
}

const distribution = sharedInstance("distribution");

const TRANSIENT_ERROR_PATTERN =
	/rate[_ -]?limit|\b429\b|too many requests|\b50[0234]\b|service unavailable|temporarily unavailable|bad gateway|gateway timeout|timed?\s*out|econnreset|econnrefused|etimedout|enotfound|connection reset|connection refused|network is unreachable|keychain/;

/** Whether a live provider/sidecar error indicates that the account's OAuth/API credentials expired or were rejected. */
export function isAuthExpiredError(code?: string, message?: string): boolean {
	const text = `${code ?? ""} ${message ?? ""}`.toLowerCase();
	if (TRANSIENT_ERROR_PATTERN.test(text)) return false;
	return /(?:oauth|token|session)\s*expired|invalid[_ -]?grant|invalid[_ -]?api[_ -]?key|authentication[_ -]?error|unauthori[sz]ed|\b401\b|needs[_ -]?auth|not logged in|re-?authenticate/.test(
		text,
	);
}

/** A role's saved speed tier and reasoning effort ride its selection to `sidecar.open`; Rust clamps both to the model. */
function withRoleOptions(selection: ResolvedAccountSelection, ref: AccountModelRef): ResolvedAccountSelection {
	return {
		...selection,
		...(ref.speed && ref.speed !== "standard" ? { speed: ref.speed } : {}),
		...(ref.effort ? { effort: ref.effort } : {}),
	};
}

export class AccountsCoreBridge {
	readonly #userDataDir: string;
	#accounts: RegisteredAccount[] = [];
	#accountsRevision = 0;
	#orchestration: OrchestrationConfig = emptyOrchestrationConfig();
	#orchestrationRevision = 0;
	#accountsError: string | null = null;
	#orchestrationError: string | null = null;
	#orchestrationAuthoritative = false;
	#synced = false;
	#coreEpoch = 0;
	#accountsCoreInstanceId?: string;
	#orchestrationCoreInstanceId?: string;
	#runtimeAuthExpired = new Map<string, number>();
	#lastLiveAccountsEpoch = -1;
	#lastLiveOrchestrationEpoch = -1;
	#initChecked = false;
	#momoRolesFile?: string;
	#hadExplicitReview = false;
	#hadExplicitFastHelper = false;
	#pendingClearReview = false;
	#pendingClearFastHelper = false;
	#broadcast?: (channel: string, data: unknown) => void;
	#onAccountInvalidated?: (accountId: string, reason: "disabled" | "removed") => void;
	#onRotationStrategyChanged?: (mode: AccountRotationMode) => void;
	#usageOverview: UsageOverview | null = null;
	#rotationMode: AccountRotationMode = "quota";
	#evenLastUsed = new Map<string, number>();
	#evenCounter = 0;
	#offs: Array<() => void> = [];
	/** Workers running here now (`setActiveWorkerSource`): the load `workerSelection` spreads over a role pool. */
	#activeWorkers?: () => Iterable<{ accountId?: string; model?: string; subProvider?: string | null }>;
	/**
	 * Picks not yet running: per account group, the live count when the batch began and when each pick was made, so a
	 * burst of opens spreads before their tabs exist and is not counted twice once they do.
	 */
	#pendingWorkers = new Map<string, { baseline: number; at: number[] }>();
	/** A route's pick, so the core's pre-flight and the launch of one open land on the same model. */
	#routePicks = new Map<string, { at: number; key: string }>();

	constructor(userDataDir: string, options?: { momoRolesFile?: string }) {
		this.#userDataDir = userDataDir;
		this.#momoRolesFile = options?.momoRolesFile;
		this.#loadPendingRoleClearMarker();
	}

	#pendingClearMarkerPath(): string | undefined {
		return this.#momoRolesFile ? `${this.#momoRolesFile}.pending-clear.json` : undefined;
	}

	#loadPendingRoleClearMarker(): void {
		const marker = this.#pendingClearMarkerPath();
		if (!marker) return;
		try {
			if (!fs.existsSync(marker)) return;
			const parsed = JSON.parse(fs.readFileSync(marker, "utf8")) as {
				review?: unknown;
				fastHelper?: unknown;
			};
			if (parsed?.review === true) this.#pendingClearReview = true;
			if (parsed?.fastHelper === true) this.#pendingClearFastHelper = true;
		} catch {
			// Best-effort load.
		}
	}

	#savePendingRoleClearMarker(): void {
		const marker = this.#pendingClearMarkerPath();
		if (!marker) return;
		try {
			if (!this.#pendingClearReview && !this.#pendingClearFastHelper) {
				if (fs.existsSync(marker)) fs.unlinkSync(marker);
				return;
			}
			fs.mkdirSync(path.dirname(marker), { recursive: true });
			fs.writeFileSync(
				marker,
				JSON.stringify({
					review: this.#pendingClearReview,
					fastHelper: this.#pendingClearFastHelper,
				}),
				{ mode: 0o600 },
			);
		} catch {
			// Best-effort persistence.
		}
	}

	get synced(): boolean {
		return this.#synced;
	}

	get accountsError(): string | null {
		return this.#accountsError;
	}

	get orchestrationError(): string | null {
		return this.#orchestrationError;
	}

	setBroadcast(fn: (channel: string, data: unknown) => void): void {
		this.#broadcast = fn;
	}

	setOnAccountInvalidated(fn: (accountId: string, reason: "disabled" | "removed") => void): void {
		this.#onAccountInvalidated = fn;
	}

	setOnRotationStrategyChanged(fn: (mode: AccountRotationMode) => void): void {
		this.#onRotationStrategyChanged = fn;
	}

	/** The live worker tabs of this computer (account each runs on), read on each worker pick. */
	setActiveWorkerSource(
		fn: () => Iterable<{ accountId?: string; model?: string; subProvider?: string | null }>,
	): void {
		this.#activeWorkers = fn;
	}

	setRotationMode(mode: AccountRotationMode): void {
		this.#rotationMode = parseAccountRotationPref(mode);
	}

	getRotationMode(): AccountRotationMode {
		return this.#rotationMode;
	}

	applyUsageSnapshotForTest(overview: UsageOverview | null): void {
		this.#usageOverview = overview;
	}

	/**
	 * Syncs explicit `OrchestrationConfig.review` (-> `review` + `reviewAccountId`) and
	 * `OrchestrationConfig.fastHelper` (-> `smol` + `smolAccountId`) picks into
	 * `<userData>/momo-roles.json` so OMP sessions and Main runtime resolvers track BOTH the
	 * selected model AND selected accountId live.
	 *
	 * Preserves any pre-existing user `momo-roles.json` entries when an orchestration role is unset
	 * on initial sync; only deletes a key when that role transitions from explicitly configured to
	 * explicitly cleared by user action, and updates `#hadExplicit*` tracking ONLY AFTER disk
	 * persistence succeeds so transient write errors retry cleanly on the next sync!
	 */
	#syncRoleFile(allowExplicitClear = false): void {
		// R8 P2-14 & R9 P2-13: NEVER modify or clear `momo-roles.json` unless we hold an authoritative
		// orchestration read with zero read errors AND accounts + orchestration belong to the SAME
		// `coreInstanceId` (otherwise a Core restart's early `accounts.changed` can arrive before
		// `orchestration.changed` and briefly evaluate against stale/mismatched orchestration state!).
		if (!this.#orchestrationAuthoritative || this.#orchestrationError || this.#accountsError) return;
		if (
			this.#accountsCoreInstanceId &&
			this.#orchestrationCoreInstanceId &&
			this.#accountsCoreInstanceId !== this.#orchestrationCoreInstanceId
		) {
			return;
		}
		const hasReview = Boolean(this.#orchestration.review);
		const hasFastHelper = Boolean(this.#orchestration.fastHelper);
		if (hasReview) this.#pendingClearReview = false;
		else if (allowExplicitClear && this.#hadExplicitReview) this.#pendingClearReview = true;
		if (hasFastHelper) this.#pendingClearFastHelper = false;
		else if (allowExplicitClear && this.#hadExplicitFastHelper) this.#pendingClearFastHelper = true;

		const clearReview = this.#pendingClearReview && !hasReview;
		const clearFastHelper = this.#pendingClearFastHelper && !hasFastHelper;

		if (!this.#momoRolesFile) {
			this.#hadExplicitReview = hasReview;
			this.#hadExplicitFastHelper = hasFastHelper;
			this.#pendingClearReview = false;
			this.#pendingClearFastHelper = false;
			return;
		}

		const roleEntryFor = (
			ref: { accountId: string; modelId: string; subProvider?: string | null } | null | undefined,
		) => {
			if (!ref) return undefined;
			const resolved = this.resolveAccountSelection(ref);
			if (!resolved) return undefined;
			const rawSpec =
				resolved.modelSpec.includes("/") || !resolved.provider
					? resolved.modelSpec.trim()
					: `${resolved.provider}/${resolved.modelSpec.trim()}`;
			if (!rawSpec || !/^[^\s,@]+$/.test(rawSpec)) return undefined;
			return { selector: rawSpec, accountId: resolved.accountId };
		};

		const reviewEntry = roleEntryFor(this.#orchestration.review);
		const fastHelperEntry = roleEntryFor(this.#orchestration.fastHelper);

		// R7 P2-15: Also reconcile orchestration-owned entries (`reviewAccountId`/`smolAccountId`)
		// across Main restarts so a role whose clear failed before restart NEVER revives, while
		// still preserving hand-written legacy `momo-roles.json` entries (which have no `*AccountId`).
		let fileHasOwnedReview = false;
		let fileHasOwnedFastHelper = false;
		if ((!hasReview && !clearReview) || (!hasFastHelper && !clearFastHelper)) {
			try {
				if (fs.existsSync(this.#momoRolesFile)) {
					const existing = JSON.parse(fs.readFileSync(this.#momoRolesFile, "utf8")) as Record<string, unknown>;
					if (existing && typeof existing === "object" && !Array.isArray(existing)) {
						fileHasOwnedReview =
							typeof existing.reviewAccountId === "string" && existing.reviewAccountId.length > 0;
						fileHasOwnedFastHelper =
							typeof existing.smolAccountId === "string" && existing.smolAccountId.length > 0;
					}
				}
			} catch {
				// Best-effort probe; pending-clear marker on disk still covers restart durability.
			}
		}
		if (!hasReview && fileHasOwnedReview) this.#pendingClearReview = true;
		if (!hasFastHelper && fileHasOwnedFastHelper) this.#pendingClearFastHelper = true;
		const effectiveClearReview = this.#pendingClearReview && !hasReview;
		const effectiveClearFastHelper = this.#pendingClearFastHelper && !hasFastHelper;

		if (!reviewEntry && !fastHelperEntry && !effectiveClearReview && !effectiveClearFastHelper) {
			// R6 P2-13: Never wipe pending clear retry flags on an unrelated `accounts.changed` event!
			if (!this.#pendingClearReview) this.#hadExplicitReview = hasReview;
			if (!this.#pendingClearFastHelper) this.#hadExplicitFastHelper = hasFastHelper;
			this.#savePendingRoleClearMarker();
			return;
		}

		// Persist pending-clear marker BEFORE attempting `momo-roles.json` write so a crash/restart
		// during a write failure still retries clearing on the next boot!
		if (effectiveClearReview || effectiveClearFastHelper) {
			this.#savePendingRoleClearMarker();
		}

		try {
			let current: Record<string, unknown> = {};
			if (fs.existsSync(this.#momoRolesFile)) {
				const parsed = JSON.parse(fs.readFileSync(this.#momoRolesFile, "utf8")) as unknown;
				if (typeof parsed === "object" && parsed !== null && !Array.isArray(parsed)) {
					current = { ...(parsed as Record<string, unknown>) };
				}
			}
			let dirty = false;
			if (reviewEntry) {
				if (current.review !== reviewEntry.selector || current.reviewAccountId !== reviewEntry.accountId) {
					current.review = reviewEntry.selector;
					current.reviewAccountId = reviewEntry.accountId;
					dirty = true;
				}
			} else if (effectiveClearReview && ("review" in current || "reviewAccountId" in current)) {
				delete current.review;
				delete current.reviewAccountId;
				dirty = true;
			}
			if (fastHelperEntry) {
				if (current.smol !== fastHelperEntry.selector || current.smolAccountId !== fastHelperEntry.accountId) {
					current.smol = fastHelperEntry.selector;
					current.smolAccountId = fastHelperEntry.accountId;
					dirty = true;
				}
			} else if (effectiveClearFastHelper && ("smol" in current || "smolAccountId" in current)) {
				delete current.smol;
				delete current.smolAccountId;
				dirty = true;
			}
			if (dirty) {
				fs.mkdirSync(path.dirname(this.#momoRolesFile), { recursive: true });
				fs.writeFileSync(this.#momoRolesFile, JSON.stringify(current, null, 2), { mode: 0o600 });
			}
			// R5/R6/R7 P2-12/P2-13/P2-15: Clear retry flags + disk marker ONLY AFTER writing `momo-roles.json` succeeds!
			this.#hadExplicitReview = hasReview;
			this.#hadExplicitFastHelper = hasFastHelper;
			this.#pendingClearReview = false;
			this.#pendingClearFastHelper = false;
			this.#savePendingRoleClearMarker();
		} catch {
			// Best-effort sync; keep `#pendingClear*` flags and disk marker so the next sync or restart retries.
		}
	}

	/**
	 * Connects to Rust `momo-core`, subscribes to live `accounts.changed` / `orchestration.changed`
	 * events, performs the initial snapshot sync, and creates an empty accounts store on first boot.
	 */
	async connect(coreClient: CoreAccountsClient, init?: AccountsStoreInitOptions): Promise<void> {
		this.dispose();
		const initialEpoch = ++this.#coreEpoch;
		this.#offs.push(
			coreClient.on("accounts.changed", raw => {
				const data = raw as unknown as AccountsChangedEvent;
				if (!Array.isArray(data?.accounts)) return;
				const nextInstance =
					typeof data.coreInstanceId === "string" && data.coreInstanceId ? data.coreInstanceId : undefined;
				// R7 P2-14: Track accounts vs orchestration coreInstanceId independently so an
				// early orchestration event from a restarted core never blocks accounts from resetting!
				const isNewAccountsInstance = Boolean(
					nextInstance && this.#accountsCoreInstanceId && nextInstance !== this.#accountsCoreInstanceId,
				);
				const nextRev = typeof data.revision === "number" ? data.revision : this.#accountsRevision;
				const isStale = this.#synced && !isNewAccountsInstance && nextRev < this.#accountsRevision;
				// Item 10: Always invalidate active tabs for removed/disabled accounts EVEN IF an
				// event arrives out-of-order so live sidecars never keep running on stale credentials!
				if (typeof data.removedAccountId === "string" && data.removedAccountId) {
					this.#onAccountInvalidated?.(data.removedAccountId, "removed");
				}
				if (typeof data.disabledAccountId === "string" && data.disabledAccountId) {
					const latest = this.#accounts.find(a => a.id === data.disabledAccountId);
					if (!isStale || !latest?.enabled) {
						this.#onAccountInvalidated?.(data.disabledAccountId, "disabled");
					}
				}
				// Monotonic revision guard: ignore stale out-of-order snapshots for mirror state.
				if (isStale) return;
				if (nextInstance) this.#accountsCoreInstanceId = nextInstance;
				this.#accounts = data.accounts;
				this.#pruneRuntimeAuthExpired();
				this.#accountsRevision = nextRev;
				this.#lastLiveAccountsEpoch = this.#coreEpoch;
				this.#accountsError = null;
				this.#synced = true;
				this.#syncRoleFile(false);
				this.#broadcast?.(ACCOUNTS_CHANGED, this.list());
			}),
			coreClient.on("orchestration.changed", raw => {
				const data = raw as unknown as OrchestrationChangedEvent;
				if (!data?.config || typeof data.config !== "object") return;
				const nextInstance =
					typeof data.coreInstanceId === "string" && data.coreInstanceId ? data.coreInstanceId : undefined;
				const isNewOrchInstance = Boolean(
					nextInstance && this.#orchestrationCoreInstanceId && nextInstance !== this.#orchestrationCoreInstanceId,
				);
				const nextRev = typeof data.revision === "number" ? data.revision : this.#orchestrationRevision;
				// Monotonic revision guard: ignore stale out-of-order snapshots.
				if (this.#synced && !isNewOrchInstance && nextRev < this.#orchestrationRevision) return;
				if (nextInstance) this.#orchestrationCoreInstanceId = nextInstance;
				this.#orchestration = data.config;
				const rawStrategy = data.config.rotationStrategy as string | undefined;
				if (rawStrategy === "quota" || rawStrategy === "drain" || rawStrategy === "even") {
					const nextMode = parseAccountRotationPref(rawStrategy);
					if (nextMode !== this.#rotationMode) {
						this.#rotationMode = nextMode;
						this.#onRotationStrategyChanged?.(nextMode);
					}
				}
				this.#orchestrationRevision = nextRev;
				this.#lastLiveOrchestrationEpoch = this.#coreEpoch;
				this.#orchestrationError = null;
				this.#orchestrationAuthoritative = true;
				this.#synced = true;
				this.#syncRoleFile(true);
				this.#broadcast?.(ORCHESTRATION_CHANGED, this.getOrchestration());
			}),
			coreClient.on("usage.changed", raw => {
				const data = raw as unknown as UsageOverview;
				if (data && Array.isArray(data.entries)) {
					this.#usageOverview = data;
				}
			}),
			coreClient.on("ready", () => {
				// R5/R6/R7 P1-10 & P2-12/P2-14: Re-subscribe with a fresh epoch; if Rust Core respawned with
				// a NEW `coreInstanceId`, `syncFromCore` resets stale high revisions independently for both
				// accounts and orchestration while same-instance delayed subscribe responses remain monotonic!
				const nextEpoch = ++this.#coreEpoch;
				void this.syncFromCore(coreClient, false, nextEpoch);
			}),
		);

		// Initial connect enforces monotonic revision guard (`allowRevisionReset = false`) so a late
		// initial `accounts.subscribe` response can NEVER overwrite a newer live `accounts.changed`!
		await this.syncFromCore(coreClient, false, initialEpoch);
		if (init && !this.#initChecked) {
			this.#initChecked = true;
			await this.#initializeAccountsStore(coreClient, init);
		}
	}

	async syncFromCore(
		coreClient: CoreAccountsClient,
		allowRevisionReset = false,
		epoch: number = this.#coreEpoch,
	): Promise<void> {
		try {
			const { result } = await coreClient.call<SubscribeSnapshot>("accounts.subscribe", {
				userData: this.#userDataDir,
			});
			// Never let a stale subscribe response from a superseded epoch downgrade state!
			if (epoch < this.#coreEpoch) return;
			const nextInstance =
				typeof result?.coreInstanceId === "string" && result.coreInstanceId ? result.coreInstanceId : undefined;
			const isNewAccountsInstance = Boolean(
				nextInstance && this.#accountsCoreInstanceId && nextInstance !== this.#accountsCoreInstanceId,
			);
			const isNewOrchInstance = Boolean(
				nextInstance && this.#orchestrationCoreInstanceId && nextInstance !== this.#orchestrationCoreInstanceId,
			);

			let accountsUpdated = false;
			let orchUpdated = false;
			this.#accountsError = result?.accountsError ?? null;
			this.#orchestrationError = result?.orchestrationError ?? null;

			if (!this.#accountsError && result?.accounts && Array.isArray(result.accounts.accounts)) {
				const nextRev = result.accounts.revision ?? 0;
				const canReset = (allowRevisionReset || isNewAccountsInstance) && this.#lastLiveAccountsEpoch !== epoch;
				if (canReset || !this.#synced || nextRev >= this.#accountsRevision) {
					this.#accounts = result.accounts.accounts;
					this.#pruneRuntimeAuthExpired();
					this.#accountsRevision = nextRev;
					if (nextInstance) this.#accountsCoreInstanceId = nextInstance;
					accountsUpdated = true;
				}
			}
			// R8 P2-14: Only treat orchestration as authoritative when `orchestrationError` is absent!
			if (!this.#orchestrationError && result?.orchestration?.config) {
				const nextRev = result.orchestration.revision ?? 0;
				const canReset = (allowRevisionReset || isNewOrchInstance) && this.#lastLiveOrchestrationEpoch !== epoch;
				if (canReset || !this.#synced || nextRev >= this.#orchestrationRevision) {
					this.#orchestration = result.orchestration.config;
					const rawStrategy = result.orchestration.config.rotationStrategy as string | undefined;
					if (rawStrategy === "quota" || rawStrategy === "drain" || rawStrategy === "even") {
						const parsed = parseAccountRotationPref(rawStrategy);
						if (nextRev > 0 || parsed === "drain") {
							this.#rotationMode = parsed;
						}
					}
					this.#orchestrationRevision = nextRev;
					if (nextInstance) this.#orchestrationCoreInstanceId = nextInstance;
					orchUpdated = true;
				}
				this.#orchestrationAuthoritative = true;
			} else if (this.#orchestrationError) {
				this.#orchestrationAuthoritative = false;
			}
			this.#synced = true;
			if (!this.#orchestrationError && !this.#accountsError) {
				this.#syncRoleFile(false);
			}
			// R8 P2-13: On a genuine Core restart (new `coreInstanceId`), broadcast fresh snapshots
			// carrying the new `coreInstanceId` so open Renderer windows immediately reset their
			// monotonic revision ceilings and accept `rev 0`!
			if (result?.usage && Array.isArray(result.usage.entries)) {
				this.#usageOverview = result.usage;
			}
			if (isNewAccountsInstance && accountsUpdated) {
				this.#broadcast?.(ACCOUNTS_CHANGED, this.list());
			}
			if (isNewOrchInstance && orchUpdated) {
				this.#broadcast?.(ORCHESTRATION_CHANGED, this.getOrchestration());
			}
		} catch {
			// Best-effort sync; keep existing snapshot until core becomes ready.
		}
	}

	/** Refreshes `cachedModels` on the originating OMP account; returns `true` ONLY when non-empty models persisted cleanly. */
	async syncOmpModels(
		coreClient: CoreAccountsClient,
		models: AccountModelDescriptor[],
		accountId?: string,
	): Promise<boolean> {
		if (models.length === 0) return false;
		try {
			const res = await coreClient.call<{ ok?: boolean }>("accounts.syncOmpModels", {
				userData: this.#userDataDir,
				...(accountId ? { accountId } : {}),
				models: models.map(m => ({
					id: m.id,
					name: m.name,
					provider: m.provider,
					subProvider: m.subProvider ?? null,
					reasoning: Boolean(m.reasoning),
					reasoningEfforts: m.reasoningEfforts ?? [],
					contextWindow: m.contextWindow ?? null,
				})),
			});
			return res?.result?.ok !== false;
		} catch {
			return false;
		}
	}

	/**
	 * Creates the profile's empty `accounts.json` on first boot and marks the profile initialized.
	 * Never registers an account (the owner's rule, #58): Momo starts with 0 accounts and shows only
	 * accounts the person adds in Settings › Accounts, never the host's `~/.omp` logins, signed-in
	 * CLIs or API keys from the environment. The v0.1 upgrade migration that once registered an
	 * "existing host" OMP account here is gone, and the core drops the accounts it left behind
	 * (`ACCOUNTS_SCHEMA_VERSION` in `crates/agent/src/accounts/store.rs`).
	 */
	async #initializeAccountsStore(coreClient: CoreAccountsClient, opts: AccountsStoreInitOptions): Promise<void> {
		if (this.#accountsError || this.#accounts.length > 0) return;
		if (!fs.existsSync(path.join(opts.userDataDir, "accounts.json"))) {
			await coreClient.call("accounts.ensureInitialized", { userData: this.#userDataDir }).catch(() => undefined);
		}
		opts.markInitialized?.();
	}

	/** Apply an in-memory snapshot directly (used by unit tests without spawning a full core process). */
	applySnapshotForTest(accounts: AccountsListResponse, orchestration?: OrchestrationGetResponse): void {
		this.#accounts = accounts.accounts.map(a => ({ ...a }));
		this.#pruneRuntimeAuthExpired();
		this.#accountsRevision = accounts.revision;
		if (orchestration) {
			this.#orchestration = orchestration.config;
			this.#orchestrationRevision = orchestration.revision;
			const rawStrategy = orchestration.config.rotationStrategy as string | undefined;
			if (rawStrategy === "quota" || rawStrategy === "drain" || rawStrategy === "even") {
				this.#rotationMode = parseAccountRotationPref(rawStrategy);
			}
		}
		this.#synced = true;
	}

	dispose(): void {
		for (const off of this.#offs) off();
		this.#offs = [];
	}

	list(): AccountsListResponse {
		return {
			accounts: this.#accounts.map(account => ({ ...account })),
			revision: this.#accountsRevision,
			...(this.#accountsCoreInstanceId ? { coreInstanceId: this.#accountsCoreInstanceId } : {}),
		};
	}

	getOrchestration(): OrchestrationGetResponse {
		return {
			config: this.#orchestration,
			revision: this.#orchestrationRevision,
			...(this.#orchestrationCoreInstanceId ? { coreInstanceId: this.#orchestrationCoreInstanceId } : {}),
		};
	}

	hasRegisteredAccounts(): boolean {
		return this.#accounts.length > 0;
	}

	hasEnabledAccounts(): boolean {
		return this.#accounts.some(account => account.enabled);
	}

	hasEnabledBackend(backend: IpcAgentBackendId): boolean {
		return this.#accounts.some(account => account.enabled && ipcBackendsEqual(account.backend, backend));
	}

	async quotaDecision(
		core: CoreAccountsClient,
		accountId: string,
		provider?: string | null,
		error?: Record<string, unknown>,
		options?: {
			model?: string | null;
			phase?: "spawn" | "turn_start" | "error";
			strategy?: AccountRotationMode;
			excludeAccountIds?: string[];
		},
	) {
		const params: Record<string, unknown> = { accountId, provider, error };
		if (options?.model) params.model = options.model;
		if (options?.phase) params.phase = options.phase;
		if (options?.strategy) params.strategy = options.strategy;
		if (options?.excludeAccountIds?.length) params.excludeAccountIds = options.excludeAccountIds;
		const decision = (await core.call<UsageRotationDecision>("usage.rotation", params)).result;
		if (decision.action !== "switch") return decision;
		const account = this.getAccount(decision.accountId);
		// A previous core's wire label can still be its stored name. Resolve it from the current
		// registry when available and keep the core's answer if this mirror has not caught up.
		return {
			...decision,
			displayIdentity:
				account && account.label === decision.label
					? accountDisplayIdentity(account, this.#accounts)
					: decision.label,
		};
	}

	getAccount(id: string): RegisteredAccount | undefined {
		return this.#accounts.find(account => account.id === id);
	}

	/** Resolve a full `(accountId, backend, modelId, subProvider, provider, modelSpec, env)` for an enabled account. */
	resolveAccountSelection(ref: {
		accountId: string;
		modelId?: string;
		subProvider?: string | null;
	}): ResolvedAccountSelection | undefined {
		const account = this.#accounts.find(item => item.id === ref.accountId && item.enabled);
		if (!account) return undefined;
		const resolvedModelId = ref.modelId?.trim() || account.cachedModels[0]?.id || "";

		const matchedModel =
			account.cachedModels.find(
				model =>
					modelAnswersTo(model, resolvedModelId) &&
					(ref.subProvider == null || (model.subProvider ?? null) === ref.subProvider),
			) ?? account.cachedModels.find(model => modelAnswersTo(model, resolvedModelId));
		const subProvider = ref.subProvider ?? matchedModel?.subProvider ?? null;
		const provider =
			subProvider ?? matchedModel?.provider ?? (account.backend.kind === "omp" ? "omp" : account.backend.provider);
		// Only OMP uses `subProvider/modelId` specs; Direct API and Provider CLI runtimes take the provider's raw native model ID.
		// R5 P1-4: When `modelId` itself contains `/` (e.g. `anthropic/claude-sonnet-4-6` under
		// `subProvider: "openrouter"`), preserve BOTH the explicit `subProvider` AND full `modelId`
		// unless `modelId` already begins with `${subProvider}/`!
		const alreadyPrefixed =
			Boolean(subProvider) && resolvedModelId.toLowerCase().startsWith(`${subProvider?.toLowerCase()}/`);
		const modelSpec =
			account.backend.kind === "omp" && subProvider && resolvedModelId !== "@default" && !alreadyPrefixed
				? `${subProvider}/${resolvedModelId}`
				: resolvedModelId;
		return {
			accountId: account.id,
			backend: account.backend,
			modelId: resolvedModelId,
			subProvider,
			provider,
			modelSpec,
			// Authoritative per-account isolated dirs & decrypted API keys are injected inside Rust `momo-core`.
			env: {},
		};
	}

	/**
	 * Marks an account as auth-expired in memory after a live `OAuth session expired` / `401` failure so
	 * subsequent role-pool and worker selections skip it immediately until the account is re-authenticated
	 * or re-verified (which advances `updatedAtMs`).
	 */
	markAuthExpired(accountId: string): void {
		const account = this.getAccount(accountId);
		if (!account) return;
		this.#runtimeAuthExpired.set(accountId, account.updatedAtMs);
	}

	/** Clears any in-memory runtime auth-expiry marker once the account succeeds again. */
	clearAuthExpired(accountId: string): void {
		this.#runtimeAuthExpired.delete(accountId);
	}

	/** Records an auth-expiry error from a live turn so subsequent role-pool selections skip the account. */
	noteProviderError(accountId: string | undefined, code?: string, message?: string): void {
		if (accountId && isAuthExpiredError(code, message)) {
			this.markAuthExpired(accountId);
		}
	}

	#pruneRuntimeAuthExpired(): void {
		for (const [accountId, markedAt] of this.#runtimeAuthExpired) {
			const account = this.getAccount(accountId);
			if (!account || account.updatedAtMs > markedAt || account.status.state !== "ready") {
				this.#runtimeAuthExpired.delete(accountId);
			}
		}
	}

	/** Whether the account's sign-in is known to be gone (`needs_auth` or runtime auth-expiry): never picked on its own. */
	#signedOut(accountId: string): boolean {
		const account = this.getAccount(accountId);
		if (!account) return true;
		if (account.status.state === "needs_auth") return true;
		const markedAt = this.#runtimeAuthExpired.get(accountId);
		return markedAt !== undefined && account.updatedAtMs <= markedAt;
	}

	/** Whether the account is enabled, ready, and signed in (excludes `needs_auth`, `binary_missing`, `error`, and runtime auth-expiry). */
	#isUsable(accountId: string): boolean {
		const account = this.getAccount(accountId);
		return Boolean(account?.enabled && account.status.state === "ready" && !this.#signedOut(accountId));
	}

	/** Enabled accounts, usable ones first (a stable order otherwise). */
	#enabledSignedInFirst(): RegisteredAccount[] {
		const enabled = this.#accounts.filter(account => account.enabled);
		return [
			...enabled.filter(account => this.#isUsable(account.id)),
			...enabled.filter(account => !this.#isUsable(account.id) && !this.#signedOut(account.id)),
			...enabled.filter(account => this.#signedOut(account.id)),
		];
	}

	/** Identifies Antigravity's Gemini vs Claude/GPT quota pool for a model id. */
	#antigravityPool(modelId?: string | null): "gemini" | "claude_gpt" | null {
		const lower = modelId?.trim().toLowerCase() ?? "";
		if (!lower) return null;
		if (lower.includes("gemini")) return "gemini";
		if (
			lower.includes("claude") ||
			lower.includes("gpt") ||
			lower.includes("sonnet") ||
			lower.includes("opus") ||
			lower.includes("haiku") ||
			lower.includes("fable") ||
			lower.includes("codex") ||
			/^o[134]/.test(lower)
		) {
			return "claude_gpt";
		}
		return null;
	}

	#entryFor(accountId: string, subProvider?: string | null): UsageEntry | undefined {
		const entries = this.#usageOverview?.entries;
		if (!entries?.length) return undefined;
		const own = entries.filter(e => e.accountId === accountId);
		if (!own.length) return undefined;
		if (subProvider && own[0].backend.kind === "omp") {
			const scoped = own.filter(e => e.provider === subProvider);
			return scoped.find(e => e.active) ?? scoped[0] ?? own.find(e => e.provider === "omp");
		}
		return own.find(e => e.active) ?? own[0];
	}

	#relevantWindows(entry: UsageEntry, modelId?: string | null): UsageWindowInfo[] {
		const whole = entry.windows.filter(w => w.kind !== "model");
		if (
			entry.backend.kind === "provider_cli" &&
			entry.backend.provider === "antigravity" &&
			whole.some(w => Boolean(w.group))
		) {
			const pool = this.#antigravityPool(modelId);
			if (pool) {
				const scoped = whole.filter(w => {
					if (!w.group) return true;
					const g = w.group.toLowerCase();
					return pool === "gemini"
						? g.includes("gemini")
						: g.includes("claude") || g.includes("gpt") || g.includes("3p") || !g.includes("gemini");
				});
				if (scoped.length) return scoped;
			}
		}
		return whole;
	}

	#windowDurationMs(w: UsageWindowInfo): number {
		const HOUR = 60 * 60 * 1000;
		if (w.durationMs && w.durationMs > 0) return w.durationMs;
		switch (w.kind) {
			case "five_hour":
				return 5 * HOUR;
			case "daily":
				return 24 * HOUR;
			case "weekly":
			case "model":
				return 7 * 24 * HOUR;
			case "monthly":
				return 30 * 24 * HOUR;
			default:
				return 5 * HOUR;
		}
	}

	#isExhausted(accountId: string, modelId?: string | null, subProvider?: string | null, now = Date.now()): boolean {
		const entry = this.#entryFor(accountId, subProvider);
		if (!entry) return false;
		if (entry.state.state === "auth_expired" || entry.state.state === "refresh_failed") return true;
		if (entry.cooldownUntilMs && entry.cooldownUntilMs > now) return true;
		const STALE_EXHAUSTED_MS = 30 * 60 * 1000;
		return this.#relevantWindows(entry, modelId).some(w => {
			if (w.resetsAtMs && w.resetsAtMs <= now) return false;
			const atCap = w.status === "exhausted" || (w.used !== undefined && w.used >= 1.0);
			if (!atCap) return false;
			if (!w.resetsAtMs && entry.fetchedAtMs && now - entry.fetchedAtMs >= STALE_EXHAUSTED_MS) return false;
			return true;
		});
	}

	#quotaRank(
		accountId: string,
		modelId?: string | null,
		subProvider?: string | null,
		now = Date.now(),
	): { band: number; score: number; headroom: number } {
		const entry = this.#entryFor(accountId, subProvider);
		if (entry?.state.state !== "ok") return { band: 2, score: 0, headroom: 0 };
		const STALE_EXHAUSTED_MS = 30 * 60 * 1000;
		const windows = this.#relevantWindows(entry, modelId).filter(w => {
			if (w.used === undefined) return false;
			const atCap = w.status === "exhausted" || w.used >= 1.0;
			if (atCap && !w.resetsAtMs && entry.fetchedAtMs && now - entry.fetchedAtMs >= STALE_EXHAUSTED_MS) {
				return false;
			}
			return true;
		});
		if (!windows.length) return { band: 2, score: 0, headroom: 0 };
		let isHot = false;
		let shortDrain: number | undefined;
		let longDrain: number | undefined;
		let otherDrain: number | undefined;
		let maxUsed = 0;
		for (const w of windows) {
			const expired = Boolean(w.resetsAtMs && w.resetsAtMs <= now);
			const used = expired ? 0 : Math.min(1, Math.max(0, w.used ?? 0));
			if (w.kind === "five_hour" && used >= 0.85) isHot = true;
			maxUsed = Math.max(maxUsed, used);
			const remaining = Math.max(0, 1 - used);
			const durMs = Math.max(60_000, this.#windowDurationMs(w));
			const leftMs = w.resetsAtMs && w.resetsAtMs > now ? Math.max(60_000, w.resetsAtMs - now) : durMs;
			const drain = remaining * (durMs / leftMs);
			if (w.kind === "five_hour") shortDrain = shortDrain === undefined ? drain : Math.max(shortDrain, drain);
			else if (w.kind === "daily" || w.kind === "weekly" || w.kind === "monthly")
				longDrain = longDrain === undefined ? drain : Math.max(longDrain, drain);
			else otherDrain = otherDrain === undefined ? drain : Math.max(otherDrain, drain);
		}
		const score =
			longDrain !== undefined && shortDrain !== undefined
				? 0.7 * longDrain + 0.3 * shortDrain
				: (longDrain ?? shortDrain ?? otherDrain ?? 0);
		return { band: isHot ? 1 : 0, score, headroom: Math.max(0, 1 - maxUsed) };
	}

	/** Resolve the destination's own model and provider before ranking its quota. */
	#siblingsOf(base: ResolvedAccountSelection): ResolvedAccountSelection[] {
		const source = this.getAccount(base.accountId);
		if (!source) return [];
		const provider = base.subProvider || base.provider;
		const family = accountProviderKey(source.backend, provider);
		if (
			source.backend.kind === "omp" &&
			source.modelsSource === "fallback" &&
			!this.#usageOverview?.entries.some(e => e.accountId === source.id && e.provider === provider)
		)
			return this.#isUsable(source.id) ? [base] : [];
		const modelId =
			source.backend.kind === "omp" && base.modelId.startsWith(`${provider}/`)
				? base.modelId.slice(provider.length + 1)
				: base.modelId;
		const sourceModel = source.cachedModels.find(
			m =>
				modelAnswersTo(m, modelId) && (source.backend.kind !== "omp" || (m.subProvider || m.provider) === provider),
		);
		const canonicalId = sourceModel?.id ?? modelId;
		return this.#accounts.flatMap(other => {
			if (!this.#isUsable(other.id) || (source.customBaseUrl ?? null) !== (other.customBaseUrl ?? null)) return [];
			if (other.id === source.id) return [base];
			const sameBackend = ipcBackendsEqual(source.backend, other.backend);
			const row = other.cachedModels.find(
				m =>
					accountProviderKey(other.backend, m.subProvider || m.provider) === family &&
					modelAnswersTo(m, canonicalId) &&
					(other.backend.kind !== "omp" ||
						other.modelsSource !== "fallback" ||
						this.#usageOverview?.entries.some(
							e => e.accountId === other.id && e.provider === (m.subProvider || m.provider),
						)),
			);
			// Older registries can have no catalog. Preserve that binding within the same runtime.
			if (
				!row &&
				!(
					sameBackend &&
					!other.cachedModels.length &&
					(other.backend.kind !== "omp" ||
						this.#usageOverview?.entries.some(e => e.accountId === other.id && e.provider === provider))
				)
			)
				return [];
			const selection = this.resolveAccountSelection({
				accountId: other.id,
				modelId: row?.id ?? modelId,
				subProvider: row
					? (row.subProvider ?? (other.backend.kind === "omp" ? row.provider : null))
					: base.subProvider,
			});
			return selection ? [selection] : [];
		});
	}

	#groupKey(account: RegisteredAccount, provider?: string | null): string {
		return `${accountProviderKey(account.backend, provider)}|${account.customBaseUrl ?? ""}`;
	}

	/** Workers on each account group: the live ones, or the batch's baseline plus its picks while those have not started. */
	#groupLoads(now: number): Map<string, number> {
		const live = new Map<string, number>();
		for (const worker of this.#activeWorkers?.() ?? []) {
			const account = worker.accountId ? this.getAccount(worker.accountId) : undefined;
			if (!account) continue;
			const provider =
				worker.subProvider ??
				account.cachedModels.find(m => worker.model && modelAnswersTo(m, worker.model))?.provider;
			const key = this.#groupKey(account, provider);
			live.set(key, (live.get(key) ?? 0) + 1);
		}
		const loads = new Map(live);
		for (const [key, pending] of this.#pendingWorkers) {
			pending.at = pending.at.filter(at => now - at < PENDING_WORKER_MS);
			const running = live.get(key) ?? 0;
			if (!pending.at.length || running >= pending.baseline + pending.at.length) {
				this.#pendingWorkers.delete(key);
				continue;
			}
			loads.set(key, pending.baseline + pending.at.length);
		}
		return loads;
	}

	#notePendingWorker(key: string, loads: Map<string, number>, now: number): void {
		const pending = this.#pendingWorkers.get(key);
		if (pending) pending.at.push(now);
		else this.#pendingWorkers.set(key, { baseline: loads.get(key) ?? 0, at: [now] });
	}

	/** What `workerSelection` weighs for one pool model: its group's best headroom, heat, load and free accounts. */
	#candidateFacts(candidate: ResolvedAccountSelection, loads: Map<string, number>, now: number): CandidateFacts {
		const account = this.getAccount(candidate.accountId);
		const group = this.#siblingsOf(candidate);
		const available = group.filter(
			other => !this.#isExhausted(other.accountId, other.modelId, other.subProvider, now),
		);
		let headroom: number | undefined;
		let hot = true;
		for (const other of available) {
			const rank = this.#quotaRank(other.accountId, other.modelId, other.subProvider, now);
			if (rank.band === 2) continue;
			headroom = Math.max(headroom ?? 0, rank.headroom);
			if (rank.band === 0) hot = false;
		}
		return {
			headroom: headroom ?? null,
			hot: headroom !== undefined && hot,
			load: account ? (loads.get(this.#groupKey(account, candidate.subProvider ?? candidate.provider)) ?? 0) : 0,
			capacity: Math.max(1, available.length),
			modelId: candidate.modelId,
			effort: candidate.effort,
		};
	}

	/**
	 * Spreads new session and worker assignments across healthy sibling accounts of the same
	 * provider and endpoint according to the active rotation mode (`quota` or `drain`), automatically
	 * skipping exhausted and cooled-down accounts before hitting 100%.
	 */
	#rotateSiblingSelection(base: ResolvedAccountSelection, recordAssignment: boolean): ResolvedAccountSelection {
		const siblings = this.#siblingsOf(base);
		const now = Date.now();
		const available = siblings.filter(
			account => !this.#isExhausted(account.accountId, account.modelId, account.subProvider, now),
		);
		if (!available.length) return base;

		// Drain mode: keep using the current account while it is not exhausted or cooled down.
		if (this.#rotationMode === "drain" && available.some(account => account.accountId === base.accountId)) {
			return base;
		}

		// Quota mode (or Drain mode when the current account is exhausted/cooled down):
		// rank available siblings by imminent reset and remaining headroom.
		const anySignal = siblings.some(account => {
			const entry = this.#entryFor(account.accountId, account.subProvider);
			return Boolean(
				entry &&
					(entry.state.state === "ok" ||
						(entry.cooldownUntilMs && entry.cooldownUntilMs > now) ||
						entry.state.state === "auth_expired" ||
						entry.state.state === "refresh_failed"),
			);
		});
		if (this.#rotationMode === "quota" && !anySignal) return base;
		const ranked = [...available].sort((a, b) => {
			const ra = this.#quotaRank(a.accountId, a.modelId, a.subProvider, now);
			const rb = this.#quotaRank(b.accountId, b.modelId, b.subProvider, now);
			if (ra.band !== rb.band) return ra.band - rb.band;
			if (rb.score !== ra.score) return rb.score - ra.score;
			if (rb.headroom !== ra.headroom) return rb.headroom - ra.headroom;
			const la = this.#evenLastUsed.get(a.accountId) ?? 0;
			const lb = this.#evenLastUsed.get(b.accountId) ?? 0;
			if (la !== lb) return la - lb;
			if (a.accountId === base.accountId) return -1;
			if (b.accountId === base.accountId) return 1;
			return a.accountId.localeCompare(b.accountId);
		});
		const winner = ranked[0];
		if (recordAssignment) this.#evenLastUsed.set(winner.accountId, ++this.#evenCounter);
		return {
			...winner,
			...(base.speed ? { speed: base.speed } : {}),
			...(base.effort ? { effort: base.effort } : {}),
		};
	}

	/**
	 * Resolved Coordinator default selection for new local tabs (`orchestration.defaultCoordinator` or first enabled
	 * account). A coordinator whose sign-in expired or account is unusable is skipped for the first usable default
	 * fallback candidate, then another usable account of its backend, then any usable account; it stays only when
	 * nothing else is usable. Healthy sibling accounts rotate according to the active rotation mode (`quota`/`even`).
	 */
	defaultCoordinatorSelection(): ResolvedAccountSelection | undefined {
		const coordRef = this.#orchestration.defaultCoordinator;
		const coordinator = coordRef && this.resolveAccountSelection(coordRef);
		if (coordRef && coordinator) {
			if (this.#isUsable(coordinator.accountId)) {
				return this.#rotateSiblingSelection(withRoleOptions(coordinator, coordRef), true);
			}
			const fallback = this.#resolveRefs(this.#orchestration.fallback.defaultChain).find(candidate =>
				this.#isUsable(candidate.accountId),
			);
			if (fallback) return this.#rotateSiblingSelection(fallback, true);
		}
		const usable = this.#enabledSignedInFirst().filter(account => this.#isUsable(account.id));
		const sibling = coordinator && this.#siblingsOf(coordinator)[0];
		if (sibling && coordRef) return this.#rotateSiblingSelection(withRoleOptions(sibling, coordRef), true);
		const sameBackend = coordinator && usable.find(account => ipcBackendsEqual(account.backend, coordinator.backend));
		if (sameBackend) {
			const modelId = sameBackend.cachedModels.some(model => modelAnswersTo(model, coordinator.modelId))
				? coordinator.modelId
				: undefined;
			const resolved = this.resolveAccountSelection({ accountId: sameBackend.id, modelId });
			return resolved ? this.#rotateSiblingSelection(resolved, true) : undefined;
		}
		const first = usable[0];
		if (first) {
			const resolved = this.resolveAccountSelection({ accountId: first.id });
			return resolved ? this.#rotateSiblingSelection(resolved, true) : undefined;
		}
		if (coordRef && coordinator) return withRoleOptions(coordinator, coordRef);
		const any = this.#accounts.find(account => account.enabled);
		return any ? this.resolveAccountSelection({ accountId: any.id }) : undefined;
	}

	/** A fresh scheduled turn uses the same coordinator as a new tab. A saved account or backend is binding. */
	scheduleSelection(selector: string | null): ResolvedAccountSelection {
		const coordinator = this.defaultCoordinatorSelection();
		if (!coordinator) throw new Error("Add or enable an account in Settings › Accounts to run this schedule.");
		if (!selector) return coordinator;
		const qualified = /^(account|backend):([^:]+):(.*)$/s.exec(selector);
		if (!qualified && /^(account|backend):/.test(selector))
			throw new Error("Use account:<id>:<model> or backend:<name>:<model> in Settings › Schedules.");
		const accounts = this.#enabledSignedInFirst();
		// Prefer the coordinator when the same model is available on several registered accounts (signed-in ones first:
		// the sort is stable).
		accounts.sort((a, b) => Number(b.id === coordinator.accountId) - Number(a.id === coordinator.accountId));
		const candidates = qualified
			? accounts.filter(
					account => (qualified[1] === "account" ? account.id : backendKey(account.backend)) === qualified[2],
				)
			: accounts;
		const model = qualified?.[3] ?? selector;
		if (!model && candidates[0]?.id === coordinator.accountId) return coordinator;
		const slash = model.indexOf("/");
		const provider = slash < 0 ? null : model.slice(0, slash);
		const bare = model.slice(slash + 1);
		for (const account of candidates) {
			for (const row of account.cachedModels) {
				const raw = modelAnswersTo(row, model);
				if (
					raw ||
					(provider && (row.provider === provider || row.subProvider === provider) && modelAnswersTo(row, bare))
				) {
					return this.resolveAccountSelection({
						accountId: account.id,
						modelId: raw ? model : bare,
						subProvider: row.subProvider,
					})!;
				}
			}
		}
		const account = candidates[0];
		if (!account)
			throw new Error("The selected schedule account or backend is unavailable. Update it in Settings › Schedules.");
		// Preserve custom model IDs and stock selectors (including @roles) on the selected runtime.
		return this.resolveAccountSelection({ accountId: account.id, modelId: model })!;
	}

	/**
	 * The account of `backend` a local tab that is not new runs under (a stored conversation, a folder Momo was opened
	 * on, a saved tab with no account of its own, such as one saved before accounts existed): the coordinator's when it
	 * is an account of that backend, else the first enabled one. Never another backend's: a saved tab keeps its backend
	 * and resume handle. An OMP tab names no model, so a conversation keeps its own; another backend's takes the
	 * account's default model.
	 */
	defaultSelectionFor(backend: IpcAgentBackendId): ResolvedAccountSelection | undefined {
		const coordinator = this.#orchestration.defaultCoordinator?.accountId;
		const matches = (account: RegisteredAccount) => account.enabled && ipcBackendsEqual(account.backend, backend);
		const candidates = this.#enabledSignedInFirst().filter(matches);
		const account = candidates.find(item => item.id === coordinator && !this.#signedOut(item.id)) ?? candidates[0];
		if (!account) return undefined;
		const bare: ResolvedAccountSelection = {
			accountId: account.id,
			backend: account.backend,
			modelId: "",
			subProvider: null,
			provider: account.backend.kind === "omp" ? "omp" : account.backend.provider,
			modelSpec: "",
			env: {},
		};
		if (account.backend.kind === "omp") return bare;
		return this.resolveAccountSelection({ accountId: account.id }) ?? bare;
	}

	defaultCoordinatorBackend(): IpcAgentBackendId | undefined {
		return this.defaultCoordinatorSelection()?.backend;
	}

	/**
	 * Resolve the runtime account+model for an orchestration role.
	 * Roles without an explicit model inherit the composer's saved coordinator.
	 */
	resolveRoleSelection(role: OrchestrationRoleKey, pinned?: IpcAgentBackendId): ResolvedAccountSelection | undefined {
		return this.#workerSelection({ role, slot: 0 }, false, pinned);
	}

	#resolveRefs(refs: AccountModelRef[]): ResolvedAccountSelection[] {
		return refs.flatMap(ref => {
			const selection = this.resolveAccountSelection(ref);
			return selection ? [withRoleOptions(selection, ref)] : [];
		});
	}

	/** The role's accounts a worker may run on: only enabled, ready, signed-in accounts (never expired, errored or missing-binary). */
	#rolePool(role: OrchestrationRoleKey): ResolvedAccountSelection[] {
		return this.#resolveRefs(roleModels(this.#orchestration, role)).filter(candidate =>
			this.#isUsable(candidate.accountId),
		);
	}

	/**
	 * The account and model a fresh worker of `route` runs on. A role pool is scored model by model
	 * (the core's `usage/distribution.rs`): normalized quota headroom of the model's accounts, minus the workers already running or
	 * just assigned there, with the task's nature as a soft preference; exhausted and cooled-down models are out, and
	 * a tie goes round robin by slot. The chosen model's sibling accounts then rotate by the rotation mode. The core's
	 * pre-flight and the launch of one open ask with the same route and get the same model.
	 *
	 * `pinned`: the backend the pre-flight already checked and the tab is opened on (`sidecar-factory.ts`). The pick
	 * then stays among the pool's models of that backend, so a launch whose remembered pick expired (`ROUTE_PICK_MS`)
	 * or whose loads changed while it queued still runs a configured model, never the backend account's first cached
	 * one. A pool with no model of that backend answers as if no pool were set.
	 */
	workerSelection(route: WorkerRoute, pinned?: IpcAgentBackendId): ResolvedAccountSelection | undefined {
		return this.#workerSelection(route, true, pinned);
	}

	#workerSelection(
		{ role, slot, parent, nature }: WorkerRoute,
		record: boolean,
		pinned?: IpcAgentBackendId,
	): ResolvedAccountSelection | undefined {
		const fullPool = role ? this.#rolePool(role) : [];
		const pool = pinned ? fullPool.filter(c => ipcBackendsEqual(c.backend, pinned)) : fullPool;
		if (pool.length) {
			const now = Date.now();
			// A model is out once every account of its group is spent or cooling down for it; one spent account of
			// several only hands the worker to a sibling (the rotation below).
			const healthy = pool.filter(c =>
				this.#siblingsOf(c).some(
					other => !this.#isExhausted(other.accountId, other.modelId, other.subProvider, now),
				),
			);
			if (healthy.length === 1) {
				return this.#rotateSiblingSelection(healthy[0], record);
			}
			if (healthy.length > 1) {
				const keyOf = (c: ResolvedAccountSelection) =>
					`${c.accountId}\u0000${c.modelId}\u0000${c.subProvider ?? ""}`;
				const routeKey = `${role}:${slot}`;
				for (const [key, pick] of this.#routePicks)
					if (now - pick.at >= ROUTE_PICK_MS) this.#routePicks.delete(key);
				const remembered = this.#routePicks.get(routeKey);
				const again = remembered && healthy.find(c => keyOf(c) === remembered.key);
				if (again) return this.#rotateSiblingSelection(again, false);
				const loads = this.#groupLoads(now);
				const candidates = healthy.map(candidate => this.#candidateFacts(candidate, loads, now));
				let index: number | null = null;
				try {
					index = hub().callOnce<number | null>(distribution, "pick", { role, nature, slot, candidates });
				} catch (err) {
					console.warn(`[accounts] worker pick by turn: ${err instanceof Error ? err.message : String(err)}`);
				}
				const chosen = healthy[index ?? slot % healthy.length] ?? healthy[slot % healthy.length];
				if (record) {
					this.#routePicks.set(routeKey, { at: now, key: keyOf(chosen) });
					const account = this.getAccount(chosen.accountId);
					if (account)
						this.#notePendingWorker(this.#groupKey(account, chosen.subProvider ?? chosen.provider), loads, now);
				}
				return this.#rotateSiblingSelection(chosen, record);
			}
			// All explicit pool entries are exhausted: try a healthy sibling of the slotted entry's backend.
			return this.#rotateSiblingSelection(pool[slot % pool.length], record);
		}
		if (parent) {
			const source = parent.accountId && this.resolveAccountSelection({ ...parent, accountId: parent.accountId });
			const sibling = source && this.#siblingsOf(source).find(candidate => candidate.accountId !== source.accountId);
			if (source && !this.#isUsable(source.accountId) && sibling)
				return this.#rotateSiblingSelection(
					withRoleOptions(sibling, { ...parent, accountId: source.accountId }),
					true,
				);
			const backendAccounts = this.#accounts.filter(a => a.enabled && ipcBackendsEqual(a.backend, parent.backend));
			// The parent's backend on an account still usable (ready & signed in); if every one of that backend is
			// expired or unavailable, fall back to the coordinator's selection (itself skipping unusable ones).
			const matches = backendAccounts.filter(a => this.#isUsable(a.id));
			const account =
				matches.find(a => a.id === parent.accountId) ??
				matches.find(a => a.cachedModels.some(m => modelAnswersTo(m, parent.modelId))) ??
				matches[0];
			if (!account) return backendAccounts.length ? this.defaultCoordinatorSelection() : undefined;
			const ref = { ...parent, accountId: account.id };
			const resolved = this.resolveAccountSelection(ref);
			return resolved && this.#rotateSiblingSelection(withRoleOptions(resolved, ref), true);
		}
		return this.defaultCoordinatorSelection();
	}

	/**
	 * Resolve ordered enabled failover candidates for `role` (or default chain) when automatic failover
	 * is enabled (and when `trigger` is supplied, only if that trigger is enabled in `fallback.triggers`).
	 */
	resolveFallbackChain(role?: OrchestrationRoleKey, trigger?: FallbackTrigger): ResolvedAccountSelection[] {
		const { fallback } = this.#orchestration;
		if (!fallback.enabled) return [];
		if (trigger && !fallback.triggers.includes(trigger)) return [];
		const usable = (candidates: ResolvedAccountSelection[]) =>
			candidates.filter(candidate => this.#isUsable(candidate.accountId));
		const roleChain = role ? fallback.roleChains[role] : undefined;
		if (roleChain?.length) return usable(this.#resolveRefs(roleChain));
		const pool = role && this.#orchestration.roleAlternates?.[role]?.length ? this.#rolePool(role) : [];
		return usable([...pool, ...this.#resolveRefs(fallback.defaultChain)]);
	}

	/**
	 * Picks the next untried failover candidate from `OrchestrationConfig.fallback` for a live
	 * turn/provider error, skipping the currently active `(accountId, modelId)` and any already-tried
	 * candidates for the current turn.
	 */
	selectNextFallback(opts: {
		currentAccountId?: string;
		currentModelId?: string;
		role?: OrchestrationRoleKey;
		trigger: FallbackTrigger;
		triedKeys: ReadonlySet<string>;
	}): ResolvedAccountSelection | undefined {
		const candidates = this.resolveFallbackChain(opts.role, opts.trigger);
		for (const candidate of candidates) {
			const key = `${candidate.accountId}:${candidate.modelId}:${candidate.subProvider ?? ""}`;
			if (opts.triedKeys.has(key)) continue;
			if (
				opts.currentAccountId &&
				candidate.accountId === opts.currentAccountId &&
				(!opts.currentModelId ||
					candidate.modelId === opts.currentModelId ||
					candidate.modelSpec === opts.currentModelId)
			) {
				continue;
			}
			return candidate;
		}
		return undefined;
	}
}
