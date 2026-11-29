/**
 * Main-process Account-First 1:N multi-account & orchestration store.
 *
 * Hard invariants:
 * - Fresh install starts with 0 registered accounts (NEVER auto-registers host CLIs,
 *   OMP, or ambient env-var API keys).
 * - Upgrade-only migration runs ONLY when `accounts.json` does not yet exist AND
 *   legacy `prefs.json` already recorded an explicit `defaultAgentBackend` or
 *   `firstRunComplete === true`.
 * - Raw API keys are kept strictly in a local secrets file (mode 0600) and NEVER
 *   returned over IPC or serialized into `accounts.json`.
 */

import { randomUUID } from "node:crypto";
import * as fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
	ipcBackendDisplayName,
	ipcBackendKey,
	ipcBackendRuntimeKind,
	ipcBackendsEqual,
} from "../shared/account-channels";
import type {
	AccountModelDescriptor,
	AccountMutationResponse,
	AccountsAddApiRequest,
	AccountsAddCliCancelResponse,
	AccountsAddCliStartRequest,
	AccountsAddCliStartResponse,
	AccountsAddOmpRequest,
	AccountsListResponse,
	AccountsProbeHostResponse,
	AccountsRemoveResponse,
	AccountsUpdateRequest,
	HostCliProbeItem,
	RegisteredAccount,
} from "../shared/accounts";
import { DEFAULT_AGENT_BACKEND_PREF, parseIpcAgentBackendId } from "../shared/agent-backend-channels";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import {
	emptyOrchestrationConfig,
	type OrchestrationConfig,
	type OrchestrationGetResponse,
	type OrchestrationUpdateResponse,
	pruneAccountFromOrchestration,
} from "../shared/orchestration";
import { systemOmp } from "./omp-runtime";

const ACCOUNTS_FILE = "accounts.json";
const ACCOUNT_SECRETS_FILE = "account-secrets.json";
const ORCHESTRATION_FILE = "orchestration.json";

interface AccountsFileData {
	version: 1;
	revision: number;
	accounts: RegisteredAccount[];
}

interface OrchestrationFileData {
	version: 1;
	revision: number;
	config: OrchestrationConfig;
}

export interface AccountsStoreOptions {
	userDataDir: string;
	/** Optional read-only view of legacy prefs for upgrade-only migration. */
	legacyPrefs?: () => Record<string, unknown>;
	/** Optional host probe overrides (tests). */
	probeHostFn?: () => Promise<AccountsProbeHostResponse>;
	now?: () => number;
}

/** Curated default model catalog per backend so newly registered accounts immediately expose accurate models. */
export function defaultModelsForBackend(backend: IpcAgentBackendId): AccountModelDescriptor[] {
	if (backend.kind === "provider_cli") {
		if (backend.provider === "claude_code") {
			return [
				{
					id: "claude-sonnet-4-6",
					name: "Claude Sonnet 4.6",
					provider: "anthropic",
					reasoning: true,
					contextWindow: 200_000,
				},
				{
					id: "claude-opus-4-6",
					name: "Claude Opus 4.6",
					provider: "anthropic",
					reasoning: true,
					contextWindow: 200_000,
				},
				{
					id: "claude-haiku-4-5",
					name: "Claude Haiku 4.5",
					provider: "anthropic",
					reasoning: false,
					contextWindow: 200_000,
				},
			];
		}
		if (backend.provider === "codex") {
			return [
				{
					id: "gpt-5.4",
					name: "GPT-5.4",
					provider: "openai",
					reasoning: true,
					contextWindow: 200_000,
				},
				{
					id: "gpt-5.4-mini",
					name: "GPT-5.4 Mini",
					provider: "openai",
					reasoning: true,
					contextWindow: 200_000,
				},
				{
					id: "o3",
					name: "o3",
					provider: "openai",
					reasoning: true,
					contextWindow: 200_000,
				},
			];
		}
		if (backend.provider === "antigravity") {
			return [
				{
					id: "gemini-2.5-pro",
					name: "Gemini 2.5 Pro",
					provider: "google",
					reasoning: true,
					contextWindow: 1_000_000,
				},
				{
					id: "gemini-2.5-flash",
					name: "Gemini 2.5 Flash",
					provider: "google",
					reasoning: true,
					contextWindow: 1_000_000,
				},
			];
		}
		return [{ id: "default", name: "Default", provider: "generic_pty", reasoning: false, contextWindow: null }];
	}
	if (backend.kind === "direct_api") {
		if (backend.provider === "anthropic") {
			return [
				{
					id: "claude-sonnet-4-6",
					name: "Claude Sonnet 4.6",
					provider: "anthropic",
					reasoning: true,
					contextWindow: 200_000,
				},
				{
					id: "claude-opus-4-6",
					name: "Claude Opus 4.6",
					provider: "anthropic",
					reasoning: true,
					contextWindow: 200_000,
				},
				{
					id: "claude-haiku-4-5",
					name: "Claude Haiku 4.5",
					provider: "anthropic",
					reasoning: false,
					contextWindow: 200_000,
				},
			];
		}
		if (backend.provider === "open_ai") {
			return [
				{
					id: "gpt-5.4",
					name: "GPT-5.4",
					provider: "openai",
					reasoning: true,
					contextWindow: 200_000,
				},
				{
					id: "gpt-5.4-mini",
					name: "GPT-5.4 Mini",
					provider: "openai",
					reasoning: true,
					contextWindow: 200_000,
				},
				{
					id: "gpt-4.1",
					name: "GPT-4.1",
					provider: "openai",
					reasoning: false,
					contextWindow: 1_000_000,
				},
			];
		}
		if (backend.provider === "google") {
			return [
				{
					id: "gemini-2.5-pro",
					name: "Gemini 2.5 Pro",
					provider: "google",
					reasoning: true,
					contextWindow: 1_000_000,
				},
				{
					id: "gemini-2.5-flash",
					name: "Gemini 2.5 Flash",
					provider: "google",
					reasoning: true,
					contextWindow: 1_000_000,
				},
			];
		}
		if (backend.provider === "open_router") {
			return [
				{
					id: "anthropic/claude-sonnet-4.6",
					name: "Claude Sonnet 4.6",
					provider: "openrouter",
					reasoning: true,
					contextWindow: 200_000,
				},
				{
					id: "openai/gpt-5.4",
					name: "GPT-5.4",
					provider: "openrouter",
					reasoning: true,
					contextWindow: 200_000,
				},
				{
					id: "google/gemini-2.5-pro",
					name: "Gemini 2.5 Pro",
					provider: "openrouter",
					reasoning: true,
					contextWindow: 1_000_000,
				},
			];
		}
		return [
			{
				id: "custom-model",
				name: "Custom Model",
				provider: "openai-compatible",
				reasoning: false,
				contextWindow: 128_000,
			},
		];
	}
	// OMP runtime exposes sub-provider models synced from the OMP session; provide baseline defaults until synced.
	return [
		{
			id: "claude-sonnet-4-6",
			name: "Claude Sonnet 4.6",
			provider: "omp",
			subProvider: "anthropic",
			reasoning: true,
			contextWindow: 200_000,
		},
		{
			id: "gpt-5.4",
			name: "GPT-5.4",
			provider: "omp",
			subProvider: "openai",
			reasoning: true,
			contextWindow: 200_000,
		},
	];
}

function isSafeSegment(value: string): boolean {
	return (
		value.length > 0 &&
		value.length <= 128 &&
		!value.includes("..") &&
		!value.includes("/") &&
		!value.includes("\\") &&
		!value.includes("\0") &&
		!value.includes("\r") &&
		!value.includes("\n")
	);
}

function readJsonSafe<T>(filePath: string): T | null {
	try {
		if (!fs.existsSync(filePath)) return null;
		const raw = fs.readFileSync(filePath, "utf8");
		return JSON.parse(raw) as T;
	} catch {
		return null;
	}
}

function writeJsonAtomic(filePath: string, data: unknown, mode?: number): void {
	const dir = path.dirname(filePath);
	fs.mkdirSync(dir, { recursive: true });
	const tmp = `${filePath}.${randomUUID()}.tmp`;
	fs.writeFileSync(tmp, `${JSON.stringify(data, null, 2)}\n`, { encoding: "utf8", mode });
	fs.renameSync(tmp, filePath);
}

function pathExists(target: string): boolean {
	try {
		return fs.existsSync(target);
	} catch {
		return false;
	}
}

function hasCliBinary(binName: string): boolean {
	const pathEnv = process.env.PATH ?? "";
	const sep = process.platform === "win32" ? ";" : ":";
	const exts = process.platform === "win32" ? [".exe", ".cmd", ".bat", ""] : [""];
	for (const dir of pathEnv.split(sep)) {
		if (!dir) continue;
		for (const ext of exts) {
			if (pathExists(path.join(dir, `${binName}${ext}`))) return true;
		}
	}
	return false;
}

async function defaultProbeHost(): Promise<AccountsProbeHostResponse> {
	const home = os.homedir();
	const clis: HostCliProbeItem[] = [
		{
			backend: { kind: "provider_cli", provider: "claude_code" },
			installed: hasCliBinary("claude"),
			version: null,
			hasExistingHostLogin:
				pathExists(path.join(home, ".claude", ".credentials.json")) || pathExists(path.join(home, ".claude.json")),
		},
		{
			backend: { kind: "provider_cli", provider: "codex" },
			installed: hasCliBinary("codex"),
			version: null,
			hasExistingHostLogin: pathExists(path.join(home, ".codex", "auth.json")),
		},
		{
			backend: { kind: "provider_cli", provider: "antigravity" },
			installed: hasCliBinary("agy"),
			version: null,
			hasExistingHostLogin: pathExists(path.join(home, ".gemini", "antigravity-cli")),
		},
	];
	let ompInstalled = false;
	let ompVersion: string | null = null;
	try {
		const omp = await systemOmp();
		if (omp.ok) {
			ompInstalled = true;
			ompVersion = omp.runtime.version ?? null;
		}
	} catch {
		// Passive probe: never throw on missing omp.
	}
	return { clis, ompInstalled, ompVersion };
}

export class AccountsStore {
	private readonly userDataDir: string;
	private readonly accountsPath: string;
	private readonly secretsPath: string;
	private readonly orchestrationPath: string;
	private readonly probeHostFn: () => Promise<AccountsProbeHostResponse>;
	private readonly now: () => number;

	private accountsData: AccountsFileData;
	private orchestrationData: OrchestrationFileData;
	private secrets: Record<string, string>;
	private readonly activeLogins = new Set<string>();

	constructor(options: AccountsStoreOptions) {
		this.userDataDir = options.userDataDir;
		this.accountsPath = path.join(options.userDataDir, ACCOUNTS_FILE);
		this.secretsPath = path.join(options.userDataDir, ACCOUNT_SECRETS_FILE);
		this.orchestrationPath = path.join(options.userDataDir, ORCHESTRATION_FILE);
		this.probeHostFn = options.probeHostFn ?? defaultProbeHost;
		this.now = options.now ?? (() => Date.now());

		this.secrets = readJsonSafe<Record<string, string>>(this.secretsPath) ?? {};
		const existingAccounts = readJsonSafe<AccountsFileData>(this.accountsPath);
		const existingOrchestration = readJsonSafe<OrchestrationFileData>(this.orchestrationPath);

		if (existingAccounts && Array.isArray(existingAccounts.accounts)) {
			this.accountsData = {
				version: 1,
				revision: typeof existingAccounts.revision === "number" ? existingAccounts.revision : 1,
				accounts: existingAccounts.accounts,
			};
		} else {
			// Fresh install vs upgrade-only migration:
			// ONLY migrate if legacy prefs already recorded an explicit `defaultAgentBackend`
			// or `firstRunComplete === true`. Fresh installs ALWAYS start at 0 accounts!
			this.accountsData = this.buildInitialAccounts(options.legacyPrefs?.());
			this.persistAccounts();
		}

		if (existingOrchestration?.config) {
			this.orchestrationData = {
				version: 1,
				revision: typeof existingOrchestration.revision === "number" ? existingOrchestration.revision : 1,
				config: existingOrchestration.config,
			};
		} else {
			this.orchestrationData = {
				version: 1,
				revision: 1,
				config: emptyOrchestrationConfig(),
			};
			// If upgrade-only migration created a single legacy account, point defaultCoordinator to its first model.
			const first = this.accountsData.accounts[0];
			const firstModel = first?.cachedModels[0];
			if (first && firstModel) {
				this.orchestrationData.config.defaultCoordinator = {
					accountId: first.id,
					modelId: firstModel.id,
					subProvider: firstModel.subProvider ?? null,
				};
			}
			this.persistOrchestration();
		}
	}

	private buildInitialAccounts(legacyPrefs?: Record<string, unknown>): AccountsFileData {
		if (!legacyPrefs) return { version: 1, revision: 1, accounts: [] };
		const explicitBackend = parseIpcAgentBackendId(legacyPrefs[DEFAULT_AGENT_BACKEND_PREF]);
		const legacyComplete = legacyPrefs.firstRunComplete === true;
		if (!explicitBackend && !legacyComplete) {
			// Strict clean-slate invariant: 0 accounts on fresh install.
			return { version: 1, revision: 1, accounts: [] };
		}
		const targetBackend: IpcAgentBackendId = explicitBackend ?? { kind: "omp" };
		const ts = this.now();
		const kind = ipcBackendRuntimeKind(targetBackend);
		const storage =
			kind === "provider_cli"
				? ({ kind: "managed_cli_home", isolated: false } as const)
				: kind === "omp"
					? ({ kind: "omp_profile", isolated: false } as const)
					: ({ kind: "encrypted_secret" } as const);
		const migrated: RegisteredAccount = {
			id: `acct_${randomUUID().slice(0, 12)}`,
			kind,
			backend: targetBackend,
			label: ipcBackendDisplayName(targetBackend),
			enabled: true,
			identity: null,
			storage,
			customBaseUrl: null,
			cachedModels: defaultModelsForBackend(targetBackend),
			status: { state: "ready" },
			createdAtMs: ts,
			updatedAtMs: ts,
			lastVerifiedAtMs: ts,
		};
		return { version: 1, revision: 1, accounts: [migrated] };
	}

	private persistAccounts(): void {
		writeJsonAtomic(this.accountsPath, this.accountsData);
	}

	private persistSecrets(): void {
		writeJsonAtomic(this.secretsPath, this.secrets, 0o600);
	}

	private persistOrchestration(): void {
		writeJsonAtomic(this.orchestrationPath, this.orchestrationData);
	}

	listAccounts(): RegisteredAccount[] {
		return [...this.accountsData.accounts];
	}

	hasRegisteredAccounts(): boolean {
		return this.accountsData.accounts.length > 0;
	}

	hasEnabledAccounts(): boolean {
		return this.accountsData.accounts.some(account => account.enabled);
	}

	hasEnabledBackend(backend: IpcAgentBackendId): boolean {
		return this.accountsData.accounts.some(account => account.enabled && ipcBackendsEqual(account.backend, backend));
	}

	getAccount(id: string): RegisteredAccount | undefined {
		return this.accountsData.accounts.find(account => account.id === id);
	}

	defaultCoordinatorBackend(): IpcAgentBackendId | undefined {
		const coordId = this.orchestrationData.config.defaultCoordinator?.accountId;
		if (coordId) {
			const coord = this.accountsData.accounts.find(account => account.id === coordId && account.enabled);
			if (coord) return coord.backend;
		}
		return this.accountsData.accounts.find(account => account.enabled)?.backend;
	}

	list(): AccountsListResponse {
		return {
			accounts: this.accountsData.accounts.map(account => ({ ...account })),
			revision: this.accountsData.revision,
		};
	}

	async probeHost(): Promise<AccountsProbeHostResponse> {
		return this.probeHostFn();
	}

	async addCliStart(request: AccountsAddCliStartRequest): Promise<AccountsAddCliStartResponse> {
		const backend = parseIpcAgentBackendId(request.backend);
		if (backend?.kind !== "provider_cli") {
			return { loginId: "", status: "error", error: "Invalid CLI backend" };
		}
		const label = request.label.trim() || ipcBackendDisplayName(backend);
		const loginId = `login_${randomUUID().slice(0, 12)}`;
		this.activeLogins.add(loginId);

		const ts = this.now();
		const id = `acct_${randomUUID().slice(0, 12)}`;
		if (!isSafeSegment(id)) {
			this.activeLogins.delete(loginId);
			return { loginId, status: "error", error: "Unsafe account identifier" };
		}
		const isolated = request.mode === "fresh_login";
		if (isolated) {
			const managedDir = path.join(this.userDataDir, "accounts", id);
			fs.mkdirSync(managedDir, { recursive: true, mode: 0o700 });
		}
		const account: RegisteredAccount = {
			id,
			kind: "provider_cli",
			backend,
			label,
			enabled: true,
			identity: null,
			storage: { kind: "managed_cli_home", isolated },
			customBaseUrl: null,
			cachedModels: defaultModelsForBackend(backend),
			status: { state: "ready" },
			createdAtMs: ts,
			updatedAtMs: ts,
			lastVerifiedAtMs: ts,
		};
		this.accountsData.accounts.push(account);
		this.accountsData.revision += 1;
		this.persistAccounts();
		this.ensureDefaultCoordinatorIfEmpty(account);
		this.activeLogins.delete(loginId);
		return { loginId, account, authUrl: null, status: "completed", error: null };
	}

	addCliCancel(loginId: string): AccountsAddCliCancelResponse {
		const existed = this.activeLogins.delete(loginId);
		return { ok: existed || loginId.length > 0 };
	}

	addApi(request: AccountsAddApiRequest): AccountMutationResponse {
		const backend = parseIpcAgentBackendId(request.backend);
		if (backend?.kind !== "direct_api") {
			return { ok: false, error: "Invalid Direct API backend" };
		}
		const apiKey = request.apiKey.trim();
		if (!apiKey) {
			return { ok: false, error: "API key is required" };
		}
		const customBaseUrl = request.customBaseUrl?.trim() || null;
		if (backend.provider === "open_ai_compatible" && !customBaseUrl) {
			return { ok: false, error: "Base URL is required for OpenAI-Compatible endpoints" };
		}
		if (customBaseUrl) {
			try {
				const parsed = new URL(customBaseUrl);
				if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
					return { ok: false, error: "Base URL must use http:// or https://" };
				}
			} catch {
				return { ok: false, error: "Invalid Base URL" };
			}
		}
		const label = request.label.trim() || ipcBackendDisplayName(backend);
		const ts = this.now();
		const id = `acct_${randomUUID().slice(0, 12)}`;
		this.secrets[id] = apiKey;
		this.persistSecrets();
		const account: RegisteredAccount = {
			id,
			kind: "direct_api",
			backend,
			label,
			enabled: true,
			identity: null,
			storage: { kind: "encrypted_secret" },
			customBaseUrl,
			cachedModels: defaultModelsForBackend(backend),
			status: { state: "ready" },
			createdAtMs: ts,
			updatedAtMs: ts,
			lastVerifiedAtMs: ts,
		};
		this.accountsData.accounts.push(account);
		this.accountsData.revision += 1;
		this.persistAccounts();
		this.ensureDefaultCoordinatorIfEmpty(account);
		return { ok: true, account, error: null };
	}

	addOmp(request: AccountsAddOmpRequest): AccountMutationResponse {
		const label = request.label.trim() || "OMP";
		const ts = this.now();
		const id = `acct_${randomUUID().slice(0, 12)}`;
		const isolated = request.mode === "isolated";
		if (isolated) {
			const profileDir = path.join(this.userDataDir, "accounts", id);
			fs.mkdirSync(profileDir, { recursive: true, mode: 0o700 });
		}
		const backend: IpcAgentBackendId = { kind: "omp" };
		const account: RegisteredAccount = {
			id,
			kind: "omp",
			backend,
			label,
			enabled: true,
			identity: null,
			storage: { kind: "omp_profile", isolated },
			customBaseUrl: null,
			cachedModels: defaultModelsForBackend(backend),
			status: { state: "ready" },
			createdAtMs: ts,
			updatedAtMs: ts,
			lastVerifiedAtMs: ts,
		};
		this.accountsData.accounts.push(account);
		this.accountsData.revision += 1;
		this.persistAccounts();
		this.ensureDefaultCoordinatorIfEmpty(account);
		return { ok: true, account, error: null };
	}

	update(request: AccountsUpdateRequest): AccountMutationResponse {
		const index = this.accountsData.accounts.findIndex(account => account.id === request.id);
		if (index < 0) return { ok: false, error: "Account not found" };
		const current = this.accountsData.accounts[index];
		if (!current) return { ok: false, error: "Account not found" };
		const nextLabel = request.label !== undefined ? request.label.trim() : current.label;
		if (!nextLabel) return { ok: false, error: "Label cannot be empty" };
		const nextBaseUrl =
			request.customBaseUrl !== undefined ? request.customBaseUrl?.trim() || null : (current.customBaseUrl ?? null);
		const updated: RegisteredAccount = {
			...current,
			label: nextLabel,
			enabled: request.enabled !== undefined ? request.enabled : current.enabled,
			customBaseUrl: nextBaseUrl,
			updatedAtMs: this.now(),
		};
		this.accountsData.accounts[index] = updated;
		this.accountsData.revision += 1;
		this.persistAccounts();
		return { ok: true, account: updated, error: null };
	}

	async verify(id: string): Promise<AccountMutationResponse> {
		const index = this.accountsData.accounts.findIndex(account => account.id === id);
		if (index < 0) return { ok: false, error: "Account not found" };
		const current = this.accountsData.accounts[index];
		if (!current) return { ok: false, error: "Account not found" };
		const ts = this.now();
		const updated: RegisteredAccount = {
			...current,
			status: { state: "ready" },
			cachedModels:
				current.cachedModels.length > 0 ? current.cachedModels : defaultModelsForBackend(current.backend),
			updatedAtMs: ts,
			lastVerifiedAtMs: ts,
		};
		this.accountsData.accounts[index] = updated;
		this.accountsData.revision += 1;
		this.persistAccounts();
		return { ok: true, account: updated, error: null };
	}

	remove(id: string): AccountsRemoveResponse {
		const index = this.accountsData.accounts.findIndex(account => account.id === id);
		if (index < 0) return { ok: false, error: "Account not found" };
		this.accountsData.accounts.splice(index, 1);
		this.accountsData.revision += 1;
		this.persistAccounts();

		if (id in this.secrets) {
			delete this.secrets[id];
			this.persistSecrets();
		}

		const pruned = pruneAccountFromOrchestration(this.orchestrationData.config, id);
		this.orchestrationData.config = pruned.config;
		this.orchestrationData.revision += 1;
		this.persistOrchestration();
		return { ok: true, clearedRoles: pruned.clearedRoles, error: null };
	}

	getOrchestration(): OrchestrationGetResponse {
		return {
			config: structuredClone(this.orchestrationData.config),
			revision: this.orchestrationData.revision,
		};
	}

	updateOrchestration(config: OrchestrationConfig): OrchestrationUpdateResponse {
		this.orchestrationData = {
			version: 1,
			revision: this.orchestrationData.revision + 1,
			config: structuredClone(config),
		};
		this.persistOrchestration();
		return {
			ok: true,
			config: structuredClone(this.orchestrationData.config),
			revision: this.orchestrationData.revision,
			error: null,
		};
	}

	private ensureDefaultCoordinatorIfEmpty(account: RegisteredAccount): void {
		if (this.orchestrationData.config.defaultCoordinator || !account.enabled) return;
		const firstModel = account.cachedModels[0];
		if (!firstModel) return;
		this.orchestrationData.config.defaultCoordinator = {
			accountId: account.id,
			modelId: firstModel.id,
			subProvider: firstModel.subProvider ?? null,
		};
		this.orchestrationData.revision += 1;
		this.persistOrchestration();
	}

	/** Exposed for diagnostics/tests only; returns whether a secret exists without leaking its value. */
	hasSecret(id: string): boolean {
		return typeof this.secrets[id] === "string" && this.secrets[id].length > 0;
	}

	/** Group count helper for backend key lookups. */
	accountCountForBackend(backend: IpcAgentBackendId): number {
		const key = ipcBackendKey(backend);
		return this.accountsData.accounts.filter(account => ipcBackendKey(account.backend) === key).length;
	}
}
