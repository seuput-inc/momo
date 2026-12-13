import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../shared/accounts";
import { resetSnapshotsForTest, snapshots } from "../lib/snapshot-cache";
import { USAGE_POLL_MS, type UsageRead } from "../lib/usage-reports";
import { useAccountsStore } from "../stores/accounts";
import { useSessionStore } from "../stores/session";
import { useTabsStore } from "../stores/tabs";
import { type UsageFeed, useUsage, useUsageRead, useUsageReports } from "./use-usage-reports";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const report = { provider: "anthropic", account: "me@example.com", limits: [] };
const getUsage = vi.fn(async () => ({ success: true, data: { reports: [report] } }));
const seen: Record<string, unknown> = {};

function Surface({ name }: { name: string }) {
	seen[name] = useUsageReports();
	return null;
}

let root: Root;

function selectProfile(accountId: string, device?: string) {
	useTabsStore.setState({
		tabs: [{ id: "tab-1", accountId, device, kind: "agent", status: "ready", cwd: "/", unreadDone: false }],
	});
}

async function render(names: string[]): Promise<void> {
	await act(async () => root.render(names.map(name => <Surface key={name} name={name} />)));
}

beforeEach(() => {
	vi.useFakeTimers();
	getUsage.mockClear();
	Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
	Reflect.set(window, "omp", { rpc: { getUsage } });
	useTabsStore.setState({ activeTabId: "tab-1", tabs: [] });
	useSessionStore.setState({ status: "ready" });
	root = createRoot(document.createElement("div") as unknown as Element);
});

afterEach(async () => {
	await act(async () => root.unmount());
	vi.useRealTimers();
});

describe("useUsageReports", () => {
	it("reads once for every surface of a tab, however many mount, then keeps one poll for all of them", async () => {
		await render(["sidebar"]);
		expect(getUsage).toHaveBeenCalledTimes(1);
		expect(seen.sidebar).toEqual([report]);

		// The board mounts later (a tab switch mounts it after the sidebar): it shows the tab's reports and reads nothing.
		await render(["sidebar", "board"]);
		expect(getUsage).toHaveBeenCalledTimes(1);
		expect(seen.board).toBe(seen.sidebar);

		// One poll for both, and its reads show on both.
		const later = { ...report, account: "work@example.com" };
		getUsage.mockResolvedValueOnce({ success: true, data: { reports: [later] } });
		await act(async () => {
			await vi.advanceTimersByTimeAsync(USAGE_POLL_MS);
		});
		expect(getUsage).toHaveBeenCalledTimes(2);
		expect(seen.board).toEqual([later]);
		expect(seen.sidebar).toBe(seen.board);

		// One surface leaves: the other keeps the poll.
		await render(["sidebar"]);
		await act(async () => {
			await vi.advanceTimersByTimeAsync(USAGE_POLL_MS);
		});
		expect(getUsage).toHaveBeenCalledTimes(3);

		// The last one leaves: nothing polls, and the next mount (the tab shown again) reads afresh.
		await render([]);
		await act(async () => {
			await vi.advanceTimersByTimeAsync(USAGE_POLL_MS * 3);
		});
		expect(getUsage).toHaveBeenCalledTimes(3);
		await render(["board"]);
		expect(getUsage).toHaveBeenCalledTimes(4);
	});

	it("counts only the schedule's reads, keeps the reports through a failed one, and shows a read made outside the poll", async () => {
		let feed: UsageFeed | undefined;
		let readOutside: ((refresh?: boolean) => Promise<UsageRead>) | undefined;
		function FeedSurface() {
			feed = useUsage(usage => usage);
			readOutside = useUsageRead();
			return null;
		}
		await act(async () => root.render(<FeedSurface />));
		expect(feed).toEqual({ reports: [report], error: null, polls: 0 });

		getUsage.mockResolvedValueOnce({ success: false, error: "bridge gone" } as never);
		await act(async () => {
			await vi.advanceTimersByTimeAsync(USAGE_POLL_MS);
		});
		expect(feed).toEqual({ reports: [report], error: "bridge gone", polls: 1 });

		const later = { ...report, account: "work@example.com" };
		getUsage.mockResolvedValueOnce({ success: true, data: { reports: [later] } });
		await act(async () => {
			await readOutside?.(true);
		});
		expect(getUsage).toHaveBeenLastCalledWith(true);
		expect(feed).toEqual({ reports: [later], error: null, polls: 1 });
	});
});

describe("useUsageReports scoped to the OMP account (#58, #579)", () => {
	class Memory {
		readonly map = new Map<string, string>();
		get length() {
			return this.map.size;
		}
		key(i: number) {
			return [...this.map.keys()][i] ?? null;
		}
		getItem(k: string) {
			return this.map.get(k) ?? null;
		}
		setItem(k: string, v: string) {
			this.map.set(k, v);
		}
		removeItem(k: string) {
			this.map.delete(k);
		}
	}
	// The last run's reports came from the shared ~/.omp's logins (legacy ompdesk accounts).
	const legacy = { provider: "openai-codex", account: "old@example.com", limits: [] };
	const ompAccount = { id: "acc_omp", kind: "omp", enabled: true } as RegisteredAccount;

	beforeEach(() => {
		Object.defineProperty(globalThis, "localStorage", { configurable: true, value: new Memory() });
		resetSnapshotsForTest();
		snapshots().write("usage", "local", "reports", [legacy]);
		// No account: the tab's omp never starts, so nothing reads usage.
		useSessionStore.setState({ status: "error" });
	});
	afterEach(() => {
		useAccountsStore.getState().reset();
		Reflect.deleteProperty(globalThis, "localStorage");
		resetSnapshotsForTest();
	});

	it("drops the last run's reports once the accounts list has no OMP account", async () => {
		useAccountsStore.setState({ loaded: true, accounts: [] });
		await render(["sidebar"]);
		expect(seen.sidebar).toBeNull();
		expect(getUsage).not.toHaveBeenCalled();
		expect(snapshots().read("usage", "local", "reports")).toBeNull();
	});

	it("never adopts the host's previous usage when a new OMP account is added", async () => {
		useAccountsStore.setState({ loaded: true, accounts: [ompAccount] });
		selectProfile(ompAccount.id);
		await render(["sidebar"]);
		expect(seen.sidebar).toBeNull();
		expect(snapshots().read("usage", "local", "reports")).toBeNull();
	});

	it("restores only this profile's own last read on the same device and forgets it on removal", async () => {
		const other = { ...ompAccount, id: "acc_other" };
		useAccountsStore.setState({ loaded: true, accounts: [ompAccount, other] });
		selectProfile(ompAccount.id);
		useSessionStore.setState({ status: "ready" });
		await render(["sidebar"]);
		await act(async () => vi.advanceTimersByTimeAsync(1_500));
		await render([]);
		useSessionStore.setState({ status: "error" });
		await render(["sidebar"]);
		expect(seen.sidebar).toEqual([report]);
		await act(async () => selectProfile(other.id));
		expect(seen.sidebar).toBeNull();
		await act(async () => selectProfile(ompAccount.id, "remote"));
		expect(seen.sidebar).toBeNull();
		await act(async () => selectProfile(ompAccount.id));
		expect(seen.sidebar).toEqual([report]);
		await act(async () => useAccountsStore.setState({ accounts: [other] }));
		expect(seen.sidebar).toBeNull();
		expect(snapshots().read("usage", "local", `reports:${ompAccount.id}`)).toBeNull();
		expect(getUsage).toHaveBeenCalledTimes(1);
	});

	it("keeps a delayed refresh on its original account when the tab switches in place", async () => {
		const other = { ...ompAccount, id: "acc_other" };
		useAccountsStore.setState({ loaded: true, accounts: [ompAccount, other] });
		selectProfile(ompAccount.id);
		useSessionStore.setState({ status: "ready" });
		let refresh!: () => Promise<UsageRead>;
		function RefreshSurface() {
			refresh = useUsageRead();
			return <Surface name="sidebar" />;
		}
		await act(async () => root.render(<RefreshSurface />));
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof getUsage>>>();
		getUsage.mockImplementationOnce(() => pending.promise);
		const old = refresh();
		const fresh = { ...report, provider: "google-ai-ultra", account: "new@example.com" };
		getUsage.mockResolvedValueOnce({ success: true, data: { reports: [fresh] } });
		await act(async () => selectProfile(other.id));
		expect(seen.sidebar).toEqual([fresh]);
		pending.resolve({ success: true, data: { reports: [report] } });
		await act(async () => {
			await old;
		});
		expect(seen.sidebar).toEqual([fresh]);
		await act(async () => vi.advanceTimersByTimeAsync(1_500));
		expect(snapshots().read("usage", "local", `reports:${ompAccount.id}`)?.value).toEqual([report]);
		expect(snapshots().read("usage", "local", `reports:${other.id}`)?.value).toEqual([fresh]);
	});
});
