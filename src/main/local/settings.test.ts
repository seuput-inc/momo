import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { extendClaudeKeyModels } from "../models-config";
import { stockHelperRequest as stockHelperRequestImport } from "../stock-helper";
import {
	ACCOUNT_QUOTA_WAIT_MS,
	type BridgeProviderAccounts,
	handlers,
	mergeProviderAccounts,
	type StockLogoutAccount,
} from "./settings";
import type { LocalCommandContext } from "./types";

vi.mock("../models-config", () => ({ extendClaudeKeyModels: vi.fn() }));
vi.mock("../stock-helper", () => ({ stockHelperRequest: vi.fn() }));
const stockHelperRequest = vi.mocked(stockHelperRequestImport);
beforeEach(() => stockHelperRequest.mockReset());
afterEach(() => vi.unstubAllGlobals());

const work: StockLogoutAccount = {
	credentialId: 7,
	label: "work@example.com",
	detail: "oauth #7",
	type: "oauth",
	active: true,
};
const home: StockLogoutAccount = {
	credentialId: 9,
	label: "home@example.com",
	detail: "oauth #9",
	type: "oauth",
	active: false,
};
const fiveHour = { id: "5h", label: "5 Hour", usedFraction: 0.4, windowLabel: "5h", resetsAt: 1_000 };

type Fake = (...args: never[]) => Promise<unknown>;

/** The handlers only await `send`/`request`; vi mocks stand in for their generic signatures. */
function fakeCtx(send: Fake, request: Fake): LocalCommandContext {
	return {
		cwd: "/repo",
		omp: { bin: "omp", version: "18.8.0", run: vi.fn() },
		send: send as LocalCommandContext["send"],
		bridge: {
			request: request as LocalCommandContext["bridge"]["request"],
			connected: true,
		},
	};
}

describe("get_available_models handler", () => {
	it("returns the catalog when release metadata cannot be fetched", async () => {
		vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("offline")));
		const catalog = {
			models: [{ provider: "openrouter", id: "lab/model", name: "Model" }],
			discoveryStates: [],
			refreshPending: false,
			generation: 4,
		};
		const request = vi.fn(async () => catalog);
		const result = await handlers.get_available_models(
			{ type: "get_available_models", forceRefresh: true },
			fakeCtx(vi.fn(), request),
		);
		expect(result).toEqual(catalog);
		expect(request).toHaveBeenCalledWith("models_catalog", { forceRefresh: true });
	});

	it("refuses to check another provider through the Claude key retry action", async () => {
		const request = vi.fn();
		await expect(
			handlers.get_providers({ type: "get_providers", retryKey: "openai" }, fakeCtx(vi.fn(), request)),
		).rejects.toMatchObject({ code: "invalid_params" });
		expect(request).not.toHaveBeenCalled();
	});

	it("returns the reloaded catalog, not the host's config edit instruction", async () => {
		const additions = { stamp: "before", models: { "anthropic-api-key": [{ id: "new", name: "New" }] } };
		vi.mocked(extendClaudeKeyModels).mockResolvedValueOnce("after");
		const catalog = { models: [{ id: "new", pickerAvailability: "account-verified" }] };
		const request = vi
			.fn()
			.mockResolvedValueOnce({ models: [], claudeKeyAdditions: additions })
			.mockResolvedValueOnce(catalog);
		const result = await handlers.get_available_models({ type: "get_available_models" }, fakeCtx(vi.fn(), request));
		expect(extendClaudeKeyModels).toHaveBeenCalledWith(additions);
		expect(request).toHaveBeenLastCalledWith("models_catalog", {
			previousKeyStamp: "before",
			savedKeyStamp: "after",
		});
		expect(result).toEqual(catalog);
	});

	it("returns the stock catalog without starting or awaiting optional release metadata", async () => {
		const started = Promise.withResolvers<void>();
		const metadata = Promise.withResolvers<Response>();
		vi.stubGlobal(
			"fetch",
			vi.fn(() => {
				started.resolve();
				return metadata.promise;
			}),
		);
		const catalog = { models: [{ provider: "openrouter", id: "sample/model" }], generation: 1 };
		try {
			const read = handlers.get_available_models(
				{ type: "get_available_models" },
				fakeCtx(
					vi.fn(),
					vi.fn(async () => catalog),
				),
			);
			expect(
				await Promise.race([Promise.resolve(read).then(() => "catalog"), started.promise.then(() => "metadata")]),
			).toBe("catalog");
			expect(await read).toEqual(catalog);
		} finally {
			metadata.resolve(Response.json({ providers: { openrouter: { models: {} } }, models: {} }));
		}
	});
});

describe("mergeProviderAccounts", () => {
	it("joins stock accounts with per-account quota by credentialId", () => {
		const usage: BridgeProviderAccounts = {
			providerId: "anthropic",
			pinnedCredentialId: 9,
			accounts: [
				{ credentialId: 9, state: "healthy", remainingFraction: 0.6, limits: [fiveHour] },
				{ credentialId: 7, state: "depleted", resetsAt: 5_000, limits: [] },
			],
		};
		expect(mergeProviderAccounts("anthropic", [work, home], usage)).toEqual({
			providerId: "anthropic",
			accounts: [
				{
					credentialId: 7,
					label: "work@example.com",
					detail: "oauth #7",
					type: "oauth",
					inUse: false,
					state: "depleted",
					limitedUntil: 5_000,
					limits: [],
				},
				{
					credentialId: 9,
					label: "home@example.com",
					detail: "oauth #9",
					type: "oauth",
					inUse: true,
					state: "healthy",
					remainingFraction: 0.6,
					limits: [fiveHour],
				},
			],
		});
	});

	it("marks nothing in use without a session pin, even where stock calls an account active", () => {
		const result = mergeProviderAccounts("anthropic", [work], { providerId: "anthropic", accounts: [] });
		expect(result.accounts[0]).toMatchObject({ inUse: false, state: "unknown", limits: [] });
	});

	it("lists the accounts when the quota read failed", () => {
		const result = mergeProviderAccounts("anthropic", [work, home], undefined, "unsupported_omp");
		expect(result.usageError).toBe("unsupported_omp");
		expect(result.accounts.map(account => account.credentialId)).toEqual([7, 9]);
	});

	it("passes each account's identity key and the pool provider through on an omp with account pools", () => {
		const usage: BridgeProviderAccounts = {
			providerId: "anthropic",
			credentialProvider: "anthropic",
			accounts: [
				{ credentialId: 7, state: "healthy", limits: [], identityKey: "email:work@example.com|org:org-1" },
				{ credentialId: 9, state: "healthy", limits: [], identityKey: null },
			],
		};
		const result = mergeProviderAccounts("anthropic", [work, home], usage);
		expect(result.credentialProvider).toBe("anthropic");
		expect(result.accounts.map(account => account.identityKey)).toEqual(["email:work@example.com|org:org-1", null]);
	});

	it("reports no identity keys on an omp without account pools, or when the bridge read failed", () => {
		const old = mergeProviderAccounts("anthropic", [work], { providerId: "anthropic", accounts: [] });
		expect(old.credentialProvider).toBeUndefined();
		expect("identityKey" in old.accounts[0]).toBe(false);
		const failed = mergeProviderAccounts("anthropic", [work], undefined, "boom");
		expect("identityKey" in failed.accounts[0]).toBe(false);
	});
});

describe("logout handler", () => {
	it("removes one credential through stock logout", async () => {
		const send = vi.fn(async () => ({}));
		const request = vi.fn(async () => ({}));
		await handlers.logout({ type: "logout", providerId: "anthropic", credentialId: 7 }, fakeCtx(send, request));
		expect(send).toHaveBeenCalledWith({ type: "logout", providerId: "anthropic", credentialId: 7 });
		expect(request).not.toHaveBeenCalled();
	});

	it("disconnects the whole provider only when asked explicitly", async () => {
		const send = vi.fn(async () => ({}));
		const request = vi.fn(async () => ({ providerId: "anthropic" }));
		await handlers.logout({ type: "logout", providerId: "anthropic", all: true }, fakeCtx(send, request));
		expect(request).toHaveBeenCalledWith("provider_logout", { providerId: "anthropic" });
		expect(send).not.toHaveBeenCalled();
	});

	it("refuses a logout that names no credential", async () => {
		const send = vi.fn(async () => ({}));
		const request = vi.fn(async () => ({}));
		await expect(
			handlers.logout({ type: "logout", providerId: "anthropic" }, fakeCtx(send, request)),
		).rejects.toThrow();
		expect(send).not.toHaveBeenCalled();
		expect(request).not.toHaveBeenCalled();
	});
});

describe("get_provider_accounts handler", () => {
	it("asks stock for the accounts and the bridge for their quota", async () => {
		const send = vi.fn(async () => ({ accounts: [work] }));
		const request = vi.fn(async () => ({
			providerId: "anthropic",
			pinnedCredentialId: 7,
			accounts: [{ credentialId: 7, state: "healthy", limits: [], fetchedAt: 1_234 }],
		}));
		const result = await handlers.get_provider_accounts(
			{ type: "get_provider_accounts", providerId: "anthropic" },
			fakeCtx(send, request),
		);
		expect(send).toHaveBeenCalledWith({ type: "get_logout_accounts", providerId: "anthropic" });
		expect(request).toHaveBeenCalledWith("provider_accounts", { providerId: "anthropic", refresh: false });
		expect(result).toMatchObject({ accounts: [{ credentialId: 7, inUse: true, fetchedAt: 1_234 }] });
	});

	it("asks the bridge to refresh through stock's invalidate only when the renderer does", async () => {
		const send = vi.fn(async () => ({ accounts: [work] }));
		const request = vi.fn(async () => ({ providerId: "anthropic", accounts: [] }));
		await handlers.get_provider_accounts(
			{ type: "get_provider_accounts", providerId: "anthropic", refresh: true },
			fakeCtx(send, request),
		);
		expect(request).toHaveBeenLastCalledWith("provider_accounts", { providerId: "anthropic", refresh: true });
		await handlers.get_usage({ type: "get_usage", refresh: true }, fakeCtx(send, request));
		expect(request).toHaveBeenLastCalledWith("usage", { refresh: true });
		await handlers.get_usage({ type: "get_usage" }, fakeCtx(send, request));
		expect(request).toHaveBeenLastCalledWith("usage", { refresh: false });
	});

	it("keeps the stock list when the bridge cannot read quotas", async () => {
		const send = vi.fn(async () => ({ accounts: [work] }));
		const request = vi.fn(async () => {
			throw new Error("usage fetch aborted");
		});
		const result = await handlers.get_provider_accounts(
			{ type: "get_provider_accounts", providerId: "anthropic" },
			fakeCtx(send, request),
		);
		expect(result).toMatchObject({
			usageError: "usage fetch aborted",
			accounts: [{ credentialId: 7, inUse: false }],
		});
	});

	it("lists the accounts stock read when the quota read never answers", async () => {
		vi.useFakeTimers();
		try {
			const send = vi.fn(async () => ({ accounts: [work, home] }));
			const request = vi.fn(() => new Promise<never>(() => {}));
			const answer = handlers.get_provider_accounts(
				{ type: "get_provider_accounts", providerId: "anthropic" },
				fakeCtx(send, request),
			);
			await vi.advanceTimersByTimeAsync(ACCOUNT_QUOTA_WAIT_MS);
			expect(await answer).toMatchObject({
				usageError: expect.stringContaining("45 s"),
				accounts: [
					{ credentialId: 7, state: "unknown", limits: [] },
					{ credentialId: 9, state: "unknown", limits: [] },
				],
			});
		} finally {
			vi.useRealTimers();
		}
	});
});

describe("credits", () => {
	it("carries what an account has left through the merge, and nothing for an account without", () => {
		const credits = {
			kind: "monthlyCap",
			limitId: "anthropic:extra",
			remaining: 35.2,
			limit: 50,
			unit: "usd",
		} as const;
		const result = mergeProviderAccounts("anthropic", [work, home], {
			providerId: "anthropic",
			accounts: [{ credentialId: 9, state: "healthy", limits: [], credits }],
		});
		expect(result.accounts[0]).not.toHaveProperty("credits");
		expect(result.accounts[1].credits).toEqual(credits);
	});
});

describe("reset passes", () => {
	const passes = { count: 2, usableCount: 2, clears: ["5h"], early: false, creditId: "g1", redeemable: true };

	it("carries each account's reset passes through the merge", () => {
		const result = mergeProviderAccounts("anthropic", [work, home], {
			providerId: "anthropic",
			accounts: [{ credentialId: 9, state: "depleted", limits: [], resetPasses: passes }],
		});
		expect(result.accounts[0]).not.toHaveProperty("resetPasses");
		expect(result.accounts[1].resetPasses).toEqual(passes);
	});

	it("passes a redeem to the tab's bridge with the confirmed pass", async () => {
		const send = vi.fn();
		const outcome = { ok: true, code: "reset", message: "Reset applied" };
		const request = vi.fn(async () => outcome);
		const result = await handlers.redeem_reset_pass(
			{ type: "redeem_reset_pass", providerId: "anthropic", credentialId: 9, creditId: "g1" },
			fakeCtx(send, request),
		);
		expect(request).toHaveBeenCalledWith("reset_pass_redeem", {
			providerId: "anthropic",
			credentialId: 9,
			creditId: "g1",
		});
		expect(send).not.toHaveBeenCalled();
		expect(result).toEqual(outcome);
	});

	it("refuses a redeem without a credential before reaching omp", async () => {
		const request = vi.fn();
		await expect(
			handlers.redeem_reset_pass({ type: "redeem_reset_pass", providerId: "anthropic" }, fakeCtx(vi.fn(), request)),
		).rejects.toThrow();
		expect(request).not.toHaveBeenCalled();
	});
});

describe("login_cancel handler", () => {
	it.each([500, 302])("sends the denial only to the callback when stock answers %i", async status => {
		const seen: string[] = [];
		const server = createServer((request, response) => {
			seen.push(request.url ?? "");
			if (status === 302 && seen.length === 1) response.writeHead(302, { Location: "/elsewhere" }).end();
			else response.writeHead(status === 500 ? 500 : 200).end();
		});
		await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
		try {
			const { port } = server.address() as AddressInfo;
			const redirect = encodeURIComponent(`http://127.0.0.1:${port}/callback`);
			await handlers.login_cancel(
				{
					type: "login_cancel",
					url: `https://claude.ai/oauth/authorize?redirect_uri=${redirect}&state=xyz&code=true`,
				},
				fakeCtx(vi.fn(), vi.fn()),
			);
			expect(seen).toHaveLength(1);
			const [callback] = seen.map(url => new URL(url, "http://127.0.0.1"));
			expect(callback?.pathname).toBe("/callback");
			expect(Object.fromEntries(callback?.searchParams ?? [])).toEqual({
				error: "access_denied",
				error_description: "Sign-in cancelled in Momo",
				state: "xyz",
			});
		} finally {
			server.close();
		}
	});

	it("refuses a sign-in without a loopback callback and never fetches it", async () => {
		const redirect = encodeURIComponent("vscode://gitlab.gitlab-workflow/authentication");
		await expect(
			handlers.login_cancel(
				{ type: "login_cancel", url: `https://gitlab.com/oauth/authorize?redirect_uri=${redirect}` },
				fakeCtx(vi.fn(), vi.fn()),
			),
		).rejects.toMatchObject({ code: "no_loopback_callback" });
	});
});

describe("history handlers", () => {
	it("read through the stock helper, never the tab's omp, and keep the write in it", async () => {
		const send = vi.fn();
		const request = vi.fn(async () => ({ skipped: false }));
		const ctx = fakeCtx(send, request);
		stockHelperRequest.mockResolvedValue([{ prompt: "entry" }]);
		expect(
			await handlers.history_recent({ type: "history_recent", id: "gui-1", limit: 200, cwd: "/repo" }, ctx),
		).toEqual([{ prompt: "entry" }]);
		expect(stockHelperRequest).toHaveBeenLastCalledWith("history.recent", { limit: 200, cwd: "/repo" });
		await handlers.history_recent({ type: "history_recent", id: "gui-2", limit: 50 }, ctx);
		expect(stockHelperRequest).toHaveBeenLastCalledWith("history.recent", { limit: 50 });
		await handlers.history_search({ type: "history_search", id: "gui-3", query: "ship", limit: 20 }, ctx);
		expect(stockHelperRequest).toHaveBeenLastCalledWith("history.search", { query: "ship", limit: 20 });
		expect(request).not.toHaveBeenCalled();
		expect(send).not.toHaveBeenCalled();
		await handlers.history_record({ type: "history_record", prompt: "ship it", cwd: "/repo" }, ctx);
		expect(request).toHaveBeenCalledWith("history_record", {
			type: "history_record",
			prompt: "ship it",
			cwd: "/repo",
		});
	});

	it("refuse a malformed read instead of forwarding it", async () => {
		const ctx = fakeCtx(vi.fn(), vi.fn());
		await expect(handlers.history_search({ type: "history_search", limit: 5 }, ctx)).rejects.toThrow();
		await expect(handlers.history_recent({ type: "history_recent", limit: "many" }, ctx)).rejects.toThrow();
	});
});

describe("R7 P1-9: multi-account host get_providers merge and cross-account set_model", () => {
	it("merges other enabled host accounts into get_providers and routes cross-account set_model via host switcher", async () => {
		const { setOmpAccountSwitchHandler, setOmpModelsCatalogAccountResolver, setOmpModelsCatalogAllAccountsProvider } =
			await import("./settings");
		try {
			setOmpModelsCatalogAccountResolver(id => (id === "acc_a" ? { id: "acc_a", label: "Account A" } : undefined));
			setOmpModelsCatalogAllAccountsProvider(() => [
				{
					id: "acc_a",
					label: "Account A",
					enabled: true,
					backend: { kind: "omp" },
					cachedModels: [{ id: "claude-sonnet-4-6", name: "Sonnet", provider: "anthropic" }],
				},
				{
					id: "acc_b",
					label: "Account B",
					enabled: true,
					backend: { kind: "omp" },
					cachedModels: [
						{ id: "claude-sonnet-4-6", name: "Sonnet", provider: "anthropic", subProvider: "anthropic" },
					],
				},
			]);
			const switchSpy = vi.fn(async ({ accountId, modelId }) => ({
				model: { id: modelId, provider: "anthropic", accountId },
				accountId,
			}));
			setOmpAccountSwitchHandler(switchSpy);

			const send = vi.fn(async () => ({ model: { id: "claude-sonnet-4-6", provider: "anthropic" } }));
			const request = vi.fn(async () => ({
				providers: [{ id: "anthropic", name: "Anthropic", authenticated: true, disabled: false }],
				models: [{ id: "claude-sonnet-4-6", name: "Sonnet", provider: "anthropic" }],
				generation: 1,
			}));
			const ctx = { ...fakeCtx(send, request), accountId: "acc_a", tabId: "tab-remote-1" };

			const providers = (await handlers.get_providers({ type: "get_providers" }, ctx)) as {
				models: Array<{ id: string; accountId?: string; accountLabel?: string }>;
			};
			expect(providers.models).toHaveLength(2);
			expect(providers.models[0]).toMatchObject({ accountId: "acc_a", accountLabel: "Account A" });
			expect(providers.models[1]).toMatchObject({ accountId: "acc_b", accountLabel: "Account B" });

			// Cross-account set_model routes through host switcher, NOT stock `ctx.send`!
			const crossRes = await handlers.set_model(
				{ type: "set_model", provider: "anthropic", modelId: "claude-sonnet-4-6", accountId: "acc_b" },
				ctx,
			);
			expect(switchSpy).toHaveBeenCalledWith(
				expect.objectContaining({ tabId: "tab-remote-1", accountId: "acc_b", modelId: "claude-sonnet-4-6" }),
			);
			expect(send).not.toHaveBeenCalled();
			expect(crossRes).toMatchObject({ accountId: "acc_b" });

			// Same-account set_model forwards directly to stock `ctx.send`!
			await handlers.set_model(
				{ type: "set_model", provider: "anthropic", modelId: "claude-sonnet-4-6", accountId: "acc_a" },
				ctx,
			);
			expect(send).toHaveBeenCalledTimes(1);
		} finally {
			setOmpModelsCatalogAccountResolver(undefined);
			setOmpModelsCatalogAllAccountsProvider(undefined);
			setOmpAccountSwitchHandler(undefined);
		}
	});

	it("routes get_settings and set_setting to the Rust lane on non-OMP backends and keeps OMP on gui-bridge", async () => {
		const send = vi.fn(async () => ({ values: { "tools.approvalMode": "yolo" } }));
		const request = vi.fn(async () => ({ values: { "tools.approvalMode": "write" } }));
		const agyCtx = {
			...fakeCtx(send, request),
			currentSelection: () => ({ backend: { kind: "provider_cli" as const, provider: "antigravity" as const } }),
		};

		await handlers.get_settings({ type: "get_settings", paths: ["tools.approvalMode"] }, agyCtx);
		await handlers.set_setting({ type: "set_setting", path: "tools.approvalMode", value: "yolo" }, agyCtx);
		expect(send).toHaveBeenCalledTimes(2);
		expect(request).not.toHaveBeenCalled();

		const ompCtx = {
			...fakeCtx(send, request),
			currentSelection: () => ({ backend: { kind: "omp" as const } }),
		};
		await handlers.get_settings({ type: "get_settings", paths: ["tools.approvalMode"] }, ompCtx);
		await handlers.set_setting({ type: "set_setting", path: "tools.approvalMode", value: "write" }, ompCtx);
		expect(request).toHaveBeenCalledWith("settings_get", { paths: ["tools.approvalMode"] });
		expect(request).toHaveBeenCalledWith("settings_set", { path: "tools.approvalMode", value: "write" });
	});
});
