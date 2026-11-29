/**
 * Main-process Account-First 1:N multi-account & orchestration store.
 *
 * Hard invariants:
 * - Fresh install starts with 0 registered accounts (NEVER auto-registers host CLIs,
 *   OMP, or ambient env-var API keys).
 * - Upgrade-only migration runs ONLY when `accounts.json` does not yet exist AND
 *   prior Momo state exists (explicit `defaultAgentBackend`, `firstRunComplete === true`,
 *   or prior Momo version/session history). If an existing `accounts.json` is corrupt,
 *   NEVER overwrite or migrate it — quarantine a backup copy and surface `loadError`.
 * - Raw API keys are encrypted via OS keystore (`SecretFiles` / `SecretBox` over
 *   Electron `safeStorage`) and NEVER stored in plaintext or returned over IPC.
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
	AccountStatus,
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
	type OrchestrationRoleKey,
	type OrchestrationUpdateResponse,
	pruneAccountFromOrchestration,
} from "../shared/orchestration";
import { systemOmp } from "./omp-runtime";
import { type SecretBox, SecretFiles } from "./secret-files";

const ACCOUNTS_FILE = "accounts.json";
const ACCOUNT_SECRETS_DIR = "account-secrets";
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

type JsonLoadResult<T> = { state: "missing" } | { state: "ok"; data: T } | { state: "corrupt"; error: string };

interface ActiveCliLogin {
	loginId: string;
	accountId: string;
	backend: IpcAgentBackendId;
	label: string;
	managedDir: string;
}

/** Fully resolved runtime selection binding a registered account, backend, model, and isolated env. */
export interface ResolvedAccountSelection {
	accountId: string;
	backend: IpcAgentBackendId;
	modelId: string;
	subProvider: string | null;
	provider: string;
	/** Model spec forwarded to sidecar/runtime (`provider/modelId` when provider is distinct, else `modelId`). */
	modelSpec: string;
	/** Isolated per-account environment variables (never leaked over IPC). */
	env: Record<string, string>;
}

export interface CliLoginStartInput {
	loginId: string;
	accountId: string;
	backend: IpcAgentBackendId;
	label: string;
	managedDir: string;
}

export interface CliLoginStartOutcome {
	authUrl?: string | null;
	completed?: boolean;
	error?: string | null;
}

export interface AccountsStoreOptions {
	userDataDir: string;
	/** OS keystore encryption box (`safeStorage` in app, deterministic mock in unit tests). */
	secretBox?: SecretBox;
	/** Optional read-only view of legacy prefs for upgrade-only migration. */
	legacyPrefs?: () => Record<string, unknown>;
	/** True when prior Momo session/layout history exists on disk (v0.1.0 default-OMP upgrade detection). */
	hasPriorMomoHistory?: () => boolean;
	/** Optional host probe override (tests). */
	probeHostFn?: () => Promise<AccountsProbeHostResponse>;
	/** Optional isolated CLI login flow starter (tests / interactive OAuth runner). */
	cliLoginStarter?: (input: CliLoginStartInput) => Promise<CliLoginStartOutcome>;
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

function loadJsonChecked<T>(filePath: string, validate: (raw: unknown) => raw is T): JsonLoadResult<T> {
	if (!fs.existsSync(filePath)) return { state: "missing" };
	let rawText: string;
	try {
		rawText = fs.readFileSync(filePath, "utf8");
	} catch (err) {
		return { state: "corrupt", error: err instanceof Error ? err.message : String(err) };
	}
	let parsed: unknown;
	try {
		parsed = JSON.parse(rawText);
	} catch (err) {
		return { state: "corrupt", error: err instanceof Error ? err.message : "Invalid JSON" };
	}
	if (!validate(parsed)) {
		return { state: "corrupt", error: "Malformed accounts registry schema" };
	}
	return { state: "ok", data: parsed };
}

function isValidAccountRecord(value: unknown): value is RegisteredAccount {
	if (typeof value !== "object" || value === null) return false;
	const rec = value as Record<string, unknown>;
	return (
		typeof rec.id === "string" &&
		isSafeSegment(rec.id) &&
		typeof rec.label === "string" &&
		typeof rec.enabled === "boolean" &&
		parseIpcAgentBackendId(rec.backend) !== undefined &&
		Array.isArray(rec.cachedModels)
	);
}

function isValidAccountsFile(raw: unknown): raw is AccountsFileData {
	if (typeof raw !== "object" || raw === null) return false;
	const rec = raw as Record<string, unknown>;
	return Array.isArray(rec.accounts) && rec.accounts.every(isValidAccountRecord);
}

function isValidOrchestrationFile(raw: unknown): raw is OrchestrationFileData {
	if (typeof raw !== "object" || raw === null) return false;
	const rec = raw as Record<string, unknown>;
	if (typeof rec.config !== "object" || rec.config === null) return false;
	const cfg = rec.config as Record<string, unknown>;
	return typeof cfg.fallback === "object" && cfg.fallback !== null;
}

function writeJsonAtomic(filePath: string, data: unknown, mode?: number): void {
	const dir = path.dirname(filePath);
	fs.mkdirSync(dir, { recursive: true });
	const tmp = `${filePath}.${randomUUID()}.tmp`;
	fs.writeFileSync(tmp, `${JSON.stringify(data, null, 2)}\n`, { encoding: "utf8", mode });
	fs.renameSync(tmp, filePath);
}

function quarantineCorruptFile(filePath: string, ts: number): void {
	try {
		const backup = `${filePath}.corrupt.${ts}`;
		if (!fs.existsSync(backup)) {
			fs.copyFileSync(filePath, backup);
		}
	} catch {
		// Best-effort quarantine copy; never clobber the original file.
	}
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

/** Check whether an isolated per-account CLI directory contains actual auth credentials. */
function hasIsolatedCliCredentials(backend: IpcAgentBackendId, managedDir: string): boolean {
	if (backend.kind !== "provider_cli") return false;
	if (!pathExists(managedDir)) return false;
	if (backend.provider === "claude_code") {
		return (
			pathExists(path.join(managedDir, ".credentials.json")) ||
			pathExists(path.join(managedDir, "credentials.json")) ||
			pathExists(path.join(managedDir, ".claude.json"))
		);
	}
	if (backend.provider === "codex") {
		return pathExists(path.join(managedDir, "auth.json")) || pathExists(path.join(managedDir, "credentials.json"));
	}
	if (backend.provider === "antigravity") {
		return (
			pathExists(path.join(managedDir, "credentials.json")) ||
			pathExists(path.join(managedDir, "auth.json")) ||
			pathExists(path.join(managedDir, "session.json"))
		);
	}
	return false;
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

function directApiKeyEnvName(provider: Extract<IpcAgentBackendId, { kind: "direct_api" }>["provider"]): string {
	switch (provider) {
		case "anthropic":
			return "ANTHROPIC_API_KEY";
		case "open_ai":
			return "OPENAI_API_KEY";
		case "google":
			return "GEMINI_API_KEY";
		case "open_router":
			return "OPENROUTER_API_KEY";
		case "open_ai_compatible":
			return "OPENAI_API_KEY";
	}
}

export class AccountsStore {
	private readonly userDataDir: string;
	private readonly accountsPath: string;
	private readonly orchestrationPath: string;
	private readonly probeHostFn: () => Promise<AccountsProbeHostResponse>;
	private readonly cliLoginStarter?: (input: CliLoginStartInput) => Promise<CliLoginStartOutcome>;
	private readonly secretFiles: SecretFiles | null;
	private readonly now: () => number;

	private accountsData: AccountsFileData;
	private orchestrationData: OrchestrationFileData;
	private readonly activeLogins = new Map<string, ActiveCliLogin>();
	/** Non-null when an existing `accounts.json` was corrupt on startup (file preserved & quarantined, never overwritten). */
	readonly loadError: string | null;

	constructor(options: AccountsStoreOptions) {
		this.userDataDir = options.userDataDir;
		this.accountsPath = path.join(options.userDataDir, ACCOUNTS_FILE);
		this.orchestrationPath = path.join(options.userDataDir, ORCHESTRATION_FILE);
		this.probeHostFn = options.probeHostFn ?? defaultProbeHost;
		this.cliLoginStarter = options.cliLoginStarter;
		this.now = options.now ?? (() => Date.now());
		this.secretFiles = options.secretBox
			? new SecretFiles({
					dir: path.join(options.userDataDir, ACCOUNT_SECRETS_DIR),
					box: options.secretBox,
					ids: () => this.accountsData.accounts.filter(a => a.kind === "direct_api").map(a => a.id),
				})
			: null;

		// Migrate and unconditionally scrub any legacy plaintext `account-secrets.json` if present.
		const legacyPlaintextSecretsPath = path.join(options.userDataDir, "account-secrets.json");
		if (fs.existsSync(legacyPlaintextSecretsPath)) {
			try {
				const raw = JSON.parse(fs.readFileSync(legacyPlaintextSecretsPath, "utf8")) as unknown;
				if (this.secretFiles && typeof raw === "object" && raw !== null && !Array.isArray(raw)) {
					for (const [id, secret] of Object.entries(raw as Record<string, unknown>)) {
						if (
							isSafeSegment(id) &&
							typeof secret === "string" &&
							secret.trim().length > 0 &&
							!this.secretFiles.has(id)
						) {
							try {
								this.secretFiles.save(id, secret.trim());
							} catch {
								// If encryption is unavailable, still scrub plaintext below rather than leaving keys unencrypted.
							}
						}
					}
				}
			} catch {
				// Ignore corrupt legacy plaintext file; still remove it below.
			}
			try {
				fs.rmSync(legacyPlaintextSecretsPath, { force: true });
			} catch {
				// Best-effort scrub.
			}
		}

		const loadedAccounts = loadJsonChecked(this.accountsPath, isValidAccountsFile);
		const loadedOrchestration = loadJsonChecked(this.orchestrationPath, isValidOrchestrationFile);

		if (loadedAccounts.state === "ok") {
			this.loadError = null;
			this.accountsData = {
				version: 1,
				revision: typeof loadedAccounts.data.revision === "number" ? loadedAccounts.data.revision : 1,
				accounts: loadedAccounts.data.accounts,
			};
		} else if (loadedAccounts.state === "corrupt") {
			// NEVER overwrite or migrate a corrupt accounts.json! Quarantine a backup copy and surface the error.
			quarantineCorruptFile(this.accountsPath, this.now());
			this.loadError = `accounts.json is corrupt and was preserved without migration: ${loadedAccounts.error}`;
			this.accountsData = { version: 1, revision: 1, accounts: [] };
		} else {
			this.loadError = null;
			// Fresh install vs upgrade-only migration:
			// ONLY migrate when prior Momo state exists (`defaultAgentBackend`, `firstRunComplete === true`,
			// prior version/sidebar projects, or prior session history). Fresh installs ALWAYS start at 0 accounts!
			this.accountsData = this.buildInitialAccounts(
				options.legacyPrefs?.(),
				options.hasPriorMomoHistory?.() === true,
			);
			this.persistAccounts();
		}

		if (loadedOrchestration.state === "ok") {
			this.orchestrationData = {
				version: 1,
				revision: typeof loadedOrchestration.data.revision === "number" ? loadedOrchestration.data.revision : 1,
				config: loadedOrchestration.data.config,
			};
		} else if (loadedOrchestration.state === "corrupt") {
			quarantineCorruptFile(this.orchestrationPath, this.now());
			this.orchestrationData = {
				version: 1,
				revision: 1,
				config: emptyOrchestrationConfig(),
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

	private buildInitialAccounts(legacyPrefs?: Record<string, unknown>, hasPriorHistory = false): AccountsFileData {
		const explicitBackend = parseIpcAgentBackendId(legacyPrefs?.[DEFAULT_AGENT_BACKEND_PREF]);
		const upgraded = hasPriorPrefsMarkers(legacyPrefs) || hasPriorHistory;
		if (!explicitBackend && !upgraded) {
			// Strict clean-slate invariant: 0 accounts on fresh install.
			return { version: 1, revision: 1, accounts: [] };
		}
		// Existing v0.1.0 users without an explicit `defaultAgentBackend` used stock OMP by default.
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

	private managedDirFor(accountId: string): string {
		return path.join(this.userDataDir, "accounts", accountId);
	}

	private persistAccounts(): void {
		writeJsonAtomic(this.accountsPath, this.accountsData);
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

	/** Isolated environment overrides for spawning a runtime bound to `account`. Never sent over IPC. */
	runtimeEnvForAccount(account: RegisteredAccount): Record<string, string> {
		const env: Record<string, string> = {
			MOMO_ACCOUNT_ID: account.id,
		};
		if (account.kind === "provider_cli" && account.storage.kind === "managed_cli_home" && account.storage.isolated) {
			const dir = this.managedDirFor(account.id);
			if (account.backend.kind === "provider_cli") {
				if (account.backend.provider === "claude_code") env.CLAUDE_CONFIG_DIR = dir;
				else if (account.backend.provider === "codex") env.CODEX_HOME = dir;
				else if (account.backend.provider === "antigravity") env.ANTIGRAVITY_HOME = dir;
			}
		} else if (account.kind === "omp" && account.storage.kind === "omp_profile" && account.storage.isolated) {
			const dir = this.managedDirFor(account.id);
			env.PI_CODING_AGENT_DIR = dir;
			env.OMP_CONFIG_DIR = dir;
		} else if (account.kind === "direct_api" && account.backend.kind === "direct_api") {
			const secret = this.readSecret(account.id);
			if (secret) {
				env[directApiKeyEnvName(account.backend.provider)] = secret;
			}
			if (account.customBaseUrl) {
				if (account.backend.provider === "anthropic") env.ANTHROPIC_BASE_URL = account.customBaseUrl;
				else if (account.backend.provider === "open_ai" || account.backend.provider === "open_ai_compatible") {
					env.OPENAI_BASE_URL = account.customBaseUrl;
				}
			}
		}
		return env;
	}

	/** Resolve a full `(accountId, backend, modelId, subProvider, provider, env)` runtime selection for an enabled account. */
	resolveAccountSelection(ref: {
		accountId: string;
		modelId?: string;
		subProvider?: string | null;
	}): ResolvedAccountSelection | undefined {
		const account = this.accountsData.accounts.find(item => item.id === ref.accountId && item.enabled);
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
			env: this.runtimeEnvForAccount(account),
		};
	}

	/** Resolved Coordinator default selection for new local tabs (`orchestration.defaultCoordinator` or first enabled account). */
	defaultCoordinatorSelection(): ResolvedAccountSelection | undefined {
		const coordRef = this.orchestrationData.config.defaultCoordinator;
		if (coordRef) {
			const resolved = this.resolveAccountSelection(coordRef);
			if (resolved) return resolved;
		}
		const first = this.accountsData.accounts.find(account => account.enabled);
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

	/** Resolve the runtime account+model for an orchestration role (`worker`/`review` inherit `defaultCoordinator` when unset). */
	resolveRoleSelection(role: OrchestrationRoleKey): ResolvedAccountSelection | undefined {
		const explicit = this.orchestrationData.config[role];
		if (explicit) {
			const resolved = this.resolveAccountSelection(explicit);
			if (resolved) return resolved;
		}
		if (role === "worker" || role === "review" || role === "defaultCoordinator") {
			return this.defaultCoordinatorSelection();
		}
		return undefined;
	}

	/** Resolve ordered enabled failover candidates for `role` (or default chain) when automatic failover is enabled. */
	resolveFallbackChain(role?: OrchestrationRoleKey): ResolvedAccountSelection[] {
		const { fallback } = this.orchestrationData.config;
		if (!fallback.enabled) return [];
		const roleChain = role ? fallback.roleChains[role] : undefined;
		const refs = roleChain && roleChain.length > 0 ? roleChain : fallback.defaultChain;
		const resolved: ResolvedAccountSelection[] = [];
		for (const ref of refs) {
			const item = this.resolveAccountSelection(ref);
			if (item) resolved.push(item);
		}
		return resolved;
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
		if (this.loadError) {
			return { loginId: "", account: null, authUrl: null, status: "error", error: this.loadError };
		}
		const backend = parseIpcAgentBackendId(request.backend);
		if (backend?.kind !== "provider_cli") {
			return { loginId: "", account: null, authUrl: null, status: "error", error: "Invalid CLI backend" };
		}
		const label = request.label.trim() || ipcBackendDisplayName(backend);
		const loginId = `login_${randomUUID().slice(0, 12)}`;
		const id = `acct_${randomUUID().slice(0, 12)}`;
		if (!isSafeSegment(id)) {
			return { loginId, account: null, authUrl: null, status: "error", error: "Unsafe account identifier" };
		}

		const probe = await this.probeHostFn();
		const cliProbe = probe.clis.find(item => ipcBackendsEqual(item.backend, backend));
		if (!cliProbe?.installed) {
			return {
				loginId,
				account: null,
				authUrl: null,
				status: "error",
				error: `${ipcBackendDisplayName(backend)} CLI is not installed on this computer`,
			};
		}

		if (request.mode === "import_host") {
			if (!cliProbe.hasExistingHostLogin) {
				return {
					loginId,
					account: null,
					authUrl: null,
					status: "error",
					error: `No existing ${ipcBackendDisplayName(backend)} host login was found`,
				};
			}
			const account = this.registerCliAccount({ id, backend, label, isolated: false, status: { state: "ready" } });
			return { loginId, account, authUrl: null, status: "completed", error: null };
		}

		// Isolated fresh login: create managed directory, never fabricate completed/ready from an empty directory!
		const managedDir = this.managedDirFor(id);
		fs.mkdirSync(managedDir, { recursive: true, mode: 0o700 });

		let authUrl: string | null = null;
		let starterCompleted = false;
		if (this.cliLoginStarter) {
			try {
				const outcome = await this.cliLoginStarter({ loginId, accountId: id, backend, label, managedDir });
				if (outcome.error) {
					fs.rmSync(managedDir, { recursive: true, force: true });
					return { loginId, account: null, authUrl: null, status: "error", error: outcome.error };
				}
				authUrl = outcome.authUrl ?? null;
				starterCompleted = outcome.completed === true;
			} catch (err) {
				fs.rmSync(managedDir, { recursive: true, force: true });
				return {
					loginId,
					account: null,
					authUrl: null,
					status: "error",
					error: err instanceof Error ? err.message : String(err),
				};
			}
		}

		if (starterCompleted || hasIsolatedCliCredentials(backend, managedDir)) {
			const account = this.registerCliAccount({ id, backend, label, isolated: true, status: { state: "ready" } });
			return { loginId, account, authUrl, status: "completed", error: null };
		}

		this.activeLogins.set(loginId, { loginId, accountId: id, backend, label, managedDir });
		return { loginId, account: null, authUrl, status: "pending", error: null };
	}

	/** Complete a pending isolated CLI login once authentication finishes (used by auth runner / tests). */
	completeCliLogin(loginId: string): AccountMutationResponse {
		const pending = this.activeLogins.get(loginId);
		if (!pending) return { ok: false, error: "Pending login not found" };
		this.activeLogins.delete(loginId);
		const ready = hasIsolatedCliCredentials(pending.backend, pending.managedDir);
		const account = this.registerCliAccount({
			id: pending.accountId,
			backend: pending.backend,
			label: pending.label,
			isolated: true,
			status: ready ? { state: "ready" } : { state: "needs_auth" },
		});
		return { ok: true, account, error: null };
	}

	private registerCliAccount(input: {
		id: string;
		backend: IpcAgentBackendId;
		label: string;
		isolated: boolean;
		status: AccountStatus;
	}): RegisteredAccount {
		const ts = this.now();
		const account: RegisteredAccount = {
			id: input.id,
			kind: "provider_cli",
			backend: input.backend,
			label: input.label,
			enabled: true,
			identity: null,
			storage: { kind: "managed_cli_home", isolated: input.isolated },
			customBaseUrl: null,
			cachedModels: defaultModelsForBackend(input.backend),
			status: input.status,
			createdAtMs: ts,
			updatedAtMs: ts,
			lastVerifiedAtMs: input.status.state === "ready" ? ts : null,
		};
		this.accountsData.accounts.push(account);
		this.accountsData.revision += 1;
		this.persistAccounts();
		this.ensureDefaultCoordinatorIfEmpty(account);
		return account;
	}

	addCliCancel(loginId: string): AccountsAddCliCancelResponse {
		const pending = this.activeLogins.get(loginId);
		if (!pending) return { ok: false };
		this.activeLogins.delete(loginId);
		try {
			fs.rmSync(pending.managedDir, { recursive: true, force: true });
		} catch {
			// Best-effort cleanup of abandoned empty login dir.
		}
		return { ok: true };
	}

	addApi(request: AccountsAddApiRequest): AccountMutationResponse {
		if (this.loadError) {
			return { ok: false, error: this.loadError };
		}
		const backend = parseIpcAgentBackendId(request.backend);
		if (backend?.kind !== "direct_api") {
			return { ok: false, error: "Invalid Direct API backend" };
		}
		const apiKey = request.apiKey.trim();
		if (!apiKey) {
			return { ok: false, error: "API key is required" };
		}
		if (!this.secretFiles) {
			return { ok: false, error: "Encrypted credential storage is unavailable on this computer" };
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
		try {
			this.secretFiles.save(id, apiKey);
		} catch (err) {
			return {
				ok: false,
				error: err instanceof Error ? err.message : "Encrypted credential storage failed",
			};
		}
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
		if (this.loadError) {
			return { ok: false, error: this.loadError };
		}
		const label = request.label.trim() || "OMP";
		const ts = this.now();
		const id = `acct_${randomUUID().slice(0, 12)}`;
		const isolated = request.mode === "isolated";
		if (isolated) {
			fs.mkdirSync(this.managedDirFor(id), { recursive: true, mode: 0o700 });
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
		if (this.loadError) {
			return { ok: false, error: this.loadError };
		}
		const index = this.accountsData.accounts.findIndex(account => account.id === request.id);
		if (index < 0) return { ok: false, error: "Account not found" };
		const current = this.accountsData.accounts[index];
		if (!current) return { ok: false, error: "Account not found" };
		const nextLabel = request.label !== undefined ? request.label.trim() : current.label;
		if (!nextLabel) return { ok: false, error: "Label cannot be empty" };
		const nextBaseUrl =
			request.customBaseUrl !== undefined ? request.customBaseUrl?.trim() || null : (current.customBaseUrl ?? null);
		const nextEnabled = request.enabled !== undefined ? request.enabled : current.enabled;
		const updated: RegisteredAccount = {
			...current,
			label: nextLabel,
			enabled: nextEnabled,
			customBaseUrl: nextBaseUrl,
			updatedAtMs: this.now(),
		};
		this.accountsData.accounts[index] = updated;
		this.accountsData.revision += 1;
		this.persistAccounts();

		// When disabling an account, prune dangling orchestration references and re-seat defaultCoordinator if needed.
		if (current.enabled && !nextEnabled) {
			const pruned = pruneAccountFromOrchestration(this.orchestrationData.config, updated.id);
			const nextConfig = pruned.config;
			if (!nextConfig.defaultCoordinator) {
				const fallbackAcct = this.accountsData.accounts.find(item => item.enabled);
				const fallbackModel = fallbackAcct?.cachedModels[0];
				if (fallbackAcct && fallbackModel) {
					nextConfig.defaultCoordinator = {
						accountId: fallbackAcct.id,
						modelId: fallbackModel.id,
						subProvider: fallbackModel.subProvider ?? null,
					};
				}
			}
			this.orchestrationData = {
				version: 1,
				revision: this.orchestrationData.revision + 1,
				config: nextConfig,
			};
			this.persistOrchestration();
		} else if (!current.enabled && nextEnabled) {
			this.ensureDefaultCoordinatorIfEmpty(updated);
		}
		return { ok: true, account: updated, error: null };
	}

	async verify(id: string): Promise<AccountMutationResponse> {
		if (this.loadError) {
			return { ok: false, error: this.loadError };
		}
		const index = this.accountsData.accounts.findIndex(account => account.id === id);
		if (index < 0) return { ok: false, error: "Account not found" };
		const current = this.accountsData.accounts[index];
		if (!current) return { ok: false, error: "Account not found" };

		const probe = await this.probeHostFn();
		// Re-locate by id after await so concurrent remove/reorder never writes to a stale index or resurrects a deleted account.
		const freshIndex = this.accountsData.accounts.findIndex(account => account.id === id);
		if (freshIndex < 0) return { ok: false, error: "Account not found" };
		const latest = this.accountsData.accounts[freshIndex];
		if (!latest) return { ok: false, error: "Account not found" };

		let nextStatus: AccountStatus;
		if (latest.kind === "provider_cli") {
			const cliProbe = probe.clis.find(item => ipcBackendsEqual(item.backend, latest.backend));
			if (!cliProbe?.installed) {
				nextStatus = { state: "binary_missing" };
			} else if (latest.storage.kind === "managed_cli_home" && latest.storage.isolated) {
				nextStatus = hasIsolatedCliCredentials(latest.backend, this.managedDirFor(latest.id))
					? { state: "ready" }
					: { state: "needs_auth" };
			} else {
				nextStatus = cliProbe.hasExistingHostLogin ? { state: "ready" } : { state: "needs_auth" };
			}
		} else if (latest.kind === "direct_api") {
			nextStatus = this.hasSecret(latest.id) ? { state: "ready" } : { state: "needs_auth" };
		} else {
			nextStatus = probe.ompInstalled ? { state: "ready" } : { state: "binary_missing" };
		}

		const ts = this.now();
		const updated: RegisteredAccount = {
			...latest,
			status: nextStatus,
			cachedModels: latest.cachedModels.length > 0 ? latest.cachedModels : defaultModelsForBackend(latest.backend),
			updatedAtMs: ts,
			lastVerifiedAtMs: ts,
		};
		this.accountsData.accounts[freshIndex] = updated;
		this.accountsData.revision += 1;
		this.persistAccounts();
		return { ok: true, account: updated, error: null };
	}

	remove(id: string): AccountsRemoveResponse {
		if (this.loadError) {
			return { ok: false, error: this.loadError };
		}
		const index = this.accountsData.accounts.findIndex(account => account.id === id);
		if (index < 0) return { ok: false, error: "Account not found" };
		const removed = this.accountsData.accounts[index];
		this.accountsData.accounts.splice(index, 1);
		this.accountsData.revision += 1;
		this.persistAccounts();

		this.secretFiles?.remove(id);
		if (removed && removed.storage.kind !== "encrypted_secret" && removed.storage.isolated) {
			try {
				fs.rmSync(this.managedDirFor(id), { recursive: true, force: true });
			} catch {
				// Best-effort cleanup of isolated directory.
			}
		}

		const pruned = pruneAccountFromOrchestration(this.orchestrationData.config, id);
		const nextConfig = pruned.config;
		if (!nextConfig.defaultCoordinator) {
			const fallbackAcct = this.accountsData.accounts.find(item => item.enabled);
			const fallbackModel = fallbackAcct?.cachedModels[0];
			if (fallbackAcct && fallbackModel) {
				nextConfig.defaultCoordinator = {
					accountId: fallbackAcct.id,
					modelId: fallbackModel.id,
					subProvider: fallbackModel.subProvider ?? null,
				};
			}
		}
		this.orchestrationData.config = nextConfig;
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
		if (this.loadError) {
			return { ok: false, error: this.loadError };
		}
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

	/** Internal Main-process secret read (never exposed over IPC). */
	private readSecret(id: string): string | null {
		if (!this.secretFiles?.has(id)) return null;
		try {
			return this.secretFiles.read(id);
		} catch {
			return null;
		}
	}

	/** Exposed for diagnostics/tests only; returns whether an encrypted secret exists without leaking its value. */
	hasSecret(id: string): boolean {
		return this.secretFiles?.has(id) ?? false;
	}

	/** Group count helper for backend key lookups. */
	accountCountForBackend(backend: IpcAgentBackendId): number {
		const key = ipcBackendKey(backend);
		return this.accountsData.accounts.filter(account => ipcBackendKey(account.backend) === key).length;
	}
}
