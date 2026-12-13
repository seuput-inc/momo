/**
 * A tab opened before any account existed takes the selection its picker shows checked once one does
 * (bind-waiting-tab.ts): the OMP account just added from Settings starts the tab's omp, whose live catalog replaces
 * the account's fallback model, and the "choose a model" banner never stands beside a checked model.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../shared/accounts";
import { useAccountsStore } from "../stores/accounts";
import { useOrchestrationStore } from "../stores/orchestration";
import { useTabsStore } from "../stores/tabs";
import { bindWaitingTab } from "./bind-waiting-tab";

const setSelection = vi.fn(async (_request: unknown) => ({ ok: true }));

const omp: RegisteredAccount = {
	id: "acct_omp",
	kind: "omp",
	backend: { kind: "omp" },
	label: "OMP",
	enabled: true,
	identity: {},
	storage: { kind: "omp_profile", isolated: false },
	customBaseUrl: null,
	cachedModels: [
		{ id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", provider: "anthropic", subProvider: "anthropic" },
	],
	status: { state: "ready" },
	createdAtMs: 1,
	updatedAtMs: 1,
	lastVerifiedAtMs: 1,
} as RegisteredAccount;

function seed(tab: Record<string, unknown>): void {
	useTabsStore.setState({
		tabs: [{ id: "t1", cwd: "/p", status: "waiting", title: "t1", ...tab } as never],
		activeTabId: "t1",
	});
}

beforeEach(() => {
	(globalThis as { window?: unknown }).window = { omp: { tabs: { setSelection } } };
	setSelection.mockClear();
	useAccountsStore.setState({ accounts: [omp], selectionByTab: {} });
	useOrchestrationStore.setState({ loaded: true });
});

afterEach(() => {
	useTabsStore.getState().reset();
	useAccountsStore.getState().reset();
	useOrchestrationStore.getState().reset();
});

describe("bindWaitingTab", () => {
	it("keeps a concrete coordinator selection while the account catalog is still empty", async () => {
		const choice = { accountId: omp.id, modelId: "gemini-4-neon", subProvider: "google" };
		useAccountsStore.setState({ accounts: [{ ...omp, cachedModels: [] }] });
		useOrchestrationStore.setState({
			config: { ...useOrchestrationStore.getState().config, defaultCoordinator: choice },
		});
		seed({ id: "cold", needsAccount: true });
		expect(await bindWaitingTab("cold")).toBe(true);
		expect(setSelection).toHaveBeenCalledWith({ tabId: "cold", ...choice });
	});

	it("skips a stale orchestration target with only placeholders and starts on the next active model", async () => {
		const stale = { ...omp, id: "stale", cachedModels: [{ ...omp.cachedModels[0], id: "default" }] };
		useAccountsStore.setState({ accounts: [stale, omp] });
		useOrchestrationStore.setState({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: stale.id, modelId: "default" },
			},
		});
		seed({ id: "stale-role", needsAccount: true });
		expect(await bindWaitingTab("stale-role")).toBe(true);
		expect(setSelection).toHaveBeenCalledWith(
			expect.objectContaining({
				accountId: omp.id,
				modelId: "claude-sonnet-4-6",
			}),
		);
	});

	it("resolves a legacy default to the configured account's first real model before sending IPC", async () => {
		const account = {
			...omp,
			id: "preferred",
			cachedModels: [{ ...omp.cachedModels[0], id: "@default" }, ...omp.cachedModels],
		};
		useAccountsStore.setState({ accounts: [omp, account] });
		useOrchestrationStore.setState({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: account.id, modelId: "@default" },
			},
		});
		seed({ id: "fresh", needsAccount: true });
		expect(await bindWaitingTab("fresh")).toBe(true);
		expect(setSelection).toHaveBeenCalledWith({
			tabId: "fresh",
			accountId: account.id,
			modelId: "claude-sonnet-4-6",
			subProvider: "anthropic",
		});
	});

	it("starts a waiting tab on the model its picker shows checked, once", async () => {
		seed({ id: "t1", needsAccount: true });
		expect(await bindWaitingTab("t1")).toBe(true);
		expect(setSelection).toHaveBeenCalledWith({
			tabId: "t1",
			accountId: "acct_omp",
			modelId: "claude-sonnet-4-6",
			subProvider: "anthropic",
		});
		expect(useAccountsStore.getState().selectionByTab.t1).toMatchObject({ accountId: "acct_omp" });
		expect(await bindWaitingTab("t1")).toBe(false);
		expect(setSelection).toHaveBeenCalledTimes(1);
	});

	it("leaves a tab whose own account went away, a paired host's tab and a running tab alone", async () => {
		seed({ id: "t2", needsAccount: true, accountId: "acct_removed" });
		expect(await bindWaitingTab("t2")).toBe(false);
		seed({ id: "t3", needsAccount: true, device: "mini" });
		expect(await bindWaitingTab("t3")).toBe(false);
		seed({ id: "t4", status: "ready" });
		expect(await bindWaitingTab("t4")).toBe(false);
		expect(setSelection).not.toHaveBeenCalled();
	});

	it("never moves a reopened conversation of a disabled account to the default one", async () => {
		// Direct API accounts A (the default) and B: B's closed tab reopens after B was disabled. Main leaves the tab
		// without `accountId` and keeps B in the resume handle; the tab carries its conversation's session file.
		const direct = (id: string, enabled: boolean): RegisteredAccount =>
			({
				...omp,
				id,
				kind: "direct_api",
				backend: { kind: "direct_api", provider: "anthropic" },
				label: id,
				enabled,
			}) as RegisteredAccount;
		useAccountsStore.setState({ accounts: [direct("acct_a", true), direct("acct_b", false)] });
		useOrchestrationStore.setState({
			loaded: true,
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_a", modelId: "claude-sonnet-4-6" },
			},
		} as never);
		seed({
			id: "t6",
			needsAccount: true,
			sessionPath: "/sessions/b.jsonl",
			resumeHandle: { backend: "direct_api", metadata: { accountId: "acct_b" } },
		});
		expect(await bindWaitingTab("t6")).toBe(false);
		// Either fact alone marks a prior conversation.
		seed({
			id: "t7",
			needsAccount: true,
			resumeHandle: { backend: "direct_api", metadata: { accountId: "acct_b" } },
		});
		expect(await bindWaitingTab("t7")).toBe(false);
		seed({ id: "t8", needsAccount: true, sessionPath: "/sessions/b.jsonl" });
		expect(await bindWaitingTab("t8")).toBe(false);
		expect(setSelection).not.toHaveBeenCalled();
		// A brand-new tab beside them still starts on A.
		seed({ id: "t9", needsAccount: true });
		expect(await bindWaitingTab("t9")).toBe(true);
		expect(setSelection).toHaveBeenCalledWith(expect.objectContaining({ tabId: "t9", accountId: "acct_a" }));
	});

	it("binds nothing while no account is enabled", async () => {
		useAccountsStore.setState({ accounts: [{ ...omp, enabled: false }] });
		seed({ id: "t5", needsAccount: true });
		expect(await bindWaitingTab("t5")).toBe(false);
		expect(setSelection).not.toHaveBeenCalled();
	});
});
