/**
 * The sessions an agent opened for a parent session (`shared/agent-control.ts`), with their status, step, clock and
 * report: the board's "Opened sessions" rows and the sidebar family read them. Main pushes the whole list for a
 * parent on every change (`onAgentControlReview`); the board asks once when it mounts through the
 * `agent_control_review` command. A local tab change retires obsolete waits before the next full push.
 * With the list comes what every session it opened runs on and has cost (`usage`), the landed ones included.
 */
import { useEffect } from "react";
import { create } from "zustand";
import type {
	AgentChildUsage,
	AgentDelegation,
	AgentReviewEvent,
	AgentReviewItem,
	AgentReviewResult,
} from "../../shared/agent-control";
import { parseWorkerResult } from "../../shared/agent-control";
import { withChanged } from "../lib/same-value";
import { supportsSessionRead } from "./tab-runtime";
import { type SessionTab, useTabsStore } from "./tabs";

export function useReviewAvailable(tabId: string | null): boolean {
	return useTabsStore(state => {
		const target = tabId ?? state.activeTabId;
		return (
			!target ||
			supportsSessionRead(
				target,
				"agent_control_review",
				state.tabs.find(tab => tab.id === target),
			)
		);
	});
}

/** The board and its disclosure may mount before a paired host announces support. */
export function useReviewOnMount(tabId: string | null): void {
	const available = useReviewAvailable(tabId);
	useEffect(() => {
		ensureAgentReviewSubscription();
		if (!tabId || !available) return;
		// Both the board and its disclosure may already be mounted.
		for (const read of reads) if (read.tabId === tabId && !read.overtaken) return;
		void useAgentReviewStore.getState().refresh(tabId);
	}, [tabId, available]);
}

interface AgentReviewStore {
	/** Parent tab → the sessions it opened that still wait or run. */
	byTab: Readonly<Record<string, readonly AgentReviewItem[]>>;
	/** Child session file → what it runs on and has cost (from whichever parent's push named it last). */
	usage: Readonly<Record<string, AgentChildUsage>>;
	/** Parent tab → its depth among the sessions that opened one another and how many below it are live. */
	delegation: Readonly<Record<string, AgentDelegation>>;
	apply: (event: AgentReviewEvent) => void;
	refresh: (tabId: string) => Promise<boolean>;
	reset: () => void;
}

const NONE: readonly AgentReviewItem[] = [];
/**
 * The `agent_control_review` reads on their way: a push for the same tab marks one overtaken (it is older, even when the
 * push changed nothing). A read is here only while it waits, so nothing stays behind for a tab that closed.
 */
const reads = new Set<{ tabId: string; overtaken: boolean }>();

/**
 * A read that fails (a paired host's link down, a tab starting) answers nothing: what is known stays until main's next
 * push replaces it.
 */
async function askReview(tabId: string) {
	return window.omp?.rpc?.commandForTab?.(tabId, { type: "agent_control_review" }).catch(() => undefined);
}

// A review can arrive after a tab status push. Keep a genuine unanswered report
// through ordinary idle, but never carry it into another turn or a finished result.
function currentReview(item: AgentReviewItem, tab?: SessionTab, prior?: SessionTab): AgentReviewItem {
	if (!item.waiting) return item;
	const resumed =
		tab?.status === "running" &&
		(prior?.status === "ready" || (tab.runningSince !== undefined && tab.runningSince > (item.runningSince ?? 0)));
	const ended =
		tab?.status === "ready" &&
		(tab.lastRun?.stopReason === "error" ||
			tab.lastRun?.stopReason === "aborted" ||
			parseWorkerResult(tab.lastRun?.reply));
	const down = tab && tab.status !== "running" && tab.status !== "ready";
	if (!down && (tab?.awaitingInput || (!tab && item.question) || (!resumed && !ended && item.report?.kind !== "done")))
		return item;
	const { waiting, question, ...rest } = item;
	return rest;
}

export const useAgentReviewStore = create<AgentReviewStore>()((set, get) => ({
	byTab: {},
	usage: {},
	delegation: {},
	apply: event => {
		for (const read of reads) if (read.tabId === event.tabId) read.overtaken = true;
		const tabs = new Map(useTabsStore.getState().tabs.map(tab => [tab.id, tab]));
		const items = event.items.map(item => currentReview(item, item.foreign ? undefined : tabs.get(item.tabId)));
		// Main pushes the whole list on every change of any child: what says the same keeps its object, and a push that
		// changes nothing leaves the store as it is, so no row re-renders for it.
		set(state => {
			const byTab = withChanged(state.byTab, [[event.tabId, items]]);
			const usage = withChanged(state.usage, Object.entries(event.usage ?? {}));
			const delegation = event.delegation
				? withChanged(state.delegation, [[event.tabId, event.delegation]])
				: state.delegation;
			if (byTab === state.byTab && usage === state.usage && delegation === state.delegation) return state;
			return { byTab, usage, delegation };
		});
	},
	refresh: async tabId => {
		const tab = useTabsStore.getState().tabs.find(tab => tab.id === tabId);
		if (!supportsSessionRead(tabId, "agent_control_review", tab)) {
			// Web resync counts only applicable reads. Preserve a push this host already sent.
			return !tab?.needsAccount;
		}
		const before = get().byTab[tabId];
		const read = { tabId, overtaken: false };
		reads.add(read);
		const response = await askReview(tabId).finally(() => reads.delete(read));
		if (
			!response?.success ||
			typeof response.data !== "object" ||
			response.data === null ||
			!("items" in response.data) ||
			!Array.isArray(response.data.items)
		)
			return false;
		if (get().byTab[tabId] === before && !read.overtaken)
			get().apply({ tabId, ...(response.data as AgentReviewResult) });
		return true;
	},
	reset: () => {
		for (const read of reads) read.overtaken = true;
		reads.clear();
		set({ byTab: {}, usage: {}, delegation: {} });
	},
}));

// Only retire tabs this window actually lost. A viewer can legitimately have
// a whole family in the review list and just the parent in its own tab list.
useTabsStore.subscribe((next, previous) => {
	if (next.tabs === previous.tabs) return;
	const { byTab } = useAgentReviewStore.getState();
	const before = new Map(previous.tabs.map(tab => [tab.id, tab]));
	const after = new Map(next.tabs.map(tab => [tab.id, tab]));
	const changes: Record<string, readonly AgentReviewItem[]> = {};
	for (const [parent, items] of Object.entries(byTab)) {
		if (!items.length) continue;
		const updated = items.flatMap(item => {
			if (item.foreign) return item;
			const prior = before.get(item.tabId);
			const tab = after.get(item.tabId);
			if (prior && !tab) return [];
			return tab === prior ? item : currentReview(item, tab, prior);
		});
		if (updated.length !== items.length || updated.some((item, i) => item !== items[i])) changes[parent] = updated;
	}
	if (Object.keys(changes).length) useAgentReviewStore.setState({ byTab: { ...byTab, ...changes } });
});

let subscribed = false;

/** Listen once for main's pushes (the board mounts it; a missing bridge, as in tests, is skipped). */
export function ensureAgentReviewSubscription(): void {
	if (subscribed || typeof window === "undefined" || typeof window.omp?.events?.onAgentControlReview !== "function")
		return;
	subscribed = true;
	window.omp.events.onAgentControlReview(event => useAgentReviewStore.getState().apply(event));
}

/** The review items of one parent tab. */
export function useAgentReviewItems(tabId: string | null): readonly AgentReviewItem[] {
	return useAgentReviewStore(state => (tabId ? (state.byTab[tabId] ?? NONE) : NONE));
}

/** Tests: how many review reads are still on their way. */
export function reviewReadsInFlightForTest(): number {
	return reads.size;
}
