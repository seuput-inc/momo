import * as fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ACCOUNTS_CHANGED, ORCHESTRATION_CHANGED, TABS_SET_SELECTION } from "../shared/account-channels";
import { parseAccountsAddCliStartResponse, parseAccountsListResponse } from "../shared/accounts";
import { DEFAULT_AGENT_BACKEND_PREF } from "../shared/agent-backend-channels";
import { applyTabAccountSelection, registerAccountsIpc } from "./accounts-ipc";
import { AccountsStore } from "./accounts-store";
import type { SecretBox } from "./secret-files";
import { SidecarManager } from "./sidecar";
import { resolveEffectiveBackend } from "./sidecar-factory";
import type { SidecarLike } from "./sidecar-types";
import type { IpcCaller, IpcRegistry } from "./web/ipc-registry";

const tempDirs: string[] = [];

function makeTempDir(): string {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-accounts-store-"));
	tempDirs.push(dir);
	return dir;
}

/** Deterministic reversible test SecretBox that never writes raw plaintext. */
function makeTestSecretBox(available = true): SecretBox {
	const xor = (buf: Buffer) => Buffer.from(buf.map(byte => byte ^ 0x5a));
	return {
		available: () => available,
		blocked: () => null,
		encrypt: text => xor(Buffer.from(`ENC::${text}`, "utf8")),
		decrypt: data => {
			const decoded = xor(data).toString("utf8");
			if (!decoded.startsWith("ENC::")) throw new Error("corrupt ciphertext");
			return decoded.slice(5);
		},
	};
}

function makeHostProbe(opts?: { claudeInstalled?: boolean; claudeHostLogin?: boolean; ompInstalled?: boolean }) {
	return async () => ({
		clis: [
			{
				backend: { kind: "provider_cli" as const, provider: "claude_code" as const },
				installed: opts?.claudeInstalled ?? true,
				version: "2.0.0",
				hasExistingHostLogin: opts?.claudeHostLogin ?? true,
			},
			{
				backend: { kind: "provider_cli" as const, provider: "codex" as const },
				installed: true,
				version: "0.50.0",
				hasExistingHostLogin: false,
			},
		],
		ompInstalled: opts?.ompInstalled ?? true,
		ompVersion: opts?.ompInstalled === false ? null : "19.2.0",
	});
}

afterEach(() => {
	while (tempDirs.length > 0) {
		const dir = tempDirs.pop();
		if (dir) fs.rmSync(dir, { recursive: true, force: true });
	}
});

describe("AccountsStore", () => {
	it("starts with 0 accounts on a fresh install and never auto-registers host CLIs or env keys", async () => {
		const dir = makeTempDir();
		const store = new AccountsStore({
			userDataDir: dir,
			secretBox: makeTestSecretBox(),
			legacyPrefs: () => ({}),
			hasPriorMomoHistory: () => false,
			probeHostFn: makeHostProbe({ claudeInstalled: true, claudeHostLogin: true, ompInstalled: true }),
		});

		expect(store.loadError).toBeNull();
		expect(store.list().accounts).toEqual([]);
		expect(store.hasRegisteredAccounts()).toBe(false);
		expect(store.defaultCoordinatorBackend()).toBeUndefined();
		expect(store.defaultCoordinatorSelection()).toBeUndefined();

		// Passive host probe must NEVER register accounts.
		const probed = await store.probeHost();
		expect(probed.clis[0]?.installed).toBe(true);
		expect(store.list().accounts).toEqual([]);
	});

	it("migrates explicit legacy backend and v0.1.0 default-OMP upgraded users without touching fresh installs", () => {
		const explicitDir = makeTempDir();
		const explicitStore = new AccountsStore({
			userDataDir: explicitDir,
			secretBox: makeTestSecretBox(),
			legacyPrefs: () => ({
				[DEFAULT_AGENT_BACKEND_PREF]: { kind: "provider_cli", provider: "codex" },
				firstRunComplete: true,
			}),
		});
		const explicitAccounts = explicitStore.list().accounts;
		expect(explicitAccounts).toHaveLength(1);
		expect(explicitAccounts[0]?.backend).toEqual({ kind: "provider_cli", provider: "codex" });
		expect(explicitAccounts[0]?.storage).toEqual({ kind: "managed_cli_home", isolated: false });
		expect(explicitStore.getOrchestration().config.defaultCoordinator?.accountId).toBe(explicitAccounts[0]?.id);

		// v0.1.0 upgraded user who never set defaultAgentBackend but has prior session history -> default OMP.
		const v010Dir = makeTempDir();
		const v010Store = new AccountsStore({
			userDataDir: v010Dir,
			secretBox: makeTestSecretBox(),
			legacyPrefs: () => ({ lastSeenVersion: "0.1.0" }),
			hasPriorMomoHistory: () => true,
		});
		expect(v010Store.list().accounts).toHaveLength(1);
		expect(v010Store.list().accounts[0]?.backend).toEqual({ kind: "omp" });
		expect(v010Store.list().accounts[0]?.storage).toEqual({ kind: "omp_profile", isolated: false });
	});

	it("preserves and quarantines a corrupt accounts.json without running migration or overwriting it", () => {
		const dir = makeTempDir();
		const accountsPath = path.join(dir, "accounts.json");
		const corruptRaw = "{ not valid json !!!";
		fs.writeFileSync(accountsPath, corruptRaw, "utf8");

		const store = new AccountsStore({
			userDataDir: dir,
			secretBox: makeTestSecretBox(),
			legacyPrefs: () => ({ firstRunComplete: true }),
			now: () => 1700000000000,
		});

		expect(store.loadError).toContain("corrupt");
		expect(store.list().accounts).toEqual([]);
		// Original corrupt file must stay untouched and a quarantine backup must exist.
		expect(fs.readFileSync(accountsPath, "utf8")).toBe(corruptRaw);
		expect(fs.existsSync(path.join(dir, "accounts.json.corrupt.1700000000000"))).toBe(true);
		// Mutations refuse while corrupt registry is unresolved so nothing clobbers user data.
		expect(store.addOmp({ label: "OMP", mode: "isolated" }).ok).toBe(false);
	});

	it("encrypts API keys via SecretBox (never plaintext on disk) and fails closed when encryption is unavailable", () => {
		const rawKey = "AIzaSySecretTestKey1234567890";

		// Fail closed when SecretBox is unavailable.
		const unavailableDir = makeTempDir();
		const closedStore = new AccountsStore({
			userDataDir: unavailableDir,
			secretBox: makeTestSecretBox(false),
		});
		const denied = closedStore.addApi({
			backend: { kind: "direct_api", provider: "google" },
			label: "Gemini Blocked",
			apiKey: rawKey,
		});
		expect(denied.ok).toBe(false);
		expect(closedStore.list().accounts).toEqual([]);
		expect(fs.existsSync(path.join(unavailableDir, "account-secrets"))).toBe(false);
		expect(fs.existsSync(path.join(unavailableDir, "account-secrets.json"))).toBe(false);

		// Encrypted storage when SecretBox is available.
		const dir = makeTempDir();
		const store = new AccountsStore({
			userDataDir: dir,
			secretBox: makeTestSecretBox(true),
		});
		const added = store.addApi({
			backend: { kind: "direct_api", provider: "google" },
			label: "Gemini Direct",
			apiKey: rawKey,
		});
		expect(added.ok).toBe(true);
		const accountId = added.account!.id;
		expect(store.hasSecret(accountId)).toBe(true);

		// Raw API key must NEVER appear in accounts.json, wire output, OR the encrypted secret file.
		expect(fs.readFileSync(path.join(dir, "accounts.json"), "utf8")).not.toContain(rawKey);
		expect(JSON.stringify(store.list())).not.toContain(rawKey);
		const secretFile = path.join(dir, "account-secrets", `${accountId}.bin`);
		expect(fs.existsSync(secretFile)).toBe(true);
		expect(fs.readFileSync(secretFile, "utf8")).not.toContain(rawKey);
		expect(fs.existsSync(path.join(dir, "account-secrets.json"))).toBe(false);

		// Wire schema round-trip accepts `{ kind: "direct_api", provider: "google" }` and Rust Core's optional `loginId`.
		const parsed = parseAccountsListResponse(JSON.parse(JSON.stringify(store.list())));
		expect(parsed.accounts[0]?.backend).toEqual({ kind: "direct_api", provider: "google" });
		expect(
			parseAccountsAddCliStartResponse({
				status: "completed",
				account: parsed.accounts[0],
			}).loginId,
		).toBeUndefined();

		// Runtime env resolution decrypts the key into GEMINI_API_KEY strictly in main.
		const selection = store.defaultCoordinatorSelection();
		expect(selection?.accountId).toBe(accountId);
		expect(selection?.env.GEMINI_API_KEY).toBe(rawKey);
	});

	it("reports truthful CLI login pending/error/cancel states and truthful verify statuses", async () => {
		const dir = makeTempDir();
		let claudeInstalled = false;
		const claudeHostLogin = false;
		let ompInstalled = false;

		const store = new AccountsStore({
			userDataDir: dir,
			secretBox: makeTestSecretBox(true),
			probeHostFn: async () => makeHostProbe({ claudeInstalled, claudeHostLogin, ompInstalled })(),
			cliLoginStarter: async () => ({
				authUrl: "https://example.invalid/login",
				completed: false,
			}),
		});

		// Missing CLI binary -> error (never fabricated ready).
		const missing = await store.addCliStart({
			backend: { kind: "provider_cli", provider: "claude_code" },
			label: "Claude Missing",
			mode: "fresh_login",
		});
		expect(missing.status).toBe("error");
		expect(store.list().accounts).toEqual([]);

		// Binary installed, no host login -> import_host fails truthfully.
		claudeInstalled = true;
		const noHost = await store.addCliStart({
			backend: { kind: "provider_cli", provider: "claude_code" },
			label: "Claude Host",
			mode: "import_host",
		});
		expect(noHost.status).toBe("error");

		// Fresh login with empty directory -> pending with authUrl (NOT completed/ready!).
		const pending = await store.addCliStart({
			backend: { kind: "provider_cli", provider: "claude_code" },
			label: "Claude Isolated",
			mode: "fresh_login",
		});
		expect(pending.status).toBe("pending");
		expect(pending.account).toBeNull();
		expect(pending.authUrl).toBe("https://example.invalid/login");
		expect(store.list().accounts).toEqual([]);

		// Cancel cleans up the pending login.
		expect(pending.loginId).toBeTruthy();
		expect(store.addCliCancel(pending.loginId!)).toEqual({ ok: true });
		expect(store.addCliCancel(pending.loginId!)).toEqual({ ok: false });

		// Start another fresh login and complete it without credentials -> marked needs_auth; verify confirms needs_auth.
		const pending2 = await store.addCliStart({
			backend: { kind: "provider_cli", provider: "claude_code" },
			label: "Claude Unauthed",
			mode: "fresh_login",
		});
		expect(pending2.loginId).toBeTruthy();
		const completed = store.completeCliLogin(pending2.loginId!);
		expect(completed.ok).toBe(true);
		expect(completed.account?.status).toEqual({ state: "needs_auth" });

		const verifiedUnauthed = await store.verify(completed.account!.id);
		expect(verifiedUnauthed.account?.status).toEqual({ state: "needs_auth" });

		// Write real isolated credential file -> verify becomes ready.
		fs.writeFileSync(path.join(dir, "accounts", completed.account!.id, ".credentials.json"), "{}", "utf8");
		const verifiedReady = await store.verify(completed.account!.id);
		expect(verifiedReady.account?.status).toEqual({ state: "ready" });

		// Uninstall binary -> verify becomes binary_missing.
		claudeInstalled = false;
		const verifiedMissing = await store.verify(completed.account!.id);
		expect(verifiedMissing.account?.status).toEqual({ state: "binary_missing" });

		// OMP verify checks ompInstalled truthfully.
		const omp = store.addOmp({ label: "OMP", mode: "isolated" });
		const verifiedOmpMissing = await store.verify(omp.account!.id);
		expect(verifiedOmpMissing.account?.status).toEqual({ state: "binary_missing" });
		ompInstalled = true;
		const verifiedOmpReady = await store.verify(omp.account!.id);
		expect(verifiedOmpReady.account?.status).toEqual({ state: "ready" });
	});

	it("prunes dangling orchestration refs when an account is disabled and resolves role/fallback helpers", async () => {
		const dir = makeTempDir();
		const store = new AccountsStore({
			userDataDir: dir,
			secretBox: makeTestSecretBox(true),
			probeHostFn: makeHostProbe({ claudeInstalled: true, claudeHostLogin: true }),
			cliLoginStarter: async () => ({ completed: true }),
		});

		const personal = await store.addCliStart({
			backend: { kind: "provider_cli", provider: "claude_code" },
			label: "Claude Personal",
			mode: "fresh_login",
		});
		const work = await store.addCliStart({
			backend: { kind: "provider_cli", provider: "claude_code" },
			label: "Claude Work",
			mode: "fresh_login",
		});
		const gemini = store.addApi({
			backend: { kind: "direct_api", provider: "google" },
			label: "Gemini Direct",
			apiKey: "test-gemini-key",
		});

		const personalId = personal.account!.id;
		const workId = work.account!.id;
		const geminiId = gemini.account!.id;

		store.updateOrchestration({
			defaultCoordinator: { accountId: personalId, modelId: "claude-sonnet-4-6", subProvider: null },
			worker: { accountId: workId, modelId: "claude-opus-4-6", subProvider: null },
			review: null,
			fastHelper: { accountId: geminiId, modelId: "gemini-2.5-flash", subProvider: null },
			fallback: {
				enabled: true,
				triggers: ["rate_limit", "quota_exhausted"],
				defaultChain: [
					{ accountId: workId, modelId: "claude-sonnet-4-6", subProvider: null },
					{ accountId: geminiId, modelId: "gemini-2.5-pro", subProvider: null },
				],
				roleChains: {
					worker: [{ accountId: workId, modelId: "claude-opus-4-6", subProvider: null }],
				},
			},
		});

		// Runtime helpers read OrchestrationConfig directly (review inherits defaultCoordinator).
		expect(store.resolveRoleSelection("worker")?.accountId).toBe(workId);
		expect(store.resolveRoleSelection("worker")?.env.CLAUDE_CONFIG_DIR).toContain(workId);
		expect(store.resolveRoleSelection("review")?.accountId).toBe(personalId);
		expect(store.resolveFallbackChain().map(item => item.accountId)).toEqual([workId, geminiId]);

		// Disabling `work` prunes dangling role & fallback refs immediately.
		const disabled = store.update({ id: workId, enabled: false });
		expect(disabled.ok).toBe(true);
		const orch = store.getOrchestration().config;
		expect(orch.worker).toBeNull();
		expect(orch.fallback.defaultChain.map(ref => ref.accountId)).toEqual([geminiId]);
		expect(orch.fallback.roleChains.worker).toBeUndefined();
		// Worker now inherits defaultCoordinator (`personal`).
		expect(store.resolveRoleSelection("worker")?.accountId).toBe(personalId);
	});
});

describe("Zero-account startup deferral (P0-1)", () => {
	it("defers SidecarManager startup into waiting/needs_account for fresh, web, restored, and explicit-backend tabs when 0 accounts exist", async () => {
		// Fresh, web, restored, AND explicit-backend local tabs must all defer when 0 accounts exist.
		expect(
			resolveEffectiveBackend(undefined, {
				fresh: true,
				hasRegisteredAccounts: false,
				detectedDefault: { kind: "provider_cli", provider: "claude_code" },
			}),
		).toBeUndefined();
		expect(
			resolveEffectiveBackend(
				{ kind: "omp" },
				{
					fresh: false,
					web: true,
					hasRegisteredAccounts: false,
				},
			),
		).toBeUndefined();
		expect(
			resolveEffectiveBackend(
				{ kind: "provider_cli", provider: "codex" },
				{
					fresh: false,
					hasRegisteredAccounts: false,
				},
			),
		).toBeUndefined();

		const ompResolver = vi.fn(async () => ({ ok: false as const, error: "must not be called" }));
		const sc = new SidecarManager({
			cwd: os.tmpdir(),
			fresh: false,
			deferUntilAccount: true,
			omp: ompResolver,
		});
		expect(sc.needsAccount).toBe(true);

		sc.start();
		expect(sc.status).toBe("waiting");
		expect(sc.statusPayload.message).toBe("needs_account");
		expect(ompResolver).not.toHaveBeenCalled();

		// Even restored tabs calling restart(cwd, resumeSessionPath) must stay deferred when 0 accounts exist.
		sc.restart(os.tmpdir(), "/tmp/fake-session.jsonl");
		expect(sc.status).toBe("waiting");
		expect(sc.statusPayload.message).toBe("needs_account");
		expect(ompResolver).not.toHaveBeenCalled();

		const woke = await sc.wake();
		expect(woke).toEqual({ woke: false, status: "waiting", cwd: os.tmpdir() });
		expect(ompResolver).not.toHaveBeenCalled();

		// Host auto-detection must NOT bypass the clean-slate gate.
		expect(sc.adoptDefaultBackend({ kind: "provider_cli", provider: "claude_code" })).toBe(false);
		expect(sc.needsAccount).toBe(true);
		sc.dispose();
	});
});

describe("registerAccountsIpc (P0-3 & P1-8)", () => {
	it("validates tab existence, real running/busy state, setTabBackend failure, account propagation, and broadcasts", async () => {
		const dir = makeTempDir();
		const store = new AccountsStore({
			userDataDir: dir,
			secretBox: makeTestSecretBox(true),
			probeHostFn: makeHostProbe({ claudeInstalled: true, claudeHostLogin: true }),
			cliLoginStarter: async () => ({ completed: true }),
		});
		const personal = await store.addCliStart({
			backend: { kind: "provider_cli", provider: "claude_code" },
			label: "Claude Personal",
			mode: "fresh_login",
		});
		const gemini = store.addApi({
			backend: { kind: "direct_api", provider: "google" },
			label: "Gemini Direct",
			apiKey: "secret-key",
		});

		const handlers = new Map<string, (caller: IpcCaller, ...args: unknown[]) => unknown>();
		const ipc = {
			handle: (channel: string, handler: (caller: IpcCaller, ...args: unknown[]) => unknown) => {
				handlers.set(channel, handler);
			},
		} as unknown as IpcRegistry;

		const broadcasts: Array<{ channel: string; data: unknown }> = [];
		let tabInFlight = false;
		let setTabBackendResult = true;
		const applyAccountSelection = vi.fn(() => false);
		const rpcCommand = vi.fn(async () => ({ success: true }));
		const fakeSidecar: Partial<SidecarLike> = {
			status: "ready",
			backend: { kind: "provider_cli", provider: "claude_code" },
			accountId: personal.account!.id,
			needsAccount: false,
			applyAccountSelection,
			rpcClient: { command: rpcCommand } as unknown as SidecarLike["rpcClient"],
		};

		const sidecarMap = new Map<string, SidecarLike>([["tab-1", fakeSidecar as SidecarLike]]);
		registerAccountsIpc(ipc, {
			accountsStore: store,
			sidecarPool: {
				sidecarForTab: (_win, tabId) => sidecarMap.get(tabId) ?? null,
				setTabBackend: () => setTabBackendResult,
				tabInventory: () => [{ tabId: "tab-1", inFlight: tabInFlight } as never],
				resumeFacts: () => [],
			},
			broadcast: (channel, data) => broadcasts.push({ channel, data }),
		});

		const caller = { win: { id: 1 } } as unknown as IpcCaller;
		const setSelection = handlers.get(TABS_SET_SELECTION)!;

		// 1. Missing tab -> ok: false (NEVER ok: true for nonexistent tab!).
		const missingRes = await setSelection(caller, {
			tabId: "tab-does-not-exist",
			accountId: personal.account!.id,
			modelId: "claude-sonnet-4-6",
		});
		expect(missingRes).toEqual({ ok: false, error: "Tab not found" });

		// 2. Real running/streaming tab -> ok: false, error: "busy" (even for same-account switch!).
		tabInFlight = true;
		const busyRes = await setSelection(caller, {
			tabId: "tab-1",
			accountId: personal.account!.id,
			modelId: "claude-opus-4-6",
		});
		expect(busyRes).toEqual({ ok: false, error: "busy" });
		tabInFlight = false;

		// 3. Cross-backend switch respects setTabBackend returning false and NEVER mutates sidecar before pool accepts.
		setTabBackendResult = false;
		const failedSwitch = await setSelection(caller, {
			tabId: "tab-1",
			accountId: gemini.account!.id,
			modelId: "gemini-2.5-pro",
		});
		expect(failedSwitch).toEqual({ ok: false, error: "Failed to switch tab backend" });
		expect(applyAccountSelection).not.toHaveBeenCalled();
		setTabBackendResult = true;

		// 4. Successful cross-backend switch propagates full accountId, raw Direct API model ID (no provider prefix!), and decrypted env.
		const okSwitch = await setSelection(caller, {
			tabId: "tab-1",
			accountId: gemini.account!.id,
			modelId: "gemini-2.5-pro",
		});
		expect(okSwitch).toEqual({ ok: true, error: null });
		expect(applyAccountSelection).toHaveBeenLastCalledWith(
			expect.objectContaining({
				accountId: gemini.account!.id,
				backend: { kind: "direct_api", provider: "google" },
				model: "gemini-2.5-pro",
				subProvider: null,
				env: expect.objectContaining({ GEMINI_API_KEY: "secret-key" }),
			}),
		);

		// 5. Same-account model switch calls set_model and fails closed on rejection.
		rpcCommand.mockResolvedValueOnce({ success: false, error: "model unavailable" } as never);
		const rejectedModel = await setSelection(caller, {
			tabId: "tab-1",
			accountId: personal.account!.id,
			modelId: "claude-opus-4-6",
		});
		expect(rejectedModel).toEqual({ ok: false, error: "model unavailable" });

		// 6. Disabling an account broadcasts BOTH accounts:changed AND orchestration:changed across windows.
		const updateHandler = handlers.get("accounts:update")!;
		await updateHandler(caller, { id: personal.account!.id, enabled: false });
		expect(broadcasts.some(b => b.channel === ACCOUNTS_CHANGED)).toBe(true);
		expect(broadcasts.some(b => b.channel === ORCHESTRATION_CHANGED)).toBe(true);
	});

	it("handles tabs.ipcPort.setSelection on deferred first tabs and Rust Core payloads without accountsStore", async () => {
		const applyAccountSelection = vi.fn(() => true);
		const setTabBackend = vi.fn(() => true);
		const deferredSidecar: Partial<SidecarLike> = {
			status: "waiting",
			backend: undefined,
			accountId: undefined,
			needsAccount: true,
			applyAccountSelection,
			rpcClient: null,
		};
		const caller = { win: { id: 7 } } as unknown as IpcCaller;

		// Direct API payload from Rust Core (no accountsStore needed after merge) -> raw native model ID `gpt-5.4`.
		const res = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-first",
				accountId: "acct_openai_1",
				backend: { kind: "direct_api", provider: "open_ai" },
				modelId: "gpt-5.4",
				subProvider: null,
			},
			{
				sidecarPool: {
					sidecarForTab: (_win, id) => (id === "tab-first" ? (deferredSidecar as SidecarLike) : null),
					setTabBackend,
					tabInventory: () => [],
					resumeFacts: () => [],
				},
			},
		);
		expect(res).toEqual({ ok: true, error: null });
		expect(setTabBackend).toHaveBeenCalledWith(caller.win, "tab-first", { kind: "direct_api", provider: "open_ai" });
		expect(applyAccountSelection).toHaveBeenCalledWith(
			expect.objectContaining({
				accountId: "acct_openai_1",
				backend: { kind: "direct_api", provider: "open_ai" },
				model: "gpt-5.4",
				subProvider: null,
			}),
		);

		// OMP payload keeps `subProvider/modelId`.
		const ompRes = await applyTabAccountSelection(
			caller,
			{
				tabId: "tab-first",
				accountId: "acct_omp_1",
				backend: { kind: "omp" },
				modelId: "claude-sonnet-4-6",
				subProvider: "anthropic",
			},
			{
				sidecarPool: {
					sidecarForTab: (_win, id) => (id === "tab-first" ? (deferredSidecar as SidecarLike) : null),
					setTabBackend,
					tabInventory: () => [],
					resumeFacts: () => [],
				},
			},
		);
		expect(ompRes).toEqual({ ok: true, error: null });
		expect(applyAccountSelection).toHaveBeenLastCalledWith(
			expect.objectContaining({
				accountId: "acct_omp_1",
				backend: { kind: "omp" },
				model: "anthropic/claude-sonnet-4-6",
				subProvider: "anthropic",
			}),
		);
	});

	it("migrates & scrubs legacy plaintext account-secrets.json on load and handles concurrent remove during verify", async () => {
		const dir = makeTempDir();
		const legacyPath = path.join(dir, "account-secrets.json");
		fs.writeFileSync(legacyPath, JSON.stringify({ acct_legacy_1: "legacy-raw-key" }), "utf8");

		const probeGate = Promise.withResolvers<void>();
		const store = new AccountsStore({
			userDataDir: dir,
			secretBox: makeTestSecretBox(true),
			probeHostFn: async () => {
				await probeGate.promise;
				return makeHostProbe({ ompInstalled: true })();
			},
		});

		// Legacy plaintext file was scrubbed and migrated into encrypted storage.
		expect(fs.existsSync(legacyPath)).toBe(false);
		expect(store.hasSecret("acct_legacy_1")).toBe(true);

		// Removing an account while verify() is awaiting probeHostFn must not crash or resurrect the removed account.
		const omp = store.addOmp({ label: "OMP Race", mode: "isolated" });
		const verifyPromise = store.verify(omp.account!.id);
		store.remove(omp.account!.id);
		probeGate.resolve();
		const verifyResult = await verifyPromise;
		expect(verifyResult).toEqual({ ok: false, error: "Account not found" });
		expect(store.list().accounts).toEqual([]);
	});
});
