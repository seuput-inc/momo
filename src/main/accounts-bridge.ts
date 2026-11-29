/**
 * Thin read-through mirror and runtime orchestration resolver backed 100% by Rust `momo-core`.
 *
 * Rust `momo-core` (`crates/core/src/accounts/**`, `Route::Core`) is the SOLE authoritative owner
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
import {
	ACCOUNTS_CHANGED,
	ipcBackendDisplayName,
	ipcBackendsEqual,
	ORCHESTRATION_CHANGED,
} from "../shared/account-channels";
import type { AccountsListResponse, RegisteredAccount } from "../shared/accounts";
import { DEFAULT_AGENT_BACKEND_PREF, parseIpcAgentBackendId } from "../shared/agent-backend-channels";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import {
	emptyOrchestrationConfig,
	type FallbackTrigger,
	type OrchestrationConfig,
	type OrchestrationGetResponse,
	type OrchestrationRoleKey,
} from "../shared/orchestration";
import type { ResolvedAccountSelection } from "./tab-account-selection";

export interface CoreAccountsClient {
	call<T = unknown>(
		method: string,
		params?: Record<string, unknown>,
		opts?: { timeoutMs?: number },
	): Promise<{ result: T }>;
	on(event: string, listener: (data: unknown) => void): () => void;
}

interface SubscribeSnapshot {
	accounts: AccountsListResponse;
	orchestration: OrchestrationGetResponse;
	accountsError?: string | null;
	orchestrationError?: string | null;
}

interface AccountsChangedEvent {
	accounts: RegisteredAccount[];
	revision: number;
	disabledAccountId?: string;
	removedAccountId?: string;
}

interface OrchestrationChangedEvent {
	config: OrchestrationConfig;
	revision: number;
}

export interface LegacyMigrationOptions {
	userDataDir: string;
	legacyPrefs?: () => Record<string, unknown>;
	hasPriorMomoHistory?: () => boolean;
}

function hasPriorPrefsMarkers(legacyPrefs?: Record<string, unknown>): boolean {
	if (!legacyPrefs) return false;
	if (parseIpcAgentBackendId(legacyPrefs[DEFAULT_AGENT_BACKEND_PREF]) !== undefined) return true;
	if (legacyPrefs.firstRunComplete === true) return true;
	if (typeof legacyPrefs.lastSeenVersion === "string" && legacyPrefs.lastSeenVersion.trim().length > 0) return true;
	const sidebar = legacyPrefs.sidebar;
	if (typeof sidebar === "object" && sidebar !== null) {
		const projects = (sidebar as { projects?: unknown }).projects;
		if (Array.isArray(projects) && projects.length > 0) return true;
	}
	return false;
}

export class AccountsCoreBridge {
	readonly #userDataDir: string;
	#accounts: RegisteredAccount[] = [];
	#accountsRevision = 0;
	#orchestration: OrchestrationConfig = emptyOrchestrationConfig();
	#orchestrationRevision = 0;
	#accountsError: string | null = null;
	#orchestrationError: string | null = null;
	#synced = false;
	#migrationChecked = false;
	#broadcast?: (channel: string, data: unknown) => void;
	#onAccountInvalidated?: (accountId: string, reason: "disabled" | "removed") => void;
	#offs: Array<() => void> = [];

	constructor(userDataDir: string) {
		this.#userDataDir = userDataDir;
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

	/**
	 * Connects to Rust `momo-core`, subscribes to live `accounts.changed` / `orchestration.changed`
	 * events, performs the initial snapshot sync, and optionally runs upgrade-only v0.1.0 migration.
	 */
	async connect(coreClient: CoreAccountsClient, migration?: LegacyMigrationOptions): Promise<void> {
		this.dispose();
		this.#offs.push(
			coreClient.on("accounts.changed", raw => {
				const data = raw as unknown as AccountsChangedEvent;
				if (!Array.isArray(data?.accounts)) return;
				this.#accounts = data.accounts;
				if (typeof data.revision === "number") this.#accountsRevision = data.revision;
				this.#accountsError = null;
				if (typeof data.disabledAccountId === "string" && data.disabledAccountId) {
					this.#onAccountInvalidated?.(data.disabledAccountId, "disabled");
				}
				if (typeof data.removedAccountId === "string" && data.removedAccountId) {
					this.#onAccountInvalidated?.(data.removedAccountId, "removed");
				}
				this.#broadcast?.(ACCOUNTS_CHANGED, this.list());
			}),
			coreClient.on("orchestration.changed", raw => {
				const data = raw as unknown as OrchestrationChangedEvent;
				if (!data?.config || typeof data.config !== "object") return;
				this.#orchestration = data.config;
				if (typeof data.revision === "number") this.#orchestrationRevision = data.revision;
				this.#orchestrationError = null;
				this.#broadcast?.(ORCHESTRATION_CHANGED, this.getOrchestration());
			}),
			coreClient.on("ready", () => {
				void this.syncFromCore(coreClient);
			}),
		);

		await this.syncFromCore(coreClient);
		if (migration && !this.#migrationChecked) {
			this.#migrationChecked = true;
			await this.#maybeMigrateLegacyV010(coreClient, migration);
		}
	}

	async syncFromCore(coreClient: CoreAccountsClient): Promise<void> {
		try {
			const { result } = await coreClient.call<SubscribeSnapshot>("accounts.subscribe", {
				userData: this.#userDataDir,
			});
			if (result?.accounts && Array.isArray(result.accounts.accounts)) {
				this.#accounts = result.accounts.accounts;
				this.#accountsRevision = result.accounts.revision ?? 0;
			}
			if (result?.orchestration?.config) {
				this.#orchestration = result.orchestration.config;
				this.#orchestrationRevision = result.orchestration.revision ?? 0;
			}
			this.#accountsError = result?.accountsError ?? null;
			this.#orchestrationError = result?.orchestrationError ?? null;
			this.#synced = true;
		} catch {
			// Best-effort sync; keep existing snapshot until core becomes ready.
		}
	}

	/**
	 * Upgrade-only migration strictly for genuine pre-Account-First `v0.1.0` users:
	 * - NEVER runs on fresh installs (no prior prefs / history).
	 * - NEVER runs when `accounts.json` already exists on disk (including corrupt files).
	 * - Writes exclusively through Rust Core RPCs so Rust remains the single authoritative writer.
	 */
	async #maybeMigrateLegacyV010(coreClient: CoreAccountsClient, opts: LegacyMigrationOptions): Promise<void> {
		if (this.#accountsError || this.#accounts.length > 0) return;
		const accountsFile = path.join(opts.userDataDir, "accounts.json");
		if (fs.existsSync(accountsFile)) return;

		const legacyPrefs = opts.legacyPrefs?.();
		const explicitBackend = parseIpcAgentBackendId(legacyPrefs?.[DEFAULT_AGENT_BACKEND_PREF]);
		const upgraded = hasPriorPrefsMarkers(legacyPrefs) || opts.hasPriorMomoHistory?.() === true;
		if (!explicitBackend && !upgraded) return;

		const targetBackend: IpcAgentBackendId = explicitBackend ?? { kind: "omp" };
		try {
			let created: RegisteredAccount | null = null;
			if (targetBackend.kind === "omp") {
				const { result } = await coreClient.call<{ ok: boolean; account?: RegisteredAccount | null }>(
					"accounts.addOmp",
					{ label: "OMP", mode: "existing_host" },
				);
				if (result?.ok && result.account) created = result.account;
			} else if (targetBackend.kind === "provider_cli") {
				const { result } = await coreClient.call<{ account?: RegisteredAccount | null }>("accounts.addCliStart", {
					backend: targetBackend,
					label: ipcBackendDisplayName(targetBackend),
					mode: "import_host",
				});
				if (result?.account) created = result.account;
			}
			if (created) {
				const firstModel = created.cachedModels[0];
				if (firstModel && !this.#orchestration.defaultCoordinator) {
					await coreClient.call("orchestration.update", {
						config: {
							...this.#orchestration,
							defaultCoordinator: {
								accountId: created.id,
								modelId: firstModel.id,
								subProvider: firstModel.subProvider ?? null,
							},
						},
					});
				}
				await this.syncFromCore(coreClient);
			}
		} catch {
			// Migration is strictly best-effort and never blocks app startup.
		}
	}

	/** Apply an in-memory snapshot directly (used by unit tests without spawning a full core process). */
	applySnapshotForTest(accounts: AccountsListResponse, orchestration?: OrchestrationGetResponse): void {
		this.#accounts = accounts.accounts.map(a => ({ ...a }));
		this.#accountsRevision = accounts.revision;
		if (orchestration) {
			this.#orchestration = orchestration.config;
			this.#orchestrationRevision = orchestration.revision;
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
		};
	}

	getOrchestration(): OrchestrationGetResponse {
		return {
			config: this.#orchestration,
			revision: this.#orchestrationRevision,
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
		if (!resolvedModelId) return undefined;
		const matchedModel =
			account.cachedModels.find(
				model =>
					model.id === resolvedModelId &&
					(ref.subProvider == null || (model.subProvider ?? null) === ref.subProvider),
			) ?? account.cachedModels.find(model => model.id === resolvedModelId);
		const subProvider = ref.subProvider ?? matchedModel?.subProvider ?? null;
		const provider =
			subProvider ?? matchedModel?.provider ?? (account.backend.kind === "omp" ? "omp" : account.backend.provider);
		// Only OMP uses `subProvider/modelId` specs; Direct API and Provider CLI runtimes take the provider's raw native model ID.
		const modelSpec =
			account.backend.kind === "omp" && subProvider && !resolvedModelId.includes("/")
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

	/** Resolved Coordinator default selection for new local tabs (`orchestration.defaultCoordinator` or first enabled account). */
	defaultCoordinatorSelection(): ResolvedAccountSelection | undefined {
		const coordRef = this.#orchestration.defaultCoordinator;
		if (coordRef) {
			const resolved = this.resolveAccountSelection(coordRef);
			if (resolved) return resolved;
		}
		const first = this.#accounts.find(account => account.enabled);
		const firstModel = first?.cachedModels[0];
		if (!first || !firstModel) return undefined;
		return this.resolveAccountSelection({
			accountId: first.id,
			modelId: firstModel.id,
			subProvider: firstModel.subProvider ?? null,
		});
	}

	defaultCoordinatorBackend(): IpcAgentBackendId | undefined {
		return this.defaultCoordinatorSelection()?.backend;
	}

	/**
	 * Resolve the runtime account+model for an orchestration role.
	 * `worker`, `review`, and `defaultCoordinator` inherit `defaultCoordinator` when unset;
	 * `fastHelper` remains optional (`undefined` when unset).
	 */
	resolveRoleSelection(role: OrchestrationRoleKey): ResolvedAccountSelection | undefined {
		const explicit = this.#orchestration[role];
		if (explicit) {
			const resolved = this.resolveAccountSelection(explicit);
			if (resolved) return resolved;
		}
		if (role === "worker" || role === "review" || role === "defaultCoordinator") {
			return this.defaultCoordinatorSelection();
		}
		return undefined;
	}

	/**
	 * Resolve ordered enabled failover candidates for `role` (or default chain) when automatic failover
	 * is enabled (and when `trigger` is supplied, only if that trigger is enabled in `fallback.triggers`).
	 */
	resolveFallbackChain(role?: OrchestrationRoleKey, trigger?: FallbackTrigger): ResolvedAccountSelection[] {
		const { fallback } = this.#orchestration;
		if (!fallback.enabled) return [];
		if (trigger && !fallback.triggers.includes(trigger)) return [];
		const roleChain = role ? fallback.roleChains[role] : undefined;
		const refs = roleChain && roleChain.length > 0 ? roleChain : fallback.defaultChain;
		const resolved: ResolvedAccountSelection[] = [];
		for (const ref of refs) {
			const item = this.resolveAccountSelection(ref);
			if (item) resolved.push(item);
		}
		return resolved;
	}
}
