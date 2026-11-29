import * as fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { DEFAULT_AGENT_BACKEND_PREF } from "../shared/agent-backend-channels";
import { AccountsStore } from "./accounts-store";

const tempDirs: string[] = [];

function makeTempDir(): string {
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-accounts-store-"));
	tempDirs.push(dir);
	return dir;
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
			legacyPrefs: () => ({}),
			probeHostFn: async () => ({
				clis: [
					{
						backend: { kind: "provider_cli", provider: "claude_code" },
						installed: true,
						version: "2.0.0",
						hasExistingHostLogin: true,
					},
				],
				ompInstalled: true,
				ompVersion: "19.2.0",
			}),
		});

		expect(store.list().accounts).toEqual([]);
		expect(store.hasRegisteredAccounts()).toBe(false);
		expect(store.defaultCoordinatorBackend()).toBeUndefined();

		// Passive host probe must NEVER register accounts.
		const probed = await store.probeHost();
		expect(probed.clis[0]?.installed).toBe(true);
		expect(store.list().accounts).toEqual([]);
	});

	it("migrates only the explicit legacy backend on upgrade-only installs", () => {
		const dir = makeTempDir();
		const store = new AccountsStore({
			userDataDir: dir,
			legacyPrefs: () => ({
				[DEFAULT_AGENT_BACKEND_PREF]: { kind: "provider_cli", provider: "codex" },
				firstRunComplete: true,
			}),
		});

		const accounts = store.list().accounts;
		expect(accounts).toHaveLength(1);
		expect(accounts[0]?.backend).toEqual({ kind: "provider_cli", provider: "codex" });
		expect(accounts[0]?.storage).toEqual({ kind: "managed_cli_home", isolated: false });
		expect(store.getOrchestration().config.defaultCoordinator?.accountId).toBe(accounts[0]?.id);
	});

	it("supports 1:N accounts per provider, keeps API keys off wire/accounts.json, and prunes roles on remove", async () => {
		const dir = makeTempDir();
		const store = new AccountsStore({ userDataDir: dir });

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
			apiKey: "AIzaSySecretTestKey1234567890",
		});
		const omp = store.addOmp({ label: "OMP Isolated", mode: "isolated" });

		expect(personal.status).toBe("completed");
		expect(work.status).toBe("completed");
		expect(gemini.ok).toBe(true);
		expect(omp.ok).toBe(true);
		expect(store.list().accounts).toHaveLength(4);
		expect(store.accountCountForBackend({ kind: "provider_cli", provider: "claude_code" })).toBe(2);

		// Raw API key must NEVER appear in accounts.json or wire response.
		const rawAccountsJson = fs.readFileSync(path.join(dir, "accounts.json"), "utf8");
		expect(rawAccountsJson).not.toContain("AIzaSySecretTestKey1234567890");
		expect(JSON.stringify(store.list())).not.toContain("AIzaSySecretTestKey1234567890");
		expect(store.hasSecret(gemini.account!.id)).toBe(true);

		// Assign roles and fallback chain referencing the Work account, then remove it.
		const workId = work.account!.id;
		const geminiId = gemini.account!.id;
		store.updateOrchestration({
			defaultCoordinator: { accountId: personal.account!.id, modelId: "claude-sonnet-4-6", subProvider: null },
			worker: { accountId: workId, modelId: "claude-opus-4-6", subProvider: null },
			review: { accountId: workId, modelId: "claude-sonnet-4-6", subProvider: null },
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

		const removed = store.remove(workId);
		expect(removed.ok).toBe(true);
		expect(removed.clearedRoles).toEqual(["worker", "review"]);
		const orch = store.getOrchestration().config;
		expect(orch.worker).toBeNull();
		expect(orch.review).toBeNull();
		expect(orch.fallback.defaultChain).toHaveLength(1);
		expect(orch.fallback.defaultChain[0]?.accountId).toBe(geminiId);
		expect(orch.fallback.roleChains.worker).toBeUndefined();
	});
});
