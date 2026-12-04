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

	it("binds nothing while no account is enabled", async () => {
		useAccountsStore.setState({ accounts: [{ ...omp, enabled: false }] });
		seed({ id: "t5", needsAccount: true });
		expect(await bindWaitingTab("t5")).toBe(false);
		expect(setSelection).not.toHaveBeenCalled();
	});
});
