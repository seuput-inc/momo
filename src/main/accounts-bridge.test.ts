import * as fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ACCOUNTS_CHANGED, ORCHESTRATION_CHANGED } from "../shared/account-channels";
import type { RegisteredAccount } from "../shared/accounts";
import { DEFAULT_AGENT_BACKEND_PREF } from "../shared/agent-backend-channels";
import { emptyOrchestrationConfig, type OrchestrationConfig, withRoleModels } from "../shared/orchestration";
import {
	ACCOUNTS_INITIALIZED_PREF,
	AccountsCoreBridge,
	type CoreAccountsClient,
	classifyFallbackTrigger,
	isAuthExpiredError,
} from "./accounts-bridge";
import { CoreProcess } from "./core/process";
import { nativeBinPath } from "./native-bin";
import { applyTabAccountSelection, runTabSelectionSerialized, type TabSelectionPool } from "./tab-account-selection";
import { IPC_POLICY } from "./web/ipc-policy";

const tempDirs: string[] = [];

function makeTempDir(): string {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-accounts-bridge-"));
	tempDirs.push(dir);
	return dir;
}

afterEach(() => {
	for (const dir of tempDirs.splice(0)) {
		fs.rmSync(dir, { recursive: true, force: true });
	}
});

function makeFakeCore(initial?: {
	accounts?: RegisteredAccount[];
	accountsRev?: number;
	orchestration?: OrchestrationConfig;
	orchestrationRev?: number;
	accountsError?: string | null;
}) {
	const listeners = new Map<string, Set<(data: Record<string, unknown>) => void>>();
	const calls: Array<{ method: string; params?: Record<string, unknown> }> = [];
	const state = {
		accounts: initial?.accounts ?? [],
		accountsRev: initial?.accountsRev ?? 0,
		orchestration: initial?.orchestration ?? emptyOrchestrationConfig(),
		orchestrationRev: initial?.orchestrationRev ?? 0,
		accountsError: initial?.accountsError ?? null,
	};

	const client: CoreAccountsClient = {
		call: async <T = unknown>(method: string, params?: Record<string, unknown>) => {
			calls.push({ method, params });
			if (method === "accounts.subscribe") {
				return {
					result: {
						accounts: { accounts: state.accounts, revision: state.accountsRev },
						orchestration: { config: state.orchestration, revision: state.orchestrationRev },
						accountsError: state.accountsError,
						orchestrationError: null,
					} as T,
				};
			}
			if (method === "accounts.addOmp") {
				const acct: RegisteredAccount = {
					id: "acc_migrated_omp",
					kind: "omp",
					backend: { kind: "omp" },
					label: String(params?.label ?? "OMP"),
					enabled: true,
					identity: null,
					storage: { kind: "omp_profile", isolated: false },
					customBaseUrl: null,
					cachedModels: [
						{
							id: "claude-sonnet-4-6",
							name: "Claude Sonnet 4.6",
							provider: "omp",
							subProvider: "anthropic",
							reasoning: true,
							contextWindow: 200_000,
						},
					],
					status: { state: "ready" },
					createdAtMs: 1,
					updatedAtMs: 1,
					lastVerifiedAtMs: 1,
				};
				state.accounts = [acct];
				state.accountsRev += 1;
				return { result: { ok: true, account: acct } as T };
			}
			if (method === "accounts.addCliStart") {
				const acct: RegisteredAccount = {
					id: "acc_migrated_codex",
					kind: "provider_cli",
					backend: { kind: "provider_cli", provider: "codex" },
					label: String(params?.label ?? "Codex CLI"),
					enabled: true,
					identity: null,
					storage: { kind: "managed_cli_home", isolated: true },
					customBaseUrl: null,
					cachedModels: [
						{
							id: "gpt-5.4",
							name: "GPT-5.4",
							provider: "openai",
							reasoning: true,
							contextWindow: 200_000,
						},
					],
					status: { state: "ready" },
					createdAtMs: 1,
					updatedAtMs: 1,
					lastVerifiedAtMs: 1,
				};
				state.accounts = [acct];
				state.accountsRev += 1;
				return {
					result: { loginId: "login_1", account: acct, authUrl: null, status: "completed", error: null } as T,
				};
			}
			if (method === "orchestration.update") {
				state.orchestration = (params?.config as OrchestrationConfig) ?? state.orchestration;
				state.orchestrationRev += 1;
				return { result: { ok: true, config: state.orchestration, revision: state.orchestrationRev } as T };
			}
			return { result: null as T };
		},
		on: (event, listener) => {
			let set = listeners.get(event);
			if (!set) {
				set = new Set();
				listeners.set(event, set);
			}
			set.add(listener);
			return () => {
				set?.delete(listener);
			};
		},
	};

	const emit = (event: string, data: Record<string, unknown>) => {
		for (const listener of listeners.get(event) ?? []) listener(data);
	};

	return { client, calls, emit, state };
}

function sampleAccount(
	id: string,
	backend: RegisteredAccount["backend"],
	opts?: { enabled?: boolean; modelId?: string; subProvider?: string | null },
): RegisteredAccount {
	return {
		id,
		kind: backend.kind,
		backend,
		label: id,
		enabled: opts?.enabled ?? true,
		identity: null,
		storage:
			backend.kind === "direct_api"
				? { kind: "encrypted_secret" }
				: backend.kind === "omp"
					? { kind: "omp_profile", isolated: true }
					: { kind: "managed_cli_home", isolated: true },
		customBaseUrl: null,
		cachedModels: [
			{
				id: opts?.modelId ?? "claude-sonnet-4-6",
				name: opts?.modelId ?? "Claude Sonnet 4.6",
				provider: backend.kind === "omp" ? "omp" : backend.provider,
				subProvider: opts?.subProvider ?? null,
				reasoning: true,
				contextWindow: 200_000,
			},
		],
		status: { state: "ready" },
		createdAtMs: 1,
		updatedAtMs: 1,
		lastVerifiedAtMs: 1,
	};
}

describe("AccountsCoreBridge (Rust Core single source of truth)", () => {
	it.each([
		{ kind: "provider_cli", provider: "antigravity" },
		{ kind: "provider_cli", provider: "claude_code" },
		{ kind: "provider_cli", provider: "codex" },
		{ kind: "direct_api", provider: "open_ai_compatible" },
	] as const)("uses the only registered $provider account when no coordinator was set", async backend => {
		const account = sampleAccount("only", backend, { modelId: "native-model" });
		const bridge = new AccountsCoreBridge(makeTempDir());
		try {
			await bridge.connect(makeFakeCore({ accounts: [account] }).client);
			expect(bridge.scheduleSelection(null)).toMatchObject({
				accountId: "only",
				backend,
				modelSpec: "native-model",
			});
		} finally {
			bridge.dispose();
		}
	});
	it("binds a scheduled model to its account and keeps the coordinator for ambiguous and custom models", async () => {
		const personal = sampleAccount("personal", { kind: "provider_cli", provider: "codex" }, { modelId: "shared" });
		const work = sampleAccount("work", personal.backend, { modelId: "shared" });
		const omp = sampleAccount(
			"omp_profile",
			{ kind: "omp" },
			{ modelId: "anthropic/claude", subProvider: "openrouter" },
		);
		const bridge = new AccountsCoreBridge(makeTempDir());
		try {
			expect(() => bridge.scheduleSelection(null)).toThrow("Settings › Accounts");
			await bridge.connect(
				makeFakeCore({
					accounts: [personal, omp, work],
					orchestration: {
						...emptyOrchestrationConfig(),
						defaultCoordinator: { accountId: "work", modelId: "shared", effort: "low" },
					},
				}).client,
			);
			expect(bridge.scheduleSelection(null)).toMatchObject({
				accountId: "work",
				modelSpec: "shared",
				effort: "low",
			});
			for (const model of ["shared", "backend:codex:shared", "custom"])
				expect(bridge.scheduleSelection(model).accountId).toBe("work");
			expect(bridge.scheduleSelection("backend:codex:")).toEqual(bridge.scheduleSelection(null));
			expect(bridge.scheduleSelection("account:personal:shared").accountId).toBe("personal");
			expect(bridge.scheduleSelection("openrouter/anthropic/claude")).toMatchObject({
				accountId: "omp_profile",
				modelSpec: "openrouter/anthropic/claude",
			});
			expect(() => bridge.scheduleSelection("account:removed:model")).toThrow("unavailable");
			expect(() => bridge.scheduleSelection("backend:antigravity:model")).toThrow("unavailable");
		} finally {
			bridge.dispose();
		}
	});
	it("stays at 0 accounts across fresh 1st launch, layout save, and 2nd launch with ZERO addOmp calls (P0-1 regression)", async () => {
		const dir = makeTempDir();
		const prefs: Record<string, unknown> = {};
		const fake1 = makeFakeCore();
		const bridge1 = new AccountsCoreBridge(dir);

		// 1st launch: fresh install -> initializes marker + accounts.json ([]), registers 0 accounts.
		await bridge1.connect(fake1.client, {
			userDataDir: dir,
			markInitialized: () => {
				prefs[ACCOUNTS_INITIALIZED_PREF] = true;
			},
		});
		expect(bridge1.synced).toBe(true);
		expect(bridge1.hasRegisteredAccounts()).toBe(false);
		expect(bridge1.hasEnabledAccounts()).toBe(false);
		expect(bridge1.defaultCoordinatorSelection()).toBeUndefined();
		expect(prefs[ACCOUNTS_INITIALIZED_PREF]).toBe(true);
		expect(fake1.calls.map(c => c.method)).toEqual(["accounts.subscribe", "accounts.ensureInitialized"]);

		// Simulate user closing app after 1st launch: saved layout + firstRunComplete + v0.2.0 version written!
		fs.writeFileSync(path.join(dir, "tabs.json"), JSON.stringify({ version: 1, tabs: [{ cwd: dir }] }), "utf8");
		prefs.firstRunComplete = true;
		prefs.lastSeenVersion = "0.2.0";

		// 2nd launch: MUST STILL have 0 accounts and ZERO addOmp / addCliStart calls!
		const fake2 = makeFakeCore();
		const bridge2 = new AccountsCoreBridge(dir);
		await bridge2.connect(fake2.client, {
			userDataDir: dir,
			markInitialized: () => {
				prefs[ACCOUNTS_INITIALIZED_PREF] = true;
			},
		});
		expect(bridge2.hasRegisteredAccounts()).toBe(false);
		expect(fake2.calls.some(c => c.method === "accounts.addOmp" || c.method === "accounts.addCliStart")).toBe(false);
	});

	it("#58: never registers an account on start, whatever the profile's prefs or the host ~/.omp hold", async () => {
		// The owner's machine: a profile carried over from ompdesk with `defaultAgentBackend: omp`, no
		// `lastSeenVersion` (nothing ever wrote it) and no accounts.json. The removed v0.1 migration took that for
		// an upgrade and registered an "existing host" OMP account, so every ~/.omp login showed as connected.
		const dir = makeTempDir();
		const fake = makeFakeCore();
		const bridge = new AccountsCoreBridge(dir);
		const prefs: Record<string, unknown> = { [DEFAULT_AGENT_BACKEND_PREF]: { kind: "omp" } };
		await bridge.connect(fake.client, {
			userDataDir: dir,
			markInitialized: () => {
				prefs[ACCOUNTS_INITIALIZED_PREF] = true;
			},
		});
		expect(fake.calls.map(c => c.method)).toEqual(["accounts.subscribe", "accounts.ensureInitialized"]);
		expect(bridge.hasRegisteredAccounts()).toBe(false);
		expect(bridge.defaultCoordinatorSelection()).toBeUndefined();
		expect(prefs[ACCOUNTS_INITIALIZED_PREF]).toBe(true);
	});

	it("leaves a corrupt accounts.json alone and registers nothing", async () => {
		const dir = makeTempDir();
		fs.writeFileSync(path.join(dir, "accounts.json"), "{ CORRUPT", "utf8");
		const fake = makeFakeCore({ accountsError: "corrupt accounts.json" });
		const bridge = new AccountsCoreBridge(dir);

		await bridge.connect(fake.client, {
			userDataDir: dir,
		});

		expect(bridge.accountsError).toContain("corrupt");
		expect(fake.calls.map(c => c.method)).toEqual(["accounts.subscribe"]);
	});

	it("fans out Rust Core accounts.changed / orchestration.changed events and invalidates disabled/removed accounts", async () => {
		const dir = makeTempDir();
		const a1 = sampleAccount("acc_1", { kind: "direct_api", provider: "anthropic" });
		const fake = makeFakeCore({ accounts: [a1], accountsRev: 1 });
		const bridge = new AccountsCoreBridge(dir);

		const broadcasts: Array<{ channel: string; data: unknown }> = [];
		const invalidated: Array<{ id: string; reason: string }> = [];
		bridge.setBroadcast((channel, data) => broadcasts.push({ channel, data }));
		bridge.setOnAccountInvalidated((id, reason) => invalidated.push({ id, reason }));

		await bridge.connect(fake.client);

		// Rust Core emits accounts.changed when account is disabled.
		fake.emit("accounts.changed", {
			accounts: [{ ...a1, enabled: false }],
			revision: 2,
			disabledAccountId: "acc_1",
		});

		expect(bridge.hasEnabledAccounts()).toBe(false);
		expect(invalidated).toEqual([{ id: "acc_1", reason: "disabled" }]);
		expect(broadcasts[0]?.channel).toBe(ACCOUNTS_CHANGED);

		// Rust Core emits orchestration.changed.
		fake.emit("orchestration.changed", {
			config: emptyOrchestrationConfig(),
			revision: 3,
		});
		expect(broadcasts[1]?.channel).toBe(ORCHESTRATION_CHANGED);
		expect(bridge.getOrchestration().revision).toBe(3);
	});

	it("R15: binds a tab that is not new to the coordinator's OMP account, else the first enabled OMP account", () => {
		const dir = makeTempDir();
		const claude = sampleAccount("acc_claude", { kind: "provider_cli", provider: "claude_code" });
		const ompOff = sampleAccount("acc_omp_off", { kind: "omp" }, { enabled: false });
		const omp = sampleAccount("acc_omp", { kind: "omp" });
		const bridge = new AccountsCoreBridge(dir);
		const config = (accountId: string) => ({
			defaultCoordinator: { accountId, modelId: "claude-sonnet-4-6", subProvider: null },
			worker: null,
			review: null,
			fastHelper: null,
			fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} },
		});
		bridge.applySnapshotForTest(
			{ accounts: [claude, ompOff, omp], revision: 1 },
			{ config: config("acc_claude"), revision: 1 },
		);
		expect(bridge.defaultSelectionFor({ kind: "omp" })).toMatchObject({ accountId: "acc_omp", modelSpec: "" });
		bridge.applySnapshotForTest({ accounts: [claude], revision: 2 }, { config: config("acc_claude"), revision: 2 });
		expect(bridge.defaultSelectionFor({ kind: "omp" })).toBeUndefined();
	});

	it("R16 B4: binds a saved tab with no account to the coordinator of its backend, else the first enabled one of it", () => {
		const dir = makeTempDir();
		const openAi = sampleAccount("acc_openai", { kind: "direct_api", provider: "open_ai" }, { modelId: "gpt-5" });
		const anthropicOff = sampleAccount(
			"acc_anth_off",
			{ kind: "direct_api", provider: "anthropic" },
			{ enabled: false },
		);
		const anthropic = sampleAccount("acc_anth", { kind: "direct_api", provider: "anthropic" });
		const anthropic2 = sampleAccount("acc_anth2", { kind: "direct_api", provider: "anthropic" });
		const bridge = new AccountsCoreBridge(dir);
		const config = (accountId: string) => ({
			defaultCoordinator: { accountId, modelId: "claude-sonnet-4-6", subProvider: null },
			worker: null,
			review: null,
			fastHelper: null,
			fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} },
		});
		bridge.applySnapshotForTest(
			{ accounts: [openAi, anthropicOff, anthropic, anthropic2], revision: 1 },
			{ config: config("acc_openai"), revision: 1 },
		);
		const saved = { kind: "direct_api" as const, provider: "anthropic" as const };
		expect(bridge.defaultSelectionFor(saved)).toMatchObject({
			accountId: "acc_anth",
			backend: saved,
			modelSpec: "claude-sonnet-4-6",
		});
		bridge.applySnapshotForTest(
			{ accounts: [openAi, anthropicOff, anthropic, anthropic2], revision: 2 },
			{ config: config("acc_anth2"), revision: 2 },
		);
		expect(bridge.defaultSelectionFor(saved)?.accountId).toBe("acc_anth2");
		bridge.applySnapshotForTest(
			{ accounts: [openAi, anthropicOff], revision: 3 },
			{ config: config("acc_openai"), revision: 3 },
		);
		expect(bridge.defaultSelectionFor(saved)).toBeUndefined();
	});

	it("resolves specialist orchestration roles (worker/review/fastHelper) and fallback chains cleanly", () => {
		const dir = makeTempDir();
		const coord = sampleAccount("acc_coord", { kind: "direct_api", provider: "anthropic" });
		const worker = sampleAccount(
			"acc_worker",
			{ kind: "direct_api", provider: "google" },
			{ modelId: "gemini-2.5-pro" },
		);
		const disabled = sampleAccount("acc_off", { kind: "direct_api", provider: "open_ai" }, { enabled: false });

		const bridge = new AccountsCoreBridge(dir);
		bridge.applySnapshotForTest(
			{ accounts: [coord, worker, disabled], revision: 2 },
			{
				config: {
					defaultCoordinator: { accountId: "acc_coord", modelId: "claude-sonnet-4-6", subProvider: null },
					worker: { accountId: "acc_worker", modelId: "gemini-2.5-pro", subProvider: null },
					review: null,
					fastHelper: null,
					fallback: {
						enabled: true,
						triggers: ["rate_limit", "overloaded"],
						defaultChain: [
							{ accountId: "acc_off", modelId: "gpt-5.4", subProvider: null },
							{ accountId: "acc_worker", modelId: "gemini-2.5-pro", subProvider: null },
						],
						roleChains: {
							review: [{ accountId: "acc_coord", modelId: "claude-sonnet-4-6", subProvider: null }],
						},
					},
				},
				revision: 4,
			},
		);

		expect(bridge.resolveRoleSelection("worker")?.accountId).toBe("acc_worker");
		// Unset roles inherit the selected coordinator.
		expect(bridge.resolveRoleSelection("review")?.accountId).toBe("acc_coord");
		expect(bridge.resolveRoleSelection("fastHelper")?.accountId).toBe("acc_coord");

		// Fallback skips disabled accounts and honors triggers + role chains.
		expect(bridge.resolveFallbackChain("worker", "rate_limit").map(c => c.accountId)).toEqual(["acc_worker"]);
		expect(bridge.resolveFallbackChain("review", "overloaded").map(c => c.accountId)).toEqual(["acc_coord"]);
		expect(bridge.resolveFallbackChain("worker", "auth_error")).toEqual([]);
	});

	it("routes design slots across ready pool members and inherits the live parent for an empty or omitted role", () => {
		const bridge = new AccountsCoreBridge(makeTempDir());
		const first = sampleAccount("first", { kind: "provider_cli", provider: "codex" });
		const second = sampleAccount("second", { kind: "omp" });
		const disabled = { ...first, id: "disabled", enabled: false };
		const missing = { ...first, id: "missing", status: { state: "binary_missing" as const } };
		const design = { accountId: first.id, modelId: "gpt", effort: "high" };
		const alternate = { accountId: second.id, modelId: "family/id", subProvider: "openrouter", effort: "auto" };
		bridge.applySnapshotForTest(
			{ accounts: [first, second, disabled, missing], revision: 1 },
			{
				revision: 1,
				config: {
					...emptyOrchestrationConfig(),
					design,
					defaultCoordinator: design,
					fallback: { enabled: true, triggers: ["rate_limit"], defaultChain: [], roleChains: {} },
					roleAlternates: {
						design: [{ ...design, accountId: disabled.id }, alternate, { ...design, accountId: missing.id }],
					},
				},
			},
		);
		const parent = { ...alternate, modelId: "current", effort: "medium", backend: second.backend };
		expect([0, 1, 2, 3].map(slot => bridge.workerSelection({ role: "design", slot, parent })?.modelSpec)).toEqual([
			"gpt",
			"openrouter/family/id",
			"gpt",
			"openrouter/family/id",
		]);
		expect(bridge.workerSelection({ role: "design", slot: 1, parent })?.effort).toBe("auto");
		expect(bridge.resolveFallbackChain("design", "rate_limit").map(selection => selection.accountId)).toEqual([
			first.id,
			second.id,
		]);
		expect(
			bridge.selectNextFallback({
				role: "design",
				trigger: "rate_limit",
				currentAccountId: first.id,
				currentModelId: design.modelId,
				triedKeys: new Set(),
			}),
		).toMatchObject({ accountId: second.id, effort: "auto" });
		for (const role of [undefined, "review"] as const)
			expect(bridge.workerSelection({ role, slot: 0, parent })).toMatchObject({
				accountId: second.id,
				modelSpec: "openrouter/current",
				effort: "medium",
			});
		expect(bridge.workerSelection({ slot: 0 })).toMatchObject(design);
	});

	it("spreads consecutive worker slots over a three-model worker pool and inherits the parent only while it is empty", () => {
		// The owner's pool (#103): Opus on Claude Code, GPT on Codex, Gemini on Antigravity; the parent bot chat runs on
		// Gemini. The core asks for worker slots 0, 1, 2 when an open names no model.
		const claude = sampleAccount(
			"claude",
			{ kind: "provider_cli", provider: "claude_code" },
			{ modelId: "claude-opus-5-5" },
		);
		const codex = sampleAccount("codex", { kind: "provider_cli", provider: "codex" }, { modelId: "gpt-6.2-astra" });
		const agy = sampleAccount("agy", { kind: "provider_cli", provider: "antigravity" }, { modelId: "gemini-4-neon" });
		const pool = [
			{ accountId: claude.id, modelId: "claude-opus-5-5", effort: "auto" },
			{ accountId: codex.id, modelId: "gpt-6.2-astra", effort: "auto" },
			{ accountId: agy.id, modelId: "gemini-4-neon", effort: "auto" },
		];
		const parent = { backend: agy.backend, accountId: agy.id, modelId: "gemini-4-neon", effort: "high" };
		const bridge = new AccountsCoreBridge(makeTempDir());
		const configure = (worker: typeof pool) =>
			bridge.applySnapshotForTest(
				{ accounts: [claude, codex, agy], revision: 1 },
				{ revision: 1, config: withRoleModels(emptyOrchestrationConfig(), "worker", worker) },
			);
		configure(pool);
		expect(
			[0, 1, 2, 3].map(slot => {
				const picked = bridge.workerSelection({ role: "worker", slot, parent });
				return [picked?.accountId, picked?.modelSpec, picked?.effort];
			}),
		).toEqual([
			[claude.id, "claude-opus-5-5", "auto"],
			[codex.id, "gpt-6.2-astra", "auto"],
			[agy.id, "gemini-4-neon", "auto"],
			[claude.id, "claude-opus-5-5", "auto"],
		]);
		// "Follow the current chat model": the parent's model and effort, on its own account.
		configure([]);
		for (const slot of [0, 1, 2])
			expect(bridge.workerSelection({ role: "worker", slot, parent })).toMatchObject({
				accountId: agy.id,
				modelSpec: "gemini-4-neon",
				effort: "high",
			});
	});

	it("skips an account whose sign-in expired for the coordinator, workers, roles, fallback and schedules", () => {
		const expired = {
			...sampleAccount("claude_expired", { kind: "provider_cli", provider: "claude_code" }, { modelId: "opus" }),
			status: { state: "needs_auth" as const },
		};
		const claude = sampleAccount("claude_ok", expired.backend, { modelId: "opus" });
		const codex = sampleAccount("codex", { kind: "provider_cli", provider: "codex" }, { modelId: "gpt" });
		const coordinator = { accountId: expired.id, modelId: "opus" };
		const bridge = new AccountsCoreBridge(makeTempDir());
		bridge.applySnapshotForTest(
			{ accounts: [expired, codex, claude], revision: 1 },
			{
				revision: 1,
				config: {
					...emptyOrchestrationConfig(),
					defaultCoordinator: coordinator,
					worker: coordinator,
					design: coordinator,
					fallback: {
						enabled: true,
						triggers: ["rate_limit"],
						defaultChain: [coordinator, { accountId: codex.id, modelId: "gpt" }],
						roleChains: {},
					},
					roleAlternates: { design: [{ accountId: claude.id, modelId: "opus" }] },
				},
			},
		);
		// The coordinator expired: the first signed-in default fallback candidate opens new tabs and workers.
		expect(bridge.defaultCoordinatorSelection()).toMatchObject({ accountId: codex.id, modelSpec: "gpt" });
		expect(bridge.resolveRoleSelection("worker")?.accountId).toBe(codex.id);
		// A role pool keeps only its signed-in members.
		expect([0, 1].map(slot => bridge.workerSelection({ role: "design", slot })?.accountId)).toEqual([
			claude.id,
			claude.id,
		]);
		// A parent on the expired account hands its worker to a signed-in account of the same backend.
		expect(
			bridge.workerSelection({
				slot: 0,
				parent: { backend: expired.backend, modelId: "opus", accountId: expired.id },
			})?.accountId,
		).toBe(claude.id);
		expect(bridge.resolveFallbackChain(undefined, "rate_limit").map(c => c.accountId)).toEqual([codex.id]);
		expect(
			bridge.selectNextFallback({ trigger: "rate_limit", currentAccountId: codex.id, triedKeys: new Set() }),
		).toBeUndefined();
		expect(bridge.scheduleSelection("opus").accountId).toBe(claude.id);
		expect(bridge.defaultSelectionFor(expired.backend)?.accountId).toBe(claude.id);

		// With no fallback chain, another signed-in account of the coordinator's backend keeps its model.
		bridge.applySnapshotForTest(
			{ accounts: [expired, codex, claude], revision: 2 },
			{ revision: 2, config: { ...emptyOrchestrationConfig(), defaultCoordinator: coordinator } },
		);
		expect(bridge.defaultCoordinatorSelection()).toMatchObject({ accountId: claude.id, modelSpec: "opus" });
		// Nothing else signed in: the coordinator stays, so the session says why instead of opening on nothing.
		bridge.applySnapshotForTest(
			{ accounts: [expired], revision: 3 },
			{ revision: 3, config: { ...emptyOrchestrationConfig(), defaultCoordinator: coordinator } },
		);
		expect(bridge.defaultCoordinatorSelection()?.accountId).toBe(expired.id);
	});

	it("skips expired or unusable accounts in role pools, picks the next valid model, and falls back to caller model when none are valid", () => {
		const expiredOauth = {
			...sampleAccount("acc_expired_oauth", { kind: "provider_cli", provider: "claude_code" }, { modelId: "opus" }),
			status: { state: "needs_auth" as const },
		};
		const errored = {
			...sampleAccount("acc_error", { kind: "provider_cli", provider: "codex" }, { modelId: "gpt-5.4" }),
			status: { state: "error" as const, message: "OAuth session expired" },
		};
		const missingBin = {
			...sampleAccount("acc_missing", { kind: "provider_cli", provider: "codex" }, { modelId: "gpt-5.4-mini" }),
			status: { state: "binary_missing" as const },
		};
		const validSecond = sampleAccount(
			"acc_valid_2",
			{ kind: "direct_api", provider: "open_ai" },
			{ modelId: "gpt-5.4" },
		);
		const callerAcc = sampleAccount(
			"acc_caller",
			{ kind: "provider_cli", provider: "antigravity" },
			{ modelId: "gemini-4-neon" },
		);
		const callerParent = {
			backend: callerAcc.backend,
			accountId: callerAcc.id,
			modelId: "gemini-4-neon",
			effort: "medium",
		};

		const bridge = new AccountsCoreBridge(makeTempDir());
		bridge.applySnapshotForTest(
			{ accounts: [expiredOauth, errored, missingBin, validSecond, callerAcc], revision: 1 },
			{
				revision: 1,
				config: {
					...emptyOrchestrationConfig(),
					defaultCoordinator: { accountId: callerAcc.id, modelId: "gemini-4-neon" },
					worker: { accountId: expiredOauth.id, modelId: "opus" },
					review: { accountId: errored.id, modelId: "gpt-5.4" },
					design: { accountId: missingBin.id, modelId: "gpt-5.4-mini" },
					fastHelper: { accountId: expiredOauth.id, modelId: "opus" },
					roleAlternates: {
						worker: [
							{ accountId: errored.id, modelId: "gpt-5.4" },
							{ accountId: validSecond.id, modelId: "gpt-5.4" },
						],
						review: [{ accountId: expiredOauth.id, modelId: "opus" }],
					},
				},
			},
		);

		// 1) Expired / errored accounts in the `worker` pool are skipped → next valid model (`acc_valid_2`) is selected.
		expect(
			[0, 1, 2].map(slot => bridge.workerSelection({ role: "worker", slot, parent: callerParent })?.accountId),
		).toEqual([validSecond.id, validSecond.id, validSecond.id]);

		// 2) When every model in a role pool (`review`, `design`, `fastHelper`) is expired / errored / binary_missing,
		//    selection safely falls back to the caller session's current model instead of spawning on a broken account.
		for (const role of ["review", "design", "fastHelper"] as const) {
			expect(bridge.workerSelection({ role, slot: 0, parent: callerParent })).toMatchObject({
				accountId: callerAcc.id,
				modelId: "gemini-4-neon",
				effort: "medium",
			});
		}

		// 3) Live runtime `OAuth session expired` error immediately excludes the failing account from the role pool
		//    and falls back to the caller model once no valid model remains in the pool.
		expect(isAuthExpiredError("auth_error", "OAuth session expired")).toBe(true);
		expect(isAuthExpiredError("400", "invalid_grant: token revoked")).toBe(true);
		expect(classifyFallbackTrigger(undefined, "OAuth session expired")).toBe("auth_error");
		expect(isAuthExpiredError("403", "Model not enabled for organization")).toBe(false);
		// Transient network, rate-limit, 5xx, timeout, and Keychain errors never trigger false auth-expiry.
		expect(isAuthExpiredError("429", "Too many requests (401 retry later)")).toBe(false);
		expect(isAuthExpiredError("503", "Service unavailable during token refresh: unauthorized")).toBe(false);
		expect(isAuthExpiredError("timeout", "Request timed out while checking 401 auth")).toBe(false);
		expect(isAuthExpiredError("network", "ECONNRESET connection reset (unauthenticated)")).toBe(false);
		expect(isAuthExpiredError("keychain", "macOS keychain locked: authentication_error")).toBe(false);

		bridge.markAuthExpired(validSecond.id);
		expect(bridge.workerSelection({ role: "worker", slot: 0, parent: callerParent })).toMatchObject({
			accountId: callerAcc.id,
			modelId: "gemini-4-neon",
			effort: "medium",
		});
		// Clearing runtime auth expiry restores selection immediately once the account recovers.
		bridge.clearAuthExpired(validSecond.id);
		expect(bridge.workerSelection({ role: "worker", slot: 0, parent: callerParent })?.accountId).toBe(validSecond.id);
		bridge.markAuthExpired(validSecond.id);

		// 4) Re-authenticating the account (newer `updatedAtMs` + `ready`) restores it to the role pool.
		bridge.applySnapshotForTest(
			{
				accounts: [
					expiredOauth,
					errored,
					missingBin,
					{ ...validSecond, updatedAtMs: validSecond.updatedAtMs + 1000 },
					callerAcc,
				],
				revision: 2,
			},
			{
				revision: 1,
				config: {
					...emptyOrchestrationConfig(),
					defaultCoordinator: { accountId: callerAcc.id, modelId: "gemini-4-neon" },
					worker: { accountId: expiredOauth.id, modelId: "opus" },
					roleAlternates: {
						worker: [{ accountId: validSecond.id, modelId: "gpt-5.4" }],
					},
				},
			},
		);
		expect(bridge.workerSelection({ role: "worker", slot: 0, parent: callerParent })?.accountId).toBe(validSecond.id);
	});

	it("carries a role's saved speed tier to its selection, and none for a Standard role or a saved tab", () => {
		const dir = makeTempDir();
		const coord = sampleAccount("acc_coord", { kind: "direct_api", provider: "anthropic" });
		const worker = sampleAccount("acc_worker", { kind: "direct_api", provider: "open_ai" }, { modelId: "gpt-5.4" });
		const bridge = new AccountsCoreBridge(dir);
		bridge.applySnapshotForTest(
			{ accounts: [coord, worker], revision: 1 },
			{
				config: {
					defaultCoordinator: { accountId: "acc_coord", modelId: "claude-opus-5", speed: "fast" },
					worker: { accountId: "acc_worker", modelId: "gpt-5.4", speed: "standard" },
					review: { accountId: "acc_worker", modelId: "gpt-5.4", speed: "ultrafast" },
					fastHelper: null,
					fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} },
				},
				revision: 1,
			},
		);
		expect(bridge.defaultCoordinatorSelection()?.speed).toBe("fast");
		expect(bridge.resolveRoleSelection("worker")).not.toHaveProperty("speed");
		expect(bridge.resolveRoleSelection("review")?.speed).toBe("ultrafast");
		// A saved tab's account resolves without a role, so its own handle keeps its tier.
		expect(bridge.resolveAccountSelection({ accountId: "acc_coord", modelId: "claude-opus-5" })).not.toHaveProperty(
			"speed",
		);
	});

	it("carries a Worker/Review role's reasoning effort to its selection, and none for a role without one", () => {
		const dir = makeTempDir();
		const agy = sampleAccount(
			"acc_agy",
			{ kind: "provider_cli", provider: "antigravity" },
			{ modelId: "gemini-4-neon" },
		);
		const bridge = new AccountsCoreBridge(dir);
		bridge.applySnapshotForTest(
			{ accounts: [agy], revision: 1 },
			{
				config: {
					defaultCoordinator: null,
					worker: { accountId: "acc_agy", modelId: "gemini-4-neon", effort: "xhigh" },
					review: { accountId: "acc_agy", modelId: "gemini-4-neon-high" },
					fastHelper: null,
					fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} },
				},
				revision: 1,
			},
		);
		expect(bridge.resolveRoleSelection("worker")).toMatchObject({ modelId: "gemini-4-neon", effort: "xhigh" });
		// A legacy effort-row id carries its level in the id; Rust reads it when the lane opens.
		const review = bridge.resolveRoleSelection("review");
		expect(review?.modelId).toBe("gemini-4-neon-high");
		expect(review).not.toHaveProperty("effort");
	});
});

describe("applyTabAccountSelection (Rust Core tabs.ipcPort.setSelection)", () => {
	it("enforces tab_not_found and busy guards before mutating, and handles Direct API and OMP selections", async () => {
		const applyCalls: Array<Record<string, unknown>> = [];
		const switchCalls: Array<unknown> = [];
		const rpcCommands: Array<Record<string, unknown>> = [];
		let isRunning = false;

		const fakeSidecar = {
			status: "waiting" as const,
			needsAccount: true,
			backend: undefined,
			accountId: undefined,
			rpcClient: {
				command: async (cmd: Record<string, unknown>) => {
					rpcCommands.push(cmd);
					return { success: true };
				},
			},
			applyAccountSelection: vi.fn((sel: Record<string, unknown>) => {
				applyCalls.push(sel);
				return true;
			}),
		};

		const pool: TabSelectionPool = {
			sidecarForTab: (_win, tabId) => (tabId === "tab-1" ? (fakeSidecar as never) : null),
			recordTabSelection: (_win, _tabId, sel) => {
				switchCalls.push(sel.backend);
				return true;
			},
			tabInventory: () => [{ tabId: "tab-1", inFlight: isRunning } as never],
			resumeFacts: () => [],
		};

		const caller = { win: { id: 1 } as never };

		// Missing tab rejected cleanly.
		const missing = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-missing",
				accountId: "acc_1",
				modelId: "gpt-5.4",
				backend: { kind: "direct_api", provider: "open_ai" },
			},
			{ sidecarPool: pool },
		);
		expect(missing).toEqual({ ok: false, error: "tab_not_found" });

		// Busy tab rejected BEFORE switching backend or applying selection.
		isRunning = true;
		const busy = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-1",
				accountId: "acc_1",
				modelId: "gpt-5.4",
				backend: { kind: "direct_api", provider: "open_ai" },
			},
			{ sidecarPool: pool },
		);
		expect(busy).toEqual({ ok: false, error: "busy" });
		expect(switchCalls).toHaveLength(0);
		expect(applyCalls).toHaveLength(0);

		// Idle Direct API payload from Rust Core preserves raw model ID and isolatedEnv.
		isRunning = false;
		const okDirect = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-1",
				accountId: "acc_1",
				modelId: "gpt-5.4",
				backend: { kind: "direct_api", provider: "open_ai" },
				isolatedEnv: { MOMO_ISOLATED: "1" },
			},
			{ sidecarPool: pool },
		);
		expect(okDirect).toEqual({ ok: true, error: null });
		expect(applyCalls[0]).toMatchObject({
			accountId: "acc_1",
			model: "gpt-5.4",
			env: { MOMO_ISOLATED: "1" },
		});

		// OMP payload formats `subProvider/modelId`.
		const okOmp = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-1",
				accountId: "acc_omp",
				modelId: "claude-sonnet-4-6",
				subProvider: "anthropic",
				backend: { kind: "omp" },
				isolatedEnv: { OMP_AGENT_DIR: "/tmp/omp-iso", PI_CODING_AGENT_DIR: "/tmp/omp-iso" },
			},
			{ sidecarPool: pool },
		);
		expect(okOmp).toEqual({ ok: true, error: null });
		expect(applyCalls[1]).toMatchObject({
			accountId: "acc_omp",
			model: "anthropic/claude-sonnet-4-6",
			subProvider: "anthropic",
			env: { OMP_AGENT_DIR: "/tmp/omp-iso", PI_CODING_AGENT_DIR: "/tmp/omp-iso" },
		});

		// Item 4 & Item 7: Ready same-account OpenRouter model switch sends `set_model` BEFORE mutating
		// Main sidecar options, passes `subProvider: null` (never `"open_router"`), and rolls back / avoids
		// mutation when `set_model` rejects!
		const openRouterBackend = { kind: "direct_api" as const, provider: "open_router" as const };
		const readySidecar = {
			status: "ready" as const,
			needsAccount: false,
			backend: openRouterBackend,
			accountId: "acc_or",
			rpcClient: {
				command: vi.fn(async (cmd: Record<string, unknown>) => {
					rpcCommands.push(cmd);
					if (cmd.modelId === "reject-model") return { success: false, error: "denied" };
					return { success: true };
				}),
			},
			applyAccountSelection: vi.fn(),
		};
		const recordedSelections: Array<Record<string, unknown>> = [];
		const readyPool: TabSelectionPool = {
			sidecarForTab: () => readySidecar as never,
			recordTabSelection: (_win, _tabId, sel) => {
				recordedSelections.push(sel as unknown as Record<string, unknown>);
				return true;
			},
			tabInventory: () => [{ tabId: "tab-or", inFlight: false } as never],
			resumeFacts: () => [],
		};

		const rejectedRes = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-or",
				accountId: "acc_or",
				modelId: "reject-model",
				subProvider: null,
				backend: openRouterBackend,
			},
			{ sidecarPool: readyPool },
		);
		expect(rejectedRes).toEqual({ ok: false, error: "denied" });
		expect(readySidecar.applyAccountSelection).not.toHaveBeenCalled();

		const clearedRes = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-or",
				accountId: "acc_or",
				modelId: "openai/gpt-5.4",
				subProvider: null,
				backend: openRouterBackend,
			},
			{ sidecarPool: readyPool },
		);
		expect(clearedRes).toEqual({ ok: true, error: null });
		expect(rpcCommands.at(-1)).toMatchObject({
			type: "set_model",
			modelId: "openai/gpt-5.4",
			subProvider: null,
		});
		expect(readySidecar.applyAccountSelection).toHaveBeenCalledWith(
			expect.objectContaining({ accountId: "acc_or", subProvider: null, reopen: false }),
		);

		// R5 P1-1: Pool ownership/idle check runs BEFORE `set_model` — when pool rejects, `set_model`
		// is NEVER invoked and Main sidecar is NEVER mutated!
		const rejectingPool: TabSelectionPool = {
			...readyPool,
			recordTabSelection: () => false,
		};
		const applySpy = vi.fn();
		const restoreCommands: Array<Record<string, unknown>> = [];
		const guardedSidecar = {
			status: "ready" as const,
			needsAccount: false,
			backend: openRouterBackend,
			accountId: "acc_or",
			model: "openai/gpt-5.4",
			subProvider: null,
			rpcClient: {
				command: vi.fn(async (cmd: Record<string, unknown>) => {
					restoreCommands.push(cmd);
					return { success: true };
				}),
			},
			applyAccountSelection: applySpy,
		};
		const poolRejected = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-or",
				accountId: "acc_or",
				modelId: "anthropic/claude-sonnet-4.6",
				subProvider: "anthropic",
				backend: openRouterBackend,
			},
			{
				sidecarPool: {
					...rejectingPool,
					sidecarForTab: () => guardedSidecar as never,
				},
			},
		);
		expect(poolRejected.ok).toBe(false);
		expect(applySpy).not.toHaveBeenCalled();
		expect(restoreCommands).toHaveLength(0);

		// R5 P1-2: On `backendChanged`, pool busy/ownership check runs BEFORE the sidecar restarts!
		const backendRejected = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-or",
				accountId: "acc_omp",
				modelId: "claude-sonnet-4-6",
				subProvider: "anthropic",
				backend: { kind: "omp" },
			},
			{
				sidecarPool: {
					...rejectingPool,
					sidecarForTab: () => guardedSidecar as never,
				},
			},
		);
		expect(backendRejected.ok).toBe(false);
		expect(applySpy).not.toHaveBeenCalled();

		// R5 P1-3 & P1-4 & P2-11: OMP strips matching `<provider>/` prefix, preserves explicit
		// `subProvider: "openrouter"` alongside slash-containing `anthropic/claude-sonnet-4-6`, and
		// rejects unresolved `@default` on a live ready tab BEFORE touching pool!
		const ompCommands: Array<Record<string, unknown>> = [];
		const ompSidecar = {
			status: "ready" as const,
			needsAccount: false,
			backend: { kind: "omp" as const },
			accountId: "acc_omp",
			model: "anthropic/claude-opus-4-6",
			subProvider: "anthropic",
			rpcClient: {
				command: vi.fn(async (cmd: Record<string, unknown>) => {
					ompCommands.push(cmd);
					return { success: true };
				}),
			},
			applyAccountSelection: vi.fn(),
		};
		const ompRes = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-omp",
				accountId: "acc_omp",
				modelId: "anthropic/claude-sonnet-4-6",
				subProvider: "anthropic",
				backend: { kind: "omp" },
			},
			{
				sidecarPool: {
					...readyPool,
					sidecarForTab: () => ompSidecar as never,
				},
			},
		);
		expect(ompRes).toEqual({ ok: true, error: null });
		expect(ompCommands[0]).toEqual({
			type: "set_model",
			provider: "anthropic",
			modelId: "claude-sonnet-4-6",
			subProvider: "anthropic",
		});

		const ompOrRes = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-omp",
				accountId: "acc_omp",
				modelId: "anthropic/claude-sonnet-4-6",
				subProvider: "openrouter",
				backend: { kind: "omp" },
			},
			{
				sidecarPool: {
					...readyPool,
					sidecarForTab: () => ompSidecar as never,
				},
			},
		);
		expect(ompOrRes).toEqual({ ok: true, error: null });
		expect(ompCommands[1]).toEqual({
			type: "set_model",
			provider: "openrouter",
			modelId: "anthropic/claude-sonnet-4-6",
			subProvider: "openrouter",
		});
		expect(ompSidecar.applyAccountSelection).toHaveBeenLastCalledWith(
			expect.objectContaining({
				model: "openrouter/anthropic/claude-sonnet-4-6",
				subProvider: "openrouter",
			}),
		);

		const defaultPoolSpy = vi.fn(() => true);
		const defaultRes = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-omp",
				accountId: "acc_omp",
				modelId: "@default",
				subProvider: null,
				backend: { kind: "omp" },
			},
			{
				sidecarPool: {
					...readyPool,
					recordTabSelection: defaultPoolSpy,
					sidecarForTab: () => ompSidecar as never,
				},
			},
		);
		expect(defaultRes.ok).toBe(false);
		expect(defaultPoolSpy).not.toHaveBeenCalled();
	});

	it("enforces monotonic revision guard on ready re-subscribe, preserves pre-existing momo-roles.json, syncs review+fastHelper with accountIds, retries failed role clears, invalidates out-of-order removals, and selects next fallback", async () => {
		const dir = makeTempDir();
		const rolesFile = path.join(dir, "momo-roles.json");
		// R4 P1-6: Pre-existing user `momo-roles.json` review pick MUST NOT be deleted on initial sync when orchestration.review is unset!
		fs.writeFileSync(rolesFile, JSON.stringify({ review: "anthropic/claude-opus-4-6" }), "utf8");
		const a1 = sampleAccount("acc_1", { kind: "direct_api", provider: "anthropic" });
		const a2 = sampleAccount("acc_2", { kind: "direct_api", provider: "open_ai" }, { modelId: "gpt-5.4" });
		const a3 = sampleAccount("acc_3", { kind: "direct_api", provider: "open_ai" }, { modelId: "gpt-5.4" });
		const fake = makeFakeCore({ accounts: [a1, a2, a3], accountsRev: 5 });
		const invalidated: Array<{ id: string; reason: string }> = [];
		const bridge = new AccountsCoreBridge(dir, { momoRolesFile: rolesFile });
		bridge.setOnAccountInvalidated((id, reason) => invalidated.push({ id, reason }));
		await bridge.connect(fake.client);

		// Pre-existing user review role survives initial sync untouched!
		expect(JSON.parse(fs.readFileSync(rolesFile, "utf8"))).toEqual({ review: "anthropic/claude-opus-4-6" });

		// R4 P1-10: Out-of-order accounts.changed (revision 3 < 5) ignores stale list BUT STILL invalidates removedAccountId!
		fake.emit("accounts.changed", { accounts: [], revision: 3, removedAccountId: "acc_removed_early" });
		expect(bridge.list().accounts).toHaveLength(3);
		expect(bridge.list().revision).toBe(5);
		expect(invalidated).toEqual([{ id: "acc_removed_early", reason: "removed" }]);

		// R5 P1-10: `ready` re-subscribe at rev 3 MUST NOT overwrite newer live revision 6!
		fake.emit("accounts.changed", { accounts: [a1, a2], revision: 6, removedAccountId: "acc_3" });
		expect(bridge.list().accounts).toHaveLength(2);
		expect(bridge.list().revision).toBe(6);
		fake.emit("ready", {});
		await new Promise(resolve => setTimeout(resolve, 10));
		expect(bridge.list().accounts).toHaveLength(2);
		expect(bridge.list().revision).toBe(6);

		// R5 P1-5: Orchestration update syncs BOTH `review`+`reviewAccountId` and `smol`+`smolAccountId`,
		// and switching `review` from acc_2 to acc_3 (same model!) updates `reviewAccountId`!
		fake.emit("accounts.changed", { accounts: [a1, a2, a3], revision: 7 });
		fake.emit("orchestration.changed", {
			config: {
				defaultCoordinator: { accountId: "acc_1", modelId: "claude-sonnet-4-6", subProvider: null },
				worker: null,
				review: { accountId: "acc_2", modelId: "gpt-5.4", subProvider: null },
				fastHelper: { accountId: "acc_1", modelId: "claude-sonnet-4-6", subProvider: null },
				fallback: {
					enabled: true,
					triggers: ["rate_limit"],
					defaultChain: [
						{ accountId: "acc_1", modelId: "claude-sonnet-4-6", subProvider: null },
						{ accountId: "acc_2", modelId: "gpt-5.4", subProvider: null },
					],
					roleChains: {},
				},
			},
			revision: 4,
		});
		expect(JSON.parse(fs.readFileSync(rolesFile, "utf8"))).toEqual({
			review: "open_ai/gpt-5.4",
			reviewAccountId: "acc_2",
			smol: "anthropic/claude-sonnet-4-6",
			smolAccountId: "acc_1",
		});

		fake.emit("orchestration.changed", {
			config: {
				defaultCoordinator: { accountId: "acc_1", modelId: "claude-sonnet-4-6", subProvider: null },
				worker: null,
				review: { accountId: "acc_3", modelId: "gpt-5.4", subProvider: null },
				fastHelper: null,
				fallback: {
					enabled: true,
					triggers: ["rate_limit"],
					defaultChain: [
						{ accountId: "acc_1", modelId: "claude-sonnet-4-6", subProvider: null },
						{ accountId: "acc_2", modelId: "gpt-5.4", subProvider: null },
					],
					roleChains: {},
				},
			},
			revision: 5,
		});
		expect(JSON.parse(fs.readFileSync(rolesFile, "utf8"))).toEqual({
			review: "open_ai/gpt-5.4",
			reviewAccountId: "acc_3",
		});

		// Stale orchestration.changed (revision 2 < 5) MUST be ignored!
		fake.emit("orchestration.changed", { config: emptyOrchestrationConfig(), revision: 2 });
		expect(bridge.getOrchestration().revision).toBe(5);

		// Fallback classification + next untried selection skips active acc_1 and picks acc_2.
		const trigger = classifyFallbackTrigger("429", "Rate limit exceeded");
		expect(trigger).toBe("rate_limit");
		const next = bridge.selectNextFallback({
			currentAccountId: "acc_1",
			currentModelId: "claude-sonnet-4-6",
			trigger: trigger!,
			triedKeys: new Set(),
		});
		expect(next?.accountId).toBe("acc_2");
		expect(next?.modelId).toBe("gpt-5.4");
	});

	it("codex R6: rollback passes rollback+preserveResumeHandle, Core restart resets revisions via coreInstanceId, and failed role clear survives unrelated accounts.changed", async () => {
		// P1-1: Rollback after a failed live `set_model` passes `rollback: true` and `preserveResumeHandle: true`.
		const caller = { win: { id: 1 } as never, sender: {} as never, browserWindow: null };
		const recordedCalls: Array<Record<string, unknown>> = [];
		const failingSidecar = {
			status: "ready" as const,
			needsAccount: false,
			backend: { kind: "direct_api" as const, provider: "open_router" as const },
			accountId: "acc_or",
			model: "openai/gpt-5.4",
			subProvider: null,
			rpcClient: {
				command: vi.fn(async () => ({ success: false, error: "model rejected" })),
			},
			applyAccountSelection: vi.fn(),
		};
		const pool: TabSelectionPool = {
			sidecarForTab: () => failingSidecar as never,
			recordTabSelection: (_win, _tabId, sel) => {
				recordedCalls.push(sel as unknown as Record<string, unknown>);
				return true;
			},
			tabInventory: () => [{ tabId: "tab-rb", inFlight: false } as never],
			resumeFacts: () => [],
		};
		const rbRes = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-rb",
				accountId: "acc_or",
				modelId: "anthropic/claude-opus-4.6",
				subProvider: null,
				backend: { kind: "direct_api", provider: "open_router" },
			},
			{ sidecarPool: pool },
		);
		expect(rbRes.ok).toBe(false);
		expect(recordedCalls).toHaveLength(2);
		expect(recordedCalls[1]).toMatchObject({
			accountId: "acc_or",
			modelId: "openai/gpt-5.4",
			rollback: true,
			preserveResumeHandle: true,
		});

		// P2-12 & P2-13: Core restart with a new `coreInstanceId` resets stale high revisions (rev 9 -> rev 0),
		// AND a failed `momo-roles.json` clear survives unrelated `accounts.changed` and succeeds on retry!
		const dir = makeTempDir();
		const rolesFile = path.join(dir, "momo-roles.json");
		const a1 = sampleAccount("acc_1", { kind: "direct_api", provider: "anthropic" });
		const listeners = new Map<string, Array<(payload: unknown) => void>>();
		let subscribeResponse: {
			coreInstanceId: string;
			accounts: { accounts: RegisteredAccount[]; revision: number };
			orchestration: { config: ReturnType<typeof emptyOrchestrationConfig>; revision: number };
		} = {
			coreInstanceId: "core-instance-1",
			accounts: { accounts: [a1], revision: 9 },
			orchestration: {
				config: {
					defaultCoordinator: { accountId: "acc_1", modelId: "claude-sonnet-4-6", subProvider: null },
					worker: null,
					review: null,
					fastHelper: { accountId: "acc_1", modelId: "claude-sonnet-4-6", subProvider: null },
					fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} },
				},
				revision: 4,
			},
		};
		const client = {
			call: vi.fn(async (method: string) => {
				if (method === "accounts.subscribe") return { result: subscribeResponse };
				return { result: {} };
			}),
			on: vi.fn((event: string, fn: (payload: unknown) => void) => {
				const arr = listeners.get(event) ?? [];
				arr.push(fn);
				listeners.set(event, arr);
				return () => {};
			}),
		};
		const emit = (event: string, payload: unknown) => {
			for (const fn of listeners.get(event) ?? []) fn(payload);
		};

		const bridge = new AccountsCoreBridge(dir, { momoRolesFile: rolesFile });
		await bridge.connect(client as never);
		expect(bridge.list().revision).toBe(9);
		expect(JSON.parse(fs.readFileSync(rolesFile, "utf8"))).toEqual({
			smol: "anthropic/claude-sonnet-4-6",
			smolAccountId: "acc_1",
		});

		// P2-13: Sabotage `momo-roles.json` (replace file with directory) so clearing `fastHelper` fails,
		// then fire an unrelated `accounts.changed` event, then restore the file and trigger retry!
		fs.unlinkSync(rolesFile);
		fs.mkdirSync(rolesFile);
		emit("orchestration.changed", {
			coreInstanceId: "core-instance-1",
			config: {
				defaultCoordinator: { accountId: "acc_1", modelId: "claude-sonnet-4-6", subProvider: null },
				worker: null,
				review: null,
				fastHelper: null,
				fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} },
			},
			revision: 5,
		});
		// Unrelated accounts.changed MUST NOT wipe the pending fastHelper clear!
		emit("accounts.changed", {
			coreInstanceId: "core-instance-1",
			accounts: [a1],
			revision: 10,
		});
		// Restore writable file still containing stale smol pick, then emit next accounts.changed -> pending clear retries & succeeds!
		fs.rmdirSync(rolesFile);
		fs.writeFileSync(
			rolesFile,
			JSON.stringify({ smol: "anthropic/claude-sonnet-4-6", smolAccountId: "acc_1" }),
			"utf8",
		);
		emit("accounts.changed", {
			coreInstanceId: "core-instance-1",
			accounts: [a1],
			revision: 11,
		});
		expect(JSON.parse(fs.readFileSync(rolesFile, "utf8"))).toEqual({});

		// P2-12: Same coreInstanceId stale snapshot MUST still be rejected, whereas a genuine Core
		// restart (new `coreInstanceId: "core-instance-2"`, rev 0) MUST reset the stale rev 11 cache!
		subscribeResponse = {
			coreInstanceId: "core-instance-1",
			accounts: { accounts: [], revision: 2 },
			orchestration: { config: emptyOrchestrationConfig(), revision: 1 },
		};
		emit("ready", {});
		await new Promise(resolve => setTimeout(resolve, 10));
		expect(bridge.list().revision).toBe(11);
		expect(bridge.list().accounts).toHaveLength(1);

		subscribeResponse = {
			coreInstanceId: "core-instance-2",
			accounts: { accounts: [], revision: 0 },
			orchestration: { config: emptyOrchestrationConfig(), revision: 0 },
		};
		emit("ready", {});
		await new Promise(resolve => setTimeout(resolve, 10));
		expect(bridge.list().revision).toBe(0);
		expect(bridge.list().accounts).toHaveLength(0);
		expect(bridge.getOrchestration().revision).toBe(0);
	});

	it("codex R7: serializes racing window selections, preserves openrouter/auto on live set_model, resets accounts rev after orchestration-first Core restart, and persists role-clear across restart", async () => {
		// P1-1: Two racing windows on the same tab serialize so a slow failing first selection
		// can NEVER overwrite or roll back a second succeeding selection!
		const win1 = { win: { id: 1 } as never, sender: {} as never, browserWindow: null };
		const win2 = { win: { id: 2 } as never, sender: {} as never, browserWindow: null };
		const poolCommits: Array<{ modelId: string; rollback?: boolean }> = [];
		const releaseFirst = Promise.withResolvers<void>();
		const sidecarState = {
			status: "ready" as const,
			needsAccount: false,
			backend: { kind: "direct_api" as const, provider: "open_router" as const },
			accountId: "acc_or",
			model: "openai/gpt-5.4",
			subProvider: null as string | null,
			rpcClient: {
				command: vi.fn(async (cmd: { modelId?: string }) => {
					if (cmd.modelId === "slow-fail") {
						await releaseFirst.promise;
						return { success: false, error: "slow rejected" };
					}
					return { success: true };
				}),
			},
			applyAccountSelection: vi.fn((sel: { model?: string }) => {
				if (sel.model) sidecarState.model = sel.model;
				return true;
			}),
		};
		const racingPool: TabSelectionPool = {
			sidecarForTab: () => sidecarState as never,
			recordTabSelection: (_w, _t, sel) => {
				poolCommits.push({ modelId: sel.modelId ?? "", rollback: sel.rollback });
				return true;
			},
			tabInventory: () => [{ tabId: "tab-race", inFlight: false } as never],
			resumeFacts: () => [],
		};
		const p1 = applyTabAccountSelection(
			win1,
			{
				tabId: "tab-race",
				accountId: "acc_or",
				modelId: "slow-fail",
				subProvider: null,
				backend: { kind: "direct_api", provider: "open_router" },
			},
			{ sidecarPool: racingPool },
		);
		const p2 = applyTabAccountSelection(
			win2,
			{
				tabId: "tab-race",
				accountId: "acc_or",
				modelId: "anthropic/claude-opus-4.6",
				subProvider: null,
				backend: { kind: "direct_api", provider: "open_router" },
			},
			{ sidecarPool: racingPool },
		);
		releaseFirst.resolve();
		const [r1, r2] = await Promise.all([p1, p2]);
		expect(r1.ok).toBe(false);
		expect(r2.ok).toBe(true);
		// Final committed pool model MUST be Window 2's winning model (never reverted to old)!
		expect(poolCommits.at(-1)).toEqual({ modelId: "anthropic/claude-opus-4.6", rollback: undefined });
		expect(sidecarState.model).toBe("anthropic/claude-opus-4.6");

		// P2-12: `openrouter/auto` on OMP MUST NOT be stripped to `auto` when sent to live `set_model`!
		const ompCmds: Array<Record<string, unknown>> = [];
		const ompSidecar = {
			status: "ready" as const,
			needsAccount: false,
			backend: { kind: "omp" as const },
			accountId: "acc_omp",
			model: "anthropic/claude-sonnet-4-6",
			subProvider: "anthropic",
			rpcClient: {
				command: vi.fn(async (cmd: Record<string, unknown>) => {
					ompCmds.push(cmd);
					return { success: true };
				}),
			},
			applyAccountSelection: vi.fn(),
		};
		const orAutoRes = await applyTabAccountSelection(
			win1,
			{
				tabId: "tab-omp-auto",
				accountId: "acc_omp",
				modelId: "openrouter/auto",
				subProvider: "openrouter",
				backend: { kind: "omp" },
			},
			{
				sidecarPool: {
					...racingPool,
					sidecarForTab: () => ompSidecar as never,
				},
			},
		);
		expect(orAutoRes).toEqual({ ok: true, error: null });
		expect(ompCmds[0]).toEqual({
			type: "set_model",
			provider: "openrouter",
			modelId: "openrouter/auto",
			subProvider: "openrouter",
		});

		// P2-14 & P2-15: Orchestration-first event after Core restart MUST NOT block accounts from
		// resetting stale `rev 11 -> rev 0`, AND a failed `fastHelper` clear persists via disk marker
		// across a full Main restart while preserving hand-written legacy `review` entries!
		const dir = makeTempDir();
		const rolesFile = path.join(dir, "momo-roles.json");
		const a1 = sampleAccount("acc_1", { kind: "direct_api", provider: "anthropic" });
		const listeners = new Map<string, Array<(payload: unknown) => void>>();
		let subSnap: {
			coreInstanceId: string;
			accounts: { accounts: RegisteredAccount[]; revision: number };
			orchestration: { config: ReturnType<typeof emptyOrchestrationConfig>; revision: number };
		} = {
			coreInstanceId: "core-A",
			accounts: { accounts: [a1], revision: 11 },
			orchestration: {
				config: {
					defaultCoordinator: { accountId: "acc_1", modelId: "claude-sonnet-4-6", subProvider: null },
					worker: null,
					review: null,
					fastHelper: { accountId: "acc_1", modelId: "claude-sonnet-4-6", subProvider: null },
					fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} },
				},
				revision: 3,
			},
		};
		const client = {
			call: vi.fn(async (method: string) =>
				method === "accounts.subscribe" ? { result: subSnap } : { result: {} },
			),
			on: vi.fn((ev: string, fn: (p: unknown) => void) => {
				const arr = listeners.get(ev) ?? [];
				arr.push(fn);
				listeners.set(ev, arr);
				return () => {};
			}),
		};
		const emit = (ev: string, p: unknown) => {
			for (const fn of listeners.get(ev) ?? []) fn(p);
		};

		const bridge1 = new AccountsCoreBridge(dir, { momoRolesFile: rolesFile });
		await bridge1.connect(client as never);
		expect(bridge1.list().revision).toBe(11);

		// P2-14: Core restarts (`core-B`), and `orchestration.changed` arrives BEFORE `accounts.subscribe`!
		emit("orchestration.changed", {
			coreInstanceId: "core-B",
			config: emptyOrchestrationConfig(),
			revision: 0,
		});
		subSnap = {
			coreInstanceId: "core-B",
			accounts: { accounts: [], revision: 0 },
			orchestration: { config: emptyOrchestrationConfig(), revision: 0 },
		};
		emit("ready", {});
		await new Promise(resolve => setTimeout(resolve, 10));
		expect(bridge1.list().revision).toBe(0);
		expect(bridge1.list().accounts).toHaveLength(0);

		// P2-15: Simulate failed role clear (directory blocks `momo-roles.json`), then full Main
		// restart (brand new `AccountsCoreBridge` instance) once file is writable again!
		const dir2 = makeTempDir();
		const rolesFile2 = path.join(dir2, "momo-roles.json");
		fs.writeFileSync(
			rolesFile2,
			JSON.stringify({
				review: "anthropic/claude-opus-4-6",
				smol: "anthropic/claude-sonnet-4-6",
				smolAccountId: "acc_1",
			}),
			"utf8",
		);
		const snapCleared = {
			coreInstanceId: "core-C",
			accounts: { accounts: [a1], revision: 1 },
			orchestration: { config: emptyOrchestrationConfig(), revision: 1 },
		};
		const restartedBridge = new AccountsCoreBridge(dir2, { momoRolesFile: rolesFile2 });
		await restartedBridge.connect({
			call: async () => ({ result: snapCleared }),
			on: () => () => {},
		} as never);
		// Orchestration-owned `smol` + `smolAccountId` cleared across restart, while legacy hand-written `review` stays!
		expect(JSON.parse(fs.readFileSync(rolesFile2, "utf8"))).toEqual({
			review: "anthropic/claude-opus-4-6",
		});
	});

	it("codex R8: serializes manual vs failover selection, blocks cross-account role execution, gates syncOmpModels, and preserves momo-roles.json on orchestration read errors", async () => {
		// P1-1: Manual selection and automatic failover share `runTabSelectionSerialized` so a
		// failing manual selection NEVER rolls back a newer committed failover!
		const order: string[] = [];
		const manualDone = Promise.withResolvers<void>();
		const first = runTabSelectionSerialized("tab-r8-race", async (_epoch, isCurrent) => {
			order.push("manual:start");
			await manualDone.promise;
			order.push(`manual:end:${isCurrent()}`);
			return isCurrent();
		});
		const second = runTabSelectionSerialized("tab-r8-race", async (_epoch, isCurrent) => {
			order.push(`failover:run:${isCurrent()}`);
			return isCurrent();
		});
		await new Promise(resolve => setTimeout(resolve, 10));
		expect(order).toEqual(["manual:start"]);
		manualDone.resolve();
		await expect(first).resolves.toBe(true);
		await expect(second).resolves.toBe(true);
		expect(order).toEqual(["manual:start", "manual:end:true", "failover:run:true"]);

		// P1-4: Cross-account `review` / `smol` role invocations are explicitly refused instead of
		// silently running under the parent session's `MOMO_ACCOUNT_ID`!
		const { findCrossAccountRoleForInvocation, crossAccountRoleRefusal, parseRoleAccountIds } = await import(
			"../../resources/gui-bridge/momo-role-contracts"
		);
		const rolesDir = makeTempDir();
		const parsedRoleAccounts = parseRoleAccountIds({
			review: "anthropic/claude-opus-4-6",
			reviewAccountId: "acc_review_b",
			smol: "openai/gpt-5-mini",
			smolAccountId: "acc_smol_b",
		});
		const reviewConflict = findCrossAccountRoleForInvocation(
			"security-reviewer",
			undefined,
			parsedRoleAccounts,
			"acc_parent_a",
		);
		expect(reviewConflict).toEqual({
			roleId: "review",
			boundAccountId: "acc_review_b",
			sessionAccountId: "acc_parent_a",
		});
		expect(crossAccountRoleRefusal(reviewConflict!)).toContain("Refusing to silently execute 'review'");
		const smolConflict = findCrossAccountRoleForInvocation("helper", "@smol", parsedRoleAccounts, "acc_parent_a");
		expect(smolConflict?.roleId).toBe("smol");
		expect(
			findCrossAccountRoleForInvocation("security-reviewer", undefined, parsedRoleAccounts, "acc_review_b"),
		).toBeUndefined();

		// P2-12: `syncOmpModels` returns `false` on empty array or failed save, and `true` ONLY when saved!
		const syncBridge = new AccountsCoreBridge(rolesDir);
		const emptySaved = await syncBridge.syncOmpModels(
			{ call: vi.fn(), on: () => () => {} } as never,
			[],
			"acc_omp_1",
		);
		expect(emptySaved).toBe(false);
		const failedSaved = await syncBridge.syncOmpModels(
			{
				call: vi.fn(async () => {
					throw new Error("disk full");
				}),
				on: () => () => {},
			} as never,
			[{ id: "claude-sonnet-4-6", name: "Sonnet", provider: "anthropic" }],
			"acc_omp_1",
		);
		expect(failedSaved).toBe(false);
		const { ompAccountCatalog } = await import("./local/settings");
		const captured = vi.fn(async () => ({ result: { ok: true } }));
		const okSaved = await syncBridge.syncOmpModels(
			{
				call: captured,
				on: () => () => {},
			} as never,
			ompAccountCatalog([
				{ id: "model", provider: "omp", reasoning: true, thinking: { efforts: ["low", "high"] } },
				{ id: "unadjustable", provider: "omp", reasoning: true },
			]),
			"acc_omp_1",
		);
		expect(captured).toHaveBeenCalledWith(
			"accounts.syncOmpModels",
			expect.objectContaining({
				models: [
					expect.objectContaining({ reasoningEfforts: ["low", "high"] }),
					expect.objectContaining({ reasoningEfforts: [] }),
				],
			}),
		);
		expect(okSaved).toBe(true);

		// P2-14: When `accounts.subscribe` reports `orchestrationError` alongside empty default
		// orchestration config, existing keys in `momo-roles.json` MUST NOT be wiped!
		const errDir = makeTempDir();
		const errRolesFile = path.join(errDir, "momo-roles.json");
		fs.writeFileSync(
			errRolesFile,
			JSON.stringify({
				review: "anthropic/claude-opus-4-6",
				reviewAccountId: "acc_review_keep",
			}),
			"utf8",
		);
		const errBridge = new AccountsCoreBridge(errDir, { momoRolesFile: errRolesFile });
		await errBridge.connect({
			call: async () => ({
				result: {
					coreInstanceId: "core-err",
					accounts: { accounts: [], revision: 0 },
					orchestration: { config: emptyOrchestrationConfig(), revision: 0 },
					orchestrationError: "corrupt orchestration.json",
				},
			}),
			on: () => () => {},
		} as never);
		expect(JSON.parse(fs.readFileSync(errRolesFile, "utf8"))).toEqual({
			review: "anthropic/claude-opus-4-6",
			reviewAccountId: "acc_review_keep",
		});
	});

	it("codex R9: checks modelRole/patterns with { block: true }, rolls back failed replacement launch with history handoff, and skips role sync on mismatched coreInstanceId", async () => {
		// 1. P1-5: `findCrossAccountRoleForInvocation` detects stock `BeforeSubagentSpawnEvent`'s
		//    `modelRole` ("review" / "smol") and `patterns` ("@review" / "@smol").
		const { findCrossAccountRoleForInvocation } = await import("../../resources/gui-bridge/momo-role-contracts");
		const roleAccounts = { reviewAccountId: "acc_review_b", smolAccountId: "acc_smol_c" };
		const byModelRole = findCrossAccountRoleForInvocation("generic-agent", undefined, roleAccounts, "acc_parent_a", {
			modelRole: "review",
		});
		expect(byModelRole?.roleId).toBe("review");
		expect(byModelRole?.boundAccountId).toBe("acc_review_b");

		const byPatterns = findCrossAccountRoleForInvocation("generic-agent", undefined, roleAccounts, "acc_parent_a", {
			patterns: ["@smol", "anthropic/claude-haiku-4-5"],
		});
		expect(byPatterns?.roleId).toBe("smol");
		expect(byPatterns?.boundAccountId).toBe("acc_smol_c");

		// Also verify `momo-roles.ts` `before_subagent_spawn` returns `{ block: true, reason }` instead of throwing!
		const rolesDir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-r9-roles-"));
		const rolesFile = path.join(rolesDir, "momo-roles.json");
		fs.writeFileSync(
			rolesFile,
			JSON.stringify({ review: "anthropic/claude-opus-4-6", reviewAccountId: "acc_review_b" }),
			"utf8",
		);
		const prevRolesEnv = process.env.MOMO_MOMO_ROLES;
		const prevAcctEnv = process.env.MOMO_ACCOUNT_ID;
		process.env.MOMO_MOMO_ROLES = rolesFile;
		process.env.MOMO_ACCOUNT_ID = "acc_parent_a";
		try {
			const rolesModulePath = "../../resources/gui-bridge/momo-roles";
			const { install } = (await import(/* @vite-ignore */ rolesModulePath)) as {
				install: (pi: unknown) => void;
			};
			const handlers = new Map<string, (...args: unknown[]) => unknown>();
			install({
				pi: { Settings: { instance: {} }, AgentRegistry: { global: () => new Map() }, MAIN_AGENT_ID: "main" },
				logger: { error: () => {} },
				on: (name: string, fn: (...args: unknown[]) => unknown) => {
					handlers.set(name, fn);
				},
			} as never);
			const spawnHandler = handlers.get("before_subagent_spawn");
			expect(spawnHandler).toBeTypeOf("function");
			const spawnResult = (await spawnHandler?.(
				{ agent: "custom-worker", invocationKind: "task", modelRole: "review", patterns: ["@review"] },
				{ cwd: rolesDir },
			)) as { block?: boolean; reason?: string } | undefined;
			expect(spawnResult?.block).toBe(true);
			expect(spawnResult?.reason).toContain("acc_review_b");
		} finally {
			if (prevRolesEnv === undefined) delete process.env.MOMO_MOMO_ROLES;
			else process.env.MOMO_MOMO_ROLES = prevRolesEnv;
			if (prevAcctEnv === undefined) delete process.env.MOMO_ACCOUNT_ID;
			else process.env.MOMO_ACCOUNT_ID = prevAcctEnv;
			fs.rmSync(rolesDir, { recursive: true, force: true });
		}

		// 2. P2-13: Mismatched `accountsCoreInstanceId` vs `orchestrationCoreInstanceId` skips `#syncRoleFile`!
		const mismatchDir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-r9-mismatch-"));
		const mismatchRolesFile = path.join(mismatchDir, "momo-roles.json");
		fs.writeFileSync(
			mismatchRolesFile,
			JSON.stringify({ review: "anthropic/claude-opus-4-6", reviewAccountId: "acc_review_1" }),
			"utf8",
		);
		const listeners = new Map<string, (data: unknown) => void>();
		const mismatchBridge = new AccountsCoreBridge(mismatchDir, { momoRolesFile: mismatchRolesFile });
		await mismatchBridge.connect({
			call: async () => ({
				result: {
					coreInstanceId: "core-inst-1",
					accounts: { accounts: [], revision: 1 },
					orchestration: {
						config: {
							...emptyOrchestrationConfig(),
							review: { accountId: "acc_review_1", modelId: "claude-opus-4-6", subProvider: "anthropic" },
						},
						revision: 1,
					},
				},
			}),
			on: (event: string, fn: (data: unknown) => void) => {
				listeners.set(event, fn);
				return () => {};
			},
		} as never);
		// Early `accounts.changed` from restarted `core-inst-2` while orchestration is still `core-inst-1`
		// MUST NOT wipe `momo-roles.json`!
		listeners.get("accounts.changed")?.({
			coreInstanceId: "core-inst-2",
			accounts: [],
			revision: 0,
		});
		expect(JSON.parse(fs.readFileSync(mismatchRolesFile, "utf8"))).toEqual({
			review: "anthropic/claude-opus-4-6",
			reviewAccountId: "acc_review_1",
		});
		fs.rmSync(mismatchDir, { recursive: true, force: true });

		// 3. P1-3: `applyTabAccountSelection` snapshots history, passes `initialHistory`, awaits
		//    `waitForSwitchSettlement`, and rolls back pool + sidecar on replacement failure!
		const recordedCalls: Array<Record<string, unknown>> = [];
		const appliedSelections: Array<Record<string, unknown>> = [];
		const fakeSidecar = {
			accountId: "acc_a",
			backend: { kind: "direct_api" as const, provider: "anthropic" as const },
			model: "claude-sonnet-4-6",
			subProvider: null,
			status: "ready" as const,
			needsAccount: false,
			snapshotHistoryForSwitch: async () => ({
				ok: true as const,
				history: [{ role: "user", content: "remember alpha" }],
			}),
			applyAccountSelection: (sel: Record<string, unknown>) => {
				appliedSelections.push(sel);
				return true;
			},
			waitForSwitchSettlement: async () => ({ ok: false, error: "replacement crashed on boot" }),
		};
		const fakeWin = { id: 1 } as never;
		const res = await applyTabAccountSelection(
			{ win: fakeWin },
			{
				tabId: "tab-r9-p1-3",
				accountId: "acc_b",
				backend: { kind: "direct_api", provider: "open_ai" },
				modelId: "gpt-5.4",
				subProvider: null,
			},
			{
				sidecarPool: {
					sidecarForTab: () => fakeSidecar as never,
					tabInventory: () => [],
					resumeFacts: () => [],
					recordTabSelection: (_w, _t, opts) => {
						recordedCalls.push(opts as unknown as Record<string, unknown>);
						return true;
					},
				},
			},
		);
		expect(res.ok).toBe(false);
		expect(res.error).toContain("replacement crashed on boot");
		expect(appliedSelections[0]?.accountId).toBe("acc_b");
		expect(appliedSelections[0]?.initialHistory).toEqual([{ role: "user", content: "remember alpha" }]);
		// Rolled back BOTH pool and sidecar to `acc_a` with the preserved history!
		expect(recordedCalls.at(-1)?.rollback).toBe(true);
		expect(recordedCalls.at(-1)?.accountId).toBe("acc_a");
		expect(appliedSelections.at(-1)?.accountId).toBe("acc_a");
		expect(appliedSelections.at(-1)?.initialHistory).toEqual([{ role: "user", content: "remember alpha" }]);
	});

	it("codex R10: aborts switch on transcript snapshot failure, rejects false applyAccountSelection, rolls back empty initial launch, preserves committedSelectionVersion on busy rejection", async () => {
		const { currentCommittedSelectionVersion } = await import("./tab-account-selection");
		const fakeWin = { id: 1 } as never;

		// 1. P1-3: Transcript snapshot timeout/failure MUST abort the switch WITHOUT touching pool or sidecar!
		const recordSpy = vi.fn(() => true);
		const applySpy = vi.fn(() => true);
		const snapFailSidecar = {
			accountId: "acc_a",
			backend: { kind: "direct_api" as const, provider: "anthropic" as const },
			model: "claude-sonnet-4-6",
			subProvider: null,
			status: "ready" as const,
			needsAccount: false,
			snapshotHistoryForSwitch: async () => ({
				ok: false as const,
				error: "Timed out reading conversation history",
			}),
			applyAccountSelection: applySpy,
		};
		const snapFailRes = await applyTabAccountSelection(
			{ win: fakeWin },
			{
				tabId: "tab-r10-snap-fail",
				accountId: "acc_b",
				backend: { kind: "direct_api", provider: "open_ai" },
				modelId: "gpt-5.4",
				subProvider: null,
			},
			{
				sidecarPool: {
					sidecarForTab: () => snapFailSidecar as never,
					tabInventory: () => [],
					resumeFacts: () => [],
					recordTabSelection: recordSpy,
				},
			},
		);
		expect(snapFailRes.ok).toBe(false);
		expect(snapFailRes.error).toContain("Timed out reading conversation history");
		expect(recordSpy).not.toHaveBeenCalled();
		expect(applySpy).not.toHaveBeenCalled();

		// 2. P1-4: Same-backend `accountChanged` switch where `applyAccountSelection` returns `false`
		//    MUST return `{ ok: false }` AND roll back pool (NEVER `{ ok: true }`)!
		const rejectCalls: Array<Record<string, unknown>> = [];
		const rejectSidecar = {
			accountId: "acc_a",
			backend: { kind: "direct_api" as const, provider: "anthropic" as const },
			model: "claude-sonnet-4-6",
			subProvider: null,
			status: "ready" as const,
			needsAccount: false,
			snapshotHistoryForSwitch: async () => ({ ok: true as const, history: [] }),
			applyAccountSelection: () => false,
		};
		const rejectRes = await applyTabAccountSelection(
			{ win: fakeWin },
			{
				tabId: "tab-r10-reject",
				accountId: "acc_b",
				backend: { kind: "direct_api", provider: "anthropic" },
				modelId: "claude-opus-4-6",
				subProvider: null,
			},
			{
				sidecarPool: {
					sidecarForTab: () => rejectSidecar as never,
					tabInventory: () => [],
					resumeFacts: () => [],
					recordTabSelection: (_w, _t, opts) => {
						rejectCalls.push(opts as unknown as Record<string, unknown>);
						return true;
					},
				},
			},
		);
		expect(rejectRes.ok).toBe(false);
		expect(rejectCalls.at(-1)?.rollback).toBe(true);
		expect(rejectCalls.at(-1)?.accountId).toBe("acc_a");

		// 3. P1-5: Failed initial launch on an originally empty (`needsAccount: true`, no prev account/model)
		//    tab MUST roll back pool to `{ accountId: null, modelId: null, rollback: true }` AND invalidate sidecar!
		const emptyRollbackCalls: Array<Record<string, unknown>> = [];
		const invalidatedIds: string[] = [];
		const emptyTabSidecar = {
			accountId: undefined,
			backend: undefined,
			model: undefined,
			subProvider: null,
			status: "waiting" as const,
			needsAccount: true,
			applyAccountSelection: () => true,
			waitForSwitchSettlement: async () => ({ ok: false, error: "initial launch failed" }),
			invalidateAccount: (id: string) => {
				invalidatedIds.push(id);
				return true;
			},
		};
		const emptyFailRes = await applyTabAccountSelection(
			{ win: fakeWin },
			{
				tabId: "tab-r10-empty-rollback",
				accountId: "acc_first",
				backend: { kind: "direct_api", provider: "anthropic" },
				modelId: "claude-sonnet-4-6",
				subProvider: null,
			},
			{
				sidecarPool: {
					sidecarForTab: () => emptyTabSidecar as never,
					tabInventory: () => [],
					resumeFacts: () => [],
					recordTabSelection: (_w, _t, opts) => {
						emptyRollbackCalls.push(opts as unknown as Record<string, unknown>);
						return true;
					},
				},
			},
		);
		expect(emptyFailRes.ok).toBe(false);
		expect(emptyRollbackCalls.at(-1)).toMatchObject({
			accountId: null,
			modelId: null,
			rollback: true,
		});
		expect(invalidatedIds).toEqual(["acc_first"]);

		// 4. P1-7: Rejected `busy` manual selection attempt MUST NOT increment `committedSelectionVersion`
		//    (so deferred failover for the same account is never wrongly cancelled!).
		const tabBusy = "tab-r10-busy-version";
		const versionBeforeBusy = currentCommittedSelectionVersion(tabBusy);
		const busyRes = await applyTabAccountSelection(
			{ win: fakeWin },
			{
				tabId: tabBusy,
				accountId: "acc_b",
				backend: { kind: "direct_api", provider: "anthropic" },
				modelId: "claude-opus-4-6",
				subProvider: null,
			},
			{
				sidecarPool: {
					sidecarForTab: () => rejectSidecar as never,
					tabInventory: () => [{ tabId: tabBusy, inFlight: true } as never],
					resumeFacts: () => [],
					recordTabSelection: () => true,
				},
			},
		);
		expect(busyRes.ok).toBe(false);
		expect(busyRes.error).toBe("busy");
		expect(currentCommittedSelectionVersion(tabBusy)).toBe(versionBeforeBusy);

		// A genuinely committed selection DOES increment `committedSelectionVersion`!
		const okSidecar = {
			...rejectSidecar,
			applyAccountSelection: () => true,
			waitForSwitchSettlement: async () => ({ ok: true }),
		};
		const committedRes = await applyTabAccountSelection(
			{ win: fakeWin },
			{
				tabId: tabBusy,
				accountId: "acc_b",
				backend: { kind: "direct_api", provider: "anthropic" },
				modelId: "claude-opus-4-6",
				subProvider: null,
			},
			{
				sidecarPool: {
					sidecarForTab: () => okSidecar as never,
					tabInventory: () => [],
					resumeFacts: () => [],
					recordTabSelection: () => true,
				},
			},
		);
		expect(committedRes.ok).toBe(true);
		expect(currentCommittedSelectionVersion(tabBusy)).toBe(versionBeforeBusy + 1);
	});
});

it.each([
	"insufficient_quota",
	"billing_hard_limit_reached",
	"HTTP_402",
	"payment_required",
	"spend_limit_reached",
	"usage_pricing_required",
])("routes %s to the core quota decision", code => {
	expect(classifyFallbackTrigger(code)).toBe("quota_exhausted");
});

it("resolves an older core's switch label from the registry and preserves it before the registry loads", async () => {
	const bridge = new AccountsCoreBridge(makeTempDir());
	const target = {
		...sampleAccount("second", { kind: "provider_cli", provider: "claude_code" }),
		label: "Claude Code",
		identity: { email: "second@example.test" },
	};
	const { client } = makeFakeCore();
	vi.spyOn(client, "call").mockResolvedValue({
		result: { action: "switch", accountId: target.id, label: target.label },
	});
	expect(await bridge.quotaDecision(client, "first")).toMatchObject({ displayIdentity: "Claude Code" });
	bridge.applySnapshotForTest({ accounts: [{ ...target, id: "first", identity: null }, target], revision: 1 });
	expect(await bridge.quotaDecision(client, "first")).toMatchObject({ displayIdentity: "second@example.test" });
});

it("selects a fresh lane's registered account before launch and publishes the label from Rust", async () => {
	const dir = makeTempDir();
	const fakeBin = path.join(dir, process.platform === "win32" ? "omp.cmd" : "omp");
	fs.writeFileSync(fakeBin, "", { mode: 0o700 });
	vi.stubEnv("PATH", dir + path.delimiter + process.env.PATH);
	const core = new CoreProcess({ binary: () => nativeBinPath("momo-core") });
	const bridge = new AccountsCoreBridge(dir);
	try {
		await core.call("ipc.start", { policy: IPC_POLICY, userData: dir });
		const add = async (label: string) =>
			(await core.call<{ account: RegisteredAccount }>("accounts.addOmp", { label, mode: "isolated" })).result
				.account.id;
		const current = await add("First");
		const next = await add("Second");
		for (const accountId of [current, next]) {
			// A new isolated profile starts with just the Claude seed model. Advertise
			// the matching Codex model as a real worker's live catalog would.
			expect(
				await bridge.syncOmpModels(
					core,
					[
						{
							id: "claude-sonnet-4-6",
							name: "Claude Sonnet 4.6",
							provider: "anthropic",
							subProvider: "anthropic",
							reasoning: true,
						},
						{
							id: "gpt-6.3-astra",
							name: "GPT 6.3 Astra",
							provider: "openai-codex",
							subProvider: "openai-codex",
							reasoning: true,
						},
					],
					accountId,
				),
			).toBe(true);
			await core.call("usage.ingestStock", {
				accountId,
				reports: [
					{
						provider: "openai-codex",
						fetchedAt: Date.now(),
						limits: [{ id: "5h", windowId: "5h", usedFraction: 0.1, resetsAt: Date.now() + 3600000 }],
					},
					{
						provider: "anthropic",
						fetchedAt: Date.now(),
						limits: [
							{
								id: "5h",
								windowId: "5h",
								usedFraction: accountId === current ? 1 : 0.2,
								resetsAt: Date.now() + 3600000,
							},
						],
					},
				],
			});
		}
		expect(await bridge.quotaDecision(core, current, "anthropic")).toMatchObject({
			action: "switch",
			accountId: next,
		});
		// Both profiles still have measured Codex headroom. A live credit rejection must
		// override that reading without cooling down the same profile's Anthropic route.
		const reject = (id: string) =>
			bridge.quotaDecision(
				core,
				id,
				"openai-codex",
				{ message: "Your workspace is out of credits. Add credits to continue." },
				{ model: "openai-codex/gpt-6.3-astra", phase: "error" },
			);
		const decisions = await Promise.all(Array.from({ length: 4 }, () => reject(current)));
		for (const decision of decisions) expect(decision).toMatchObject({ action: "switch", accountId: next });
		expect(await reject(next)).toMatchObject({ action: "stop" });
		const desktop = { caller: { key: "w1", window: 1, connId: null, deviceId: null }, dir: "invoke" };
		const readPolicy = () =>
			core.call<{ value: { config: OrchestrationConfig; revision: number } }>("ipc.call", {
				...desktop,
				channel: "orchestration:get",
				args: [],
			});
		const before = (await readPolicy()).result.value;
		expect(before.config.rotateOnUsageLimit).toBe(true);
		const saved = await core.call("ipc.call", {
			...desktop,
			channel: "orchestration:update",
			args: [
				{
					config: { ...before.config, rotateOnUsageLimit: false, rotationStrategy: "drain" },
					expectedRevision: before.revision,
				},
			],
		});
		expect(saved.result).toMatchObject({ value: { ok: true } });
		await core.stop();
		await core.call("ipc.start", { policy: IPC_POLICY, userData: dir });
		expect((await readPolicy()).result.value.config.rotateOnUsageLimit).toBe(true);
		expect((await readPolicy()).result.value.config.rotationStrategy).toBe("drain");
		expect(await bridge.quotaDecision(core, current, "anthropic")).toMatchObject({
			action: "switch",
			accountId: next,
		});
		const changed = new Promise<unknown>(resolve => core.on("sidecar.agentBackend", resolve));
		const tab = "quota-start";
		const opened = core.call("sidecar.open", {
			tab,
			seq: 1,
			cwd: dir,
			fresh: true,
			accountId: current,
			subProvider: "anthropic",
			backend: { kind: "omp" },
		});
		void opened.catch(() => {});
		await core.call("sidecar.start", { tab, seq: 2 });
		expect(await changed).toMatchObject({
			accountId: next,
			quotaSwitchLabel: `Isolated OMP profile · #${next.slice(-6)}`,
		});
		await core.call("sidecar.dispose", { tab, seq: 3 });
		await opened;
	} finally {
		await core.stop();
		vi.unstubAllEnvs();
	}
});

describe("AccountsCoreBridge new-session & worker rotation (quota / drain / Antigravity pools)", () => {
	const HOUR = 60 * 60 * 1000;
	const DAY = 24 * HOUR;
	const claudeBackend = { kind: "provider_cli" as const, provider: "claude_code" as const };
	const agyBackend = { kind: "provider_cli" as const, provider: "antigravity" as const };

	it("rotates a worker and coordinator onto the target provider's own model binding", () => {
		const bridge = new AccountsCoreBridge(makeTempDir());
		const modelId = "gpt-test";
		const cli = sampleAccount("cli", { kind: "provider_cli", provider: "codex" }, { modelId });
		const omp = sampleAccount("omp", { kind: "omp" }, { modelId, subProvider: "openai-codex" });
		omp.cachedModels.unshift({ ...omp.cachedModels[0], subProvider: "openrouter" });
		const api = sampleAccount("api", { kind: "direct_api", provider: "open_ai" }, { modelId });
		const otherModel = sampleAccount("other", api.backend, { modelId: "another-model" });
		const endpoint = { ...api, id: "endpoint", customBaseUrl: "https://example.test/v1" };
		const accounts = [cli, omp, api, otherModel, endpoint];
		const now = Date.now();
		for (const [source, target] of [
			[cli, omp],
			[omp, api],
			[api, cli],
		]) {
			const ref = { accountId: source.id, modelId, subProvider: source === omp ? "openai-codex" : null };
			bridge.applySnapshotForTest(
				{ accounts, revision: 1 },
				{
					revision: 1,
					config: {
						...emptyOrchestrationConfig(),
						rotationStrategy: "drain",
						worker: ref,
						defaultCoordinator: ref,
					},
				},
			);
			bridge.applyUsageSnapshotForTest({
				accountCount: accounts.length,
				generatedAtMs: now,
				sort: { key: "usage", order: "desc" },
				entries: accounts.map(a => ({
					key: a.id,
					accountId: a.id,
					accountLabel: a.id,
					provider: a === omp ? "openai-codex" : a.backend.kind === "omp" ? "omp" : a.backend.provider,
					backend: a.backend,
					state: { state: "ok" },
					windows: [],
					cooldownUntilMs: [cli, omp, api].includes(a) && a !== target ? now + HOUR : undefined,
				})),
			});
			const expected = {
				backend: target.backend,
				accountId: target.id,
				modelId,
				subProvider: target === omp ? "openai-codex" : null,
			};
			expect(bridge.workerSelection({ role: "worker", slot: 0 })).toMatchObject(expected);
			expect(bridge.defaultCoordinatorSelection()).toMatchObject(expected);
		}
	});

	it("picks highest remaining headroom, imminent-reset drain, and demotes >= 85% 5h hot accounts in quota mode", () => {
		const bridge = new AccountsCoreBridge(makeTempDir());
		const a = sampleAccount("acc_a", claudeBackend);
		const b = sampleAccount("acc_b", claudeBackend);
		const c = sampleAccount("acc_c", claudeBackend);
		bridge.applySnapshotForTest(
			{ accounts: [a, b, c], revision: 1 },
			{
				revision: 1,
				config: {
					...emptyOrchestrationConfig(),
					rotationStrategy: "quota",
					defaultCoordinator: { accountId: a.id, modelId: a.cachedModels[0].id },
					worker: { accountId: a.id, modelId: a.cachedModels[0].id },
				},
			},
		);
		const now = Date.now();
		const mkEntry = (id: string, u5: number, r5: number, u7: number, r7: number) => ({
			key: id,
			accountId: id,
			accountLabel: id,
			backend: claudeBackend,
			provider: "claude_code",
			state: { state: "ok" as const },
			fetchedAtMs: now,
			windows: [
				{
					id: "5h",
					kind: "five_hour" as const,
					label: "",
					used: u5,
					resetsAtMs: r5,
					durationMs: 5 * HOUR,
					status: "ok" as const,
				},
				{
					id: "7d",
					kind: "weekly" as const,
					label: "",
					used: u7,
					resetsAtMs: r7,
					durationMs: 7 * DAY,
					status: "ok" as const,
				},
			],
		});

		// 1. Same reset windows -> largest remaining headroom (`acc_b`: 80% left).
		bridge.applyUsageSnapshotForTest({
			accountCount: 3,
			generatedAtMs: now,
			sort: { key: "usage", order: "desc" },
			entries: [
				mkEntry("acc_a", 0.7, now + 4 * HOUR, 0.7, now + 5 * DAY),
				mkEntry("acc_b", 0.2, now + 4 * HOUR, 0.2, now + 5 * DAY),
				mkEntry("acc_c", 0.5, now + 4 * HOUR, 0.5, now + 5 * DAY),
			],
		});
		expect(bridge.defaultCoordinatorSelection()?.accountId).toBe("acc_b");
		expect(bridge.workerSelection({ role: "worker", slot: 0 })?.accountId).toBe("acc_b");

		// 2. Imminent reset with remaining quota (`acc_c`: 50% left resetting in 3h) wins over `acc_b` (90% left resetting in 6d).
		bridge.applyUsageSnapshotForTest({
			accountCount: 3,
			generatedAtMs: now,
			sort: { key: "usage", order: "desc" },
			entries: [
				mkEntry("acc_a", 0.3, now + 4 * HOUR, 0.3, now + 6 * DAY),
				mkEntry("acc_b", 0.1, now + 4 * HOUR, 0.1, now + 6 * DAY),
				mkEntry("acc_c", 0.3, now + 4 * HOUR, 0.5, now + 3 * HOUR),
			],
		});
		expect(bridge.defaultCoordinatorSelection()?.accountId).toBe("acc_c");
		expect(bridge.workerSelection({ role: "worker", slot: 0 })?.accountId).toBe("acc_c");

		// 3. Hot demotion: `acc_c` 5h >= 85% -> demoted behind cooler `acc_b`.
		bridge.applyUsageSnapshotForTest({
			accountCount: 3,
			generatedAtMs: now,
			sort: { key: "usage", order: "desc" },
			entries: [
				mkEntry("acc_a", 0.3, now + 4 * HOUR, 0.3, now + 6 * DAY),
				mkEntry("acc_b", 0.1, now + 4 * HOUR, 0.1, now + 6 * DAY),
				mkEntry("acc_c", 0.88, now + 4 * HOUR, 0.5, now + 3 * HOUR),
			],
		});
		expect(bridge.defaultCoordinatorSelection()?.accountId).toBe("acc_b");
	});

	it("stays on current account in drain mode until exhausted/cooldown, then switches by quota rank, and isolates Antigravity pools", () => {
		const bridge = new AccountsCoreBridge(makeTempDir());
		const a = sampleAccount("acc_a", claudeBackend);
		const b = sampleAccount("acc_b", claudeBackend);
		const c = sampleAccount("acc_c", claudeBackend);
		bridge.applySnapshotForTest(
			{ accounts: [a, b, c], revision: 1 },
			{
				revision: 1,
				config: {
					...emptyOrchestrationConfig(),
					rotationStrategy: "drain",
					defaultCoordinator: { accountId: a.id, modelId: a.cachedModels[0].id },
				},
			},
		);
		const now = Date.now();
		bridge.applyUsageSnapshotForTest({
			accountCount: 3,
			generatedAtMs: now,
			sort: { key: "usage", order: "desc" },
			entries: [
				{
					key: "acc_a",
					accountId: "acc_a",
					accountLabel: "A",
					backend: claudeBackend,
					provider: "claude_code",
					state: { state: "ok" },
					windows: [{ id: "5h", kind: "five_hour", label: "", used: 0.2, resetsAtMs: now + HOUR, status: "ok" }],
				},
				{
					key: "acc_b",
					accountId: "acc_b",
					accountLabel: "B",
					backend: claudeBackend,
					provider: "claude_code",
					state: { state: "ok" },
					cooldownUntilMs: now + HOUR,
					windows: [{ id: "5h", kind: "five_hour", label: "", used: 0.2, resetsAtMs: now + HOUR, status: "ok" }],
				},
				{
					key: "acc_c",
					accountId: "acc_c",
					accountLabel: "C",
					backend: claudeBackend,
					provider: "claude_code",
					state: { state: "no_data" },
					windows: [],
				},
			],
		});
		// Drain mode stays on `acc_a` while it still has headroom.
		expect([
			bridge.defaultCoordinatorSelection()?.accountId,
			bridge.defaultCoordinatorSelection()?.accountId,
		]).toEqual(["acc_a", "acc_a"]);

		// Once `acc_a` is in cooldown and `acc_b` is cooled down, Drain switches to `acc_c`.
		bridge.applyUsageSnapshotForTest({
			accountCount: 3,
			generatedAtMs: now,
			sort: { key: "usage", order: "desc" },
			entries: [
				{
					key: "acc_a",
					accountId: "acc_a",
					accountLabel: "A",
					backend: claudeBackend,
					provider: "claude_code",
					state: { state: "ok" },
					cooldownUntilMs: now + HOUR,
					windows: [
						{ id: "5h", kind: "five_hour", label: "", used: 1, resetsAtMs: now + HOUR, status: "exhausted" },
					],
				},
				{
					key: "acc_b",
					accountId: "acc_b",
					accountLabel: "B",
					backend: claudeBackend,
					provider: "claude_code",
					state: { state: "ok" },
					cooldownUntilMs: now + HOUR,
					windows: [{ id: "5h", kind: "five_hour", label: "", used: 0.2, resetsAtMs: now + HOUR, status: "ok" }],
				},
				{
					key: "acc_c",
					accountId: "acc_c",
					accountLabel: "C",
					backend: claudeBackend,
					provider: "claude_code",
					state: { state: "no_data" },
					windows: [],
				},
			],
		});
		expect(bridge.defaultCoordinatorSelection()?.accountId).toBe("acc_c");

		// Antigravity pool separation: Gemini exhausted on ag1 does NOT block Claude/GPT on ag1.
		const ag1 = {
			...sampleAccount("ag_1", agyBackend),
			cachedModels: [
				{
					id: "gemini-4-neon",
					name: "Gemini 4 Neon",
					provider: "google",
					reasoning: true,
					reasoningEfforts: ["high"],
				},
				{
					id: "claude-sonnet-4-6",
					name: "Claude Sonnet 4.6",
					provider: "anthropic",
					reasoning: true,
					reasoningEfforts: ["high"],
				},
			],
		};
		const ag2 = { ...ag1, id: "ag_2", label: "AG 2" };
		const agBridge = new AccountsCoreBridge(makeTempDir());
		agBridge.applySnapshotForTest(
			{ accounts: [ag1, ag2], revision: 1 },
			{
				revision: 1,
				config: {
					...emptyOrchestrationConfig(),
					rotationStrategy: "quota",
					defaultCoordinator: { accountId: "ag_1", modelId: "gemini-4-neon" },
					worker: { accountId: "ag_1", modelId: "claude-sonnet-4-6" },
				},
			},
		);
		agBridge.applyUsageSnapshotForTest({
			accountCount: 2,
			generatedAtMs: now,
			sort: { key: "usage", order: "desc" },
			entries: [
				{
					key: "ag_1",
					accountId: "ag_1",
					accountLabel: "AG 1",
					backend: agyBackend,
					provider: "antigravity",
					state: { state: "ok" },
					windows: [
						{
							id: "5h:gemini",
							kind: "five_hour",
							label: "",
							used: 1.0,
							resetsAtMs: now + HOUR,
							status: "exhausted",
							group: "Gemini",
						},
						{
							id: "5h:3p",
							kind: "five_hour",
							label: "",
							used: 0.1,
							resetsAtMs: now + 4 * HOUR,
							status: "ok",
							group: "Claude/GPT",
						},
					],
				},
				{
					key: "ag_2",
					accountId: "ag_2",
					accountLabel: "AG 2",
					backend: agyBackend,
					provider: "antigravity",
					state: { state: "no_data" },
					windows: [],
				},
			],
		});
		// Gemini coordinator skips exhausted ag_1 -> picks ag_2.
		expect(agBridge.defaultCoordinatorSelection()?.accountId).toBe("ag_2");
		// Claude worker uses Claude/GPT pool (10% used on ag_1) -> stays on ag_1!
		expect(agBridge.workerSelection({ role: "worker", slot: 0 })?.accountId).toBe("ag_1");
	});
	it("round-robins distinct role-pool models by slot in quota mode while quota-rotating each model's sibling accounts", () => {
		const bridge = new AccountsCoreBridge(makeTempDir());
		const opus = { modelId: "claude-opus-5-5" };
		const gemini = { modelId: "gemini-4-neon" };
		const cl1 = sampleAccount("cl_1", claudeBackend, opus);
		const cl2 = sampleAccount("cl_2", claudeBackend, opus);
		const ag1 = sampleAccount("ag_1", agyBackend, gemini);
		const ag2 = sampleAccount("ag_2", agyBackend, gemini);
		bridge.applySnapshotForTest(
			{ accounts: [cl1, cl2, ag1, ag2], revision: 1 },
			{
				revision: 1,
				config: {
					...emptyOrchestrationConfig(),
					rotationStrategy: "quota",
					defaultCoordinator: { accountId: cl1.id, ...opus },
					worker: { accountId: cl1.id, ...opus },
					roleAlternates: { worker: [{ accountId: ag1.id, ...gemini }] },
				},
			},
		);
		const now = Date.now();
		const mkEntry = (id: string, backend: typeof claudeBackend | typeof agyBackend, used: number) => ({
			key: id,
			accountId: id,
			accountLabel: id,
			backend,
			provider: backend.provider,
			state: { state: "ok" as const },
			fetchedAtMs: now,
			windows: [
				{
					id: "7d",
					kind: "weekly" as const,
					label: "",
					used,
					resetsAtMs: now + 5 * DAY,
					durationMs: 7 * DAY,
					status: "ok" as const,
				},
			],
		});
		// Gemini has more headroom than Opus on every account, which used to make quota mode pick Gemini forever.
		bridge.applyUsageSnapshotForTest({
			accountCount: 4,
			generatedAtMs: now,
			sort: { key: "usage", order: "desc" },
			entries: [
				mkEntry("cl_1", claudeBackend, 0.8),
				mkEntry("cl_2", claudeBackend, 0.5),
				mkEntry("ag_1", agyBackend, 0.3),
				mkEntry("ag_2", agyBackend, 0.05),
			],
		});
		const picks = [0, 1, 2, 3].map(slot => bridge.workerSelection({ role: "worker", slot }));
		expect(picks.map(pick => pick?.modelId)).toEqual([opus.modelId, gemini.modelId, opus.modelId, gemini.modelId]);
		// Within each model, quota rotation moves to the sibling account with the most headroom.
		expect(picks.map(pick => pick?.accountId)).toEqual(["cl_2", "ag_2", "cl_2", "ag_2"]);
	});
});

describe("AccountsCoreBridge worker pool distribution (headroom, running load, task nature)", () => {
	const HOUR = 60 * 60 * 1000;
	const DAY = 24 * HOUR;
	const claudeBackend = { kind: "provider_cli" as const, provider: "claude_code" as const };
	const agyBackend = { kind: "provider_cli" as const, provider: "antigravity" as const };
	type Window = { kind: "five_hour" | "weekly"; used: number; resetsInMs: number };
	const entry = (account: RegisteredAccount, windows: Window[], now: number) => ({
		key: account.id,
		accountId: account.id,
		accountLabel: account.id,
		backend: account.backend,
		provider: account.backend.kind === "provider_cli" ? account.backend.provider : "omp",
		state: { state: "ok" as const },
		fetchedAtMs: now,
		windows: windows.map(w => ({
			id: `${w.kind}`,
			kind: w.kind,
			label: "",
			used: w.used,
			resetsAtMs: now + w.resetsInMs,
			durationMs: w.kind === "five_hour" ? 5 * HOUR : 7 * DAY,
			status: w.used >= 1 ? ("exhausted" as const) : ("ok" as const),
		})),
	});
	const setup = (
		accounts: RegisteredAccount[],
		pool: Array<{ accountId: string; modelId: string }>,
		usage: Array<[RegisteredAccount, Window[]]>,
		rotationStrategy: "quota" | "drain" = "quota",
	) => {
		const bridge = new AccountsCoreBridge(makeTempDir());
		bridge.applySnapshotForTest(
			{ accounts, revision: 1 },
			{
				revision: 1,
				config: { ...withRoleModels(emptyOrchestrationConfig(), "worker", pool), rotationStrategy },
			},
		);
		const now = Date.now();
		const apply = (rows: Array<[RegisteredAccount, Window[]]>) =>
			bridge.applyUsageSnapshotForTest({
				accountCount: rows.length,
				generatedAtMs: now,
				sort: { key: "usage", order: "desc" },
				entries: rows.map(([account, windows]) => entry(account, windows, now)),
			});
		apply(usage);
		return { bridge, apply };
	};
	const claude = sampleAccount("claude", claudeBackend, { modelId: "claude-opus-5-5" });
	const agy = sampleAccount("agy", agyBackend, { modelId: "gemini-4-neon" });
	const pool = [
		{ accountId: claude.id, modelId: "claude-opus-5-5" },
		{ accountId: agy.id, modelId: "gemini-4-neon" },
	];
	// Both roomy: Claude's week resets in 6 days, Antigravity's 5h window in 1 hour. Measured by the time to reset
	// (the old drain score), Antigravity outranked Claude for every worker.
	const roomy: Array<[RegisteredAccount, Window[]]> = [
		[
			claude,
			[
				{ kind: "five_hour", used: 0.2, resetsInMs: 4 * HOUR },
				{ kind: "weekly", used: 0.2, resetsInMs: 6 * DAY },
			],
		],
		[agy, [{ kind: "five_hour", used: 0.2, resetsInMs: HOUR }]],
	];

	it("(a) spreads a burst over two roomy providers with different reset periods, and away from running load", () => {
		const { bridge } = setup([claude, agy], pool, roomy);
		const picks = [0, 1, 2, 3].map(slot => bridge.workerSelection({ role: "worker", slot })?.accountId);
		expect(picks.filter(id => id === claude.id)).toHaveLength(2);
		expect(picks.filter(id => id === agy.id)).toHaveLength(2);
		// The core's pre-flight and the launch of one open ask with the same route: the same model both times.
		expect(bridge.workerSelection({ role: "worker", slot: 1 })?.accountId).toBe(picks[1]);

		// Both roomy, Claude's turn at slot 0, but Claude already runs two workers: the next one goes to Antigravity.
		const busy = setup([claude, agy], pool, roomy).bridge;
		busy.setActiveWorkerSource(() => [{ accountId: claude.id }, { accountId: claude.id }]);
		expect(busy.workerSelection({ role: "worker", slot: 0 })?.accountId).toBe(agy.id);
		// Once Claude's finish (and the pick above is running), Claude is first again.
		busy.setActiveWorkerSource(() => [{ accountId: agy.id }]);
		expect(busy.workerSelection({ role: "worker", slot: 1 })?.accountId).toBe(claude.id);
		// Roomier than "roomy" earns nothing more: 90% left does not outrank 60% left with the turn on the latter.
		const capped = setup([claude, agy], pool, [
			[claude, [{ kind: "weekly", used: 0.4, resetsInMs: 6 * DAY }]],
			[agy, [{ kind: "five_hour", used: 0.1, resetsInMs: HOUR }]],
		]).bridge;
		expect(capped.workerSelection({ role: "worker", slot: 0 })?.accountId).toBe(claude.id);
		// Under "roomy" the difference counts: Claude at 20% left yields to Antigravity even on its turn.
		const short = setup([claude, agy], pool, [
			[claude, [{ kind: "weekly", used: 0.8, resetsInMs: 6 * DAY }]],
			[agy, [{ kind: "five_hour", used: 0.1, resetsInMs: HOUR }]],
		]).bridge;
		expect(short.workerSelection({ role: "worker", slot: 0 })?.accountId).toBe(agy.id);
	});

	it("(b) moves to the other roomy model when one runs low or is exhausted", () => {
		const { bridge, apply } = setup([claude, agy], pool, [
			[
				claude,
				[
					{ kind: "five_hour", used: 0.9, resetsInMs: 2 * HOUR },
					{ kind: "weekly", used: 0.3, resetsInMs: 6 * DAY },
				],
			],
			[agy, [{ kind: "five_hour", used: 0.3, resetsInMs: 3 * HOUR }]],
		]);
		// Claude's 5h window is hot (90%): every worker of the burst goes to Antigravity, even as its load grows.
		expect([0, 1, 2].map(slot => bridge.workerSelection({ role: "worker", slot })?.accountId)).toEqual([
			agy.id,
			agy.id,
			agy.id,
		]);
		// Claude exhausted: it is out whatever the load elsewhere.
		bridge.setActiveWorkerSource(() => Array.from({ length: 6 }, () => ({ accountId: agy.id })));
		apply([
			[claude, [{ kind: "five_hour", used: 1, resetsInMs: 2 * HOUR }]],
			[agy, [{ kind: "five_hour", used: 0.3, resetsInMs: 3 * HOUR }]],
		]);
		expect(bridge.workerSelection({ role: "worker", slot: 3 })?.accountId).toBe(agy.id);
		// Antigravity runs low and Claude recovers: the next worker switches to Claude.
		bridge.setActiveWorkerSource(() => []);
		apply([
			[claude, [{ kind: "weekly", used: 0.4, resetsInMs: 5 * DAY }]],
			[agy, [{ kind: "five_hour", used: 0.95, resetsInMs: 3 * HOUR }]],
		]);
		expect(bridge.workerSelection({ role: "worker", slot: 4 })?.accountId).toBe(claude.id);
	});

	it("(c) leans toward the model that suits the task while it has room, and falls back when it is short", () => {
		const flash = sampleAccount("flash", agyBackend, { modelId: "gemini-3-flash" });
		const naturePool = [
			{ accountId: claude.id, modelId: "claude-opus-5-5" },
			{ accountId: flash.id, modelId: "gemini-3-flash" },
		];
		const even: Array<[RegisteredAccount, Window[]]> = [
			[claude, [{ kind: "weekly", used: 0.2, resetsInMs: 6 * DAY }]],
			[flash, [{ kind: "five_hour", used: 0.2, resetsInMs: HOUR }]],
		];
		// Equal room: the slot's turn would pick the second model; a complex task goes to Opus, a light one to Flash.
		expect(
			setup([claude, flash], naturePool, even).bridge.workerSelection({ role: "worker", slot: 1, nature: "complex" })
				?.accountId,
		).toBe(claude.id);
		expect(
			setup([claude, flash], naturePool, even).bridge.workerSelection({ role: "worker", slot: 0, nature: "light" })
				?.accountId,
		).toBe(flash.id);
		// Without a nature the Fast helper role leans light.
		const helper = setup([claude, flash], [], even).bridge;
		helper.applySnapshotForTest(
			{ accounts: [claude, flash], revision: 2 },
			{ revision: 2, config: withRoleModels(emptyOrchestrationConfig(), "fastHelper", naturePool) },
		);
		expect(helper.workerSelection({ role: "fastHelper", slot: 0 })?.accountId).toBe(flash.id);
		// The preference never beats real headroom: Opus is hot, the complex task goes to Flash.
		const hot = setup([claude, flash], naturePool, [
			[claude, [{ kind: "five_hour", used: 0.9, resetsInMs: 2 * HOUR }]],
			[flash, [{ kind: "five_hour", used: 0.3, resetsInMs: HOUR }]],
		]).bridge;
		expect(hot.workerSelection({ role: "worker", slot: 0, nature: "complex" })?.accountId).toBe(flash.id);
		// Nor running load: Opus roomy but busy with three workers, the complex task goes to Flash.
		const busy = setup([claude, flash], naturePool, even).bridge;
		busy.setActiveWorkerSource(() => Array.from({ length: 3 }, () => ({ accountId: claude.id })));
		expect(busy.workerSelection({ role: "worker", slot: 0, nature: "complex" })?.accountId).toBe(flash.id);
	});

	it("(d) rotates the chosen model's sibling accounts by quota or drain", () => {
		const low = sampleAccount("claude_low", claudeBackend, { modelId: "claude-opus-5-5" });
		const high = sampleAccount("claude_high", claudeBackend, { modelId: "claude-opus-5-5" });
		const siblingPool = [
			{ accountId: low.id, modelId: "claude-opus-5-5" },
			{ accountId: agy.id, modelId: "gemini-4-neon" },
		];
		const usage: Array<[RegisteredAccount, Window[]]> = [
			[low, [{ kind: "weekly", used: 0.7, resetsInMs: 5 * DAY }]],
			[high, [{ kind: "weekly", used: 0.1, resetsInMs: 5 * DAY }]],
			[agy, [{ kind: "five_hour", used: 0.7, resetsInMs: 3 * HOUR }]],
		];
		// Claude's best account has 90% left (Antigravity 30%), so Claude is chosen; quota rotation hands it the roomier sibling.
		const quota = setup([low, high, agy], siblingPool, usage, "quota").bridge;
		expect(quota.workerSelection({ role: "worker", slot: 0 })).toMatchObject({
			accountId: high.id,
			modelId: "claude-opus-5-5",
		});
		// Drain keeps the configured account while it has quota left.
		const drain = setup([low, high, agy], siblingPool, usage, "drain").bridge;
		expect(drain.workerSelection({ role: "worker", slot: 0 })?.accountId).toBe(low.id);
		// Drain moves to the sibling once the configured account is spent.
		const spent = setup(
			[low, high, agy],
			siblingPool,
			[[low, [{ kind: "weekly", used: 1, resetsInMs: 5 * DAY }]], ...usage.slice(1)],
			"drain",
		).bridge;
		expect(spent.workerSelection({ role: "worker", slot: 0 })?.accountId).toBe(high.id);
	});

	it("keeps a worker pinned to a backend on its pool's model of it, never the account's first cached model", () => {
		const codexBackend = { kind: "provider_cli" as const, provider: "codex" as const };
		const codex = sampleAccount("codex", codexBackend, { modelId: "gpt-6.2-sol" });
		codex.cachedModels.push({ ...codex.cachedModels[0], id: "gpt-6.2-astra", name: "gpt-6.2-astra" });
		const astraPool = [
			{ accountId: claude.id, modelId: "claude-opus-5-5" },
			{ accountId: codex.id, modelId: "gpt-6.2-astra" },
		];
		const { bridge } = setup([claude, codex], astraPool, [
			[claude, [{ kind: "five_hour", used: 0.2, resetsInMs: 4 * HOUR }]],
			[codex, [{ kind: "five_hour", used: 0.2, resetsInMs: 4 * HOUR }]],
		]);
		// The trap: the codex account's default is its first cached model, which the pool never names.
		expect(bridge.defaultSelectionFor(codexBackend)?.modelId).toBe("gpt-6.2-sol");
		// Whatever the unpinned pick is now (the pre-flight's pick expired, the loads moved), a launch pinned to the
		// backend the pre-flight checked runs the pool's model of that backend.
		for (const slot of [0, 1, 2, 3]) {
			bridge.workerSelection({ role: "worker", slot });
			expect(bridge.workerSelection({ role: "worker", slot }, codexBackend)).toMatchObject({
				accountId: codex.id,
				backend: codexBackend,
				modelId: "gpt-6.2-astra",
			});
			expect(bridge.workerSelection({ role: "worker", slot }, claudeBackend)).toMatchObject({
				accountId: claude.id,
				modelId: "claude-opus-5-5",
			});
		}
		expect(bridge.resolveRoleSelection("worker", codexBackend)?.modelId).toBe("gpt-6.2-astra");
		// Both of the pool's models of the pinned backend spent: still the pool's model, not the account default.
		const spent = setup([claude, codex], astraPool, [
			[claude, [{ kind: "five_hour", used: 0.2, resetsInMs: 4 * HOUR }]],
			[codex, [{ kind: "five_hour", used: 1, resetsInMs: 4 * HOUR }]],
		]).bridge;
		expect(spent.workerSelection({ role: "worker", slot: 0 }, codexBackend)?.modelId).toBe("gpt-6.2-astra");
	});
});
