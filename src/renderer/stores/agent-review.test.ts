import { afterEach, expect, it, vi } from "vitest";
import { reviewReadsInFlightForTest, useAgentReviewStore } from "./agent-review";
import type { ModelStore } from "./model";
import { deleteSessionRuntime, sessionRuntimeStore } from "./session-runtime-context";
import { ensureTabRuntime } from "./tab-runtime";
import { useTabsStore } from "./tabs";

afterEach(() => {
	vi.unstubAllGlobals();
	useAgentReviewStore.getState().reset();
	useTabsStore.getState().reset();
});

it("keeps the known list when the read fails (a paired host's link is down), never rejecting into the page", async () => {
	useAgentReviewStore.getState().apply({ tabId: "boss", items: [{ tabId: "kid" } as never] });
	vi.stubGlobal("window", {
		omp: { rpc: { commandForTab: vi.fn(async () => Promise.reject(new Error("The link to the computer dropped"))) } },
	});
	await expect(useAgentReviewStore.getState().refresh("boss")).resolves.toBe(false);
	expect(useAgentReviewStore.getState().byTab.boss).toEqual([{ tabId: "kid" }]);
});

it("asks nothing of a tab waiting for an account: no omp runs behind it", async () => {
	const commandForTab = vi.fn(async () => ({ success: true, data: { items: [] } }));
	vi.stubGlobal("window", { omp: { rpc: { commandForTab } } });
	useTabsStore.setState({ tabs: [{ id: "boss", cwd: "/p", status: "waiting", needsAccount: true } as never] });
	await expect(useAgentReviewStore.getState().refresh("boss")).resolves.toBe(false);
	expect(commandForTab).not.toHaveBeenCalled();
});

it("checks the hydrated runtime before the tab list catches up", async () => {
	const commandForTab = vi.fn(async () => ({ success: true, data: { items: [] } }));
	vi.stubGlobal("window", { omp: { rpc: { commandForTab } } });
	ensureTabRuntime("early");
	try {
		sessionRuntimeStore<ModelStore>("early", "model")!.setState({ nativeBackend: true });
		expect(await useAgentReviewStore.getState().refresh("early")).toBe(true);
		expect(commandForTab).not.toHaveBeenCalled();
	} finally {
		deleteSessionRuntime("early");
	}
});

it("reads a native session's children only when its host can answer, preserving earlier pushes", async () => {
	const commandForTab = vi.fn(async () => ({ success: true, data: { items: [] } }));
	vi.stubGlobal("window", { omp: { rpc: { commandForTab } } });
	const status = {
		tabId: "boss",
		cwd: "/p",
		kind: "agent",
		status: "ready",
		device: "peer",
		backend: { kind: "provider_cli", provider: "codex" },
	} as const;
	const review = useAgentReviewStore.getState();
	useTabsStore.getState().applyTabStatus(status);
	review.apply({ tabId: "boss", items: [{ tabId: "kid" } as never] });
	// No read is required for a strict reconnect pass to finish.
	expect(await review.refresh("boss")).toBe(true);
	expect(commandForTab).not.toHaveBeenCalled();
	expect(useAgentReviewStore.getState().byTab.boss).toHaveLength(1);
	useTabsStore.getState().applyTabStatus({ ...status, agentControlReview: true });
	expect(await review.refresh("boss")).toBe(true);
	expect(commandForTab).toHaveBeenCalledWith("boss", { type: "agent_control_review" });
});

it("checks the tab's backend before hydration, then follows an account switch", async () => {
	const commandForTab = vi.fn(async () => ({ success: true, data: { roles: [{ id: "default" }] } }));
	vi.stubGlobal("window", { omp: { rpc: { commandForTab } } });
	const status = { tabId: "t", cwd: "/p", kind: "agent", status: "ready" } as const;
	useTabsStore.getState().applyTabStatus({ ...status, backend: { kind: "direct_api", provider: "open_ai" } });
	const runtime = ensureTabRuntime("t");
	const request = { type: "get_model_roles" } as const;
	expect(await runtime.command(request)).toMatchObject({ success: true, data: { roles: [] } });
	expect(commandForTab).not.toHaveBeenCalled();
	useTabsStore.getState().applyTabStatus({ ...status, backend: { kind: "omp" } });
	expect(await runtime.command(request)).toMatchObject({ data: { roles: [{ id: "default" }] } });
});

it("notifies no subscriber when main pushes a list, costs and depth it already holds", () => {
	const event = {
		tabId: "boss",
		items: [{ tabId: "kid", sessionPath: "/s/kid.jsonl", title: "Kid" } as never],
		usage: { "/s/kid.jsonl": { model: "anthropic/opus", cost: 0.25 } },
		delegation: { depth: 0, deepest: 1, live: 1 },
	};
	const store = useAgentReviewStore;
	store.getState().apply(event);
	const before = store.getState();
	const listener = vi.fn();
	const unsubscribe = store.subscribe(listener);
	// Every push crosses IPC as fresh JSON: the same facts in new objects.
	store.getState().apply(structuredClone(event));
	store.getState().apply({ tabId: "boss", items: structuredClone(event.items) });
	expect(listener).not.toHaveBeenCalled();
	expect(store.getState()).toBe(before);
	// A real change still lands, and only its own part is new.
	store
		.getState()
		.apply({ ...structuredClone(event), usage: { "/s/kid.jsonl": { model: "anthropic/opus", cost: 0.5 } } });
	expect(listener).toHaveBeenCalledTimes(1);
	expect(store.getState().byTab.boss).toBe(before.byTab.boss);
	expect(store.getState().delegation).toBe(before.delegation);
	expect(store.getState().usage["/s/kid.jsonl"]?.cost).toBe(0.5);
	unsubscribe();
});

it("does not apply a read that a push overtook, even when the push said what was already known", async () => {
	const event = { tabId: "boss", items: [{ tabId: "kid", title: "Kid" } as never] };
	useAgentReviewStore.getState().apply(event);
	const read = Promise.withResolvers<unknown>();
	vi.stubGlobal("window", { omp: { rpc: { commandForTab: vi.fn(() => read.promise) } } });
	const refresh = useAgentReviewStore.getState().refresh("boss");
	useAgentReviewStore.getState().apply(structuredClone(event));
	read.resolve({ success: true, data: { items: [] } });
	await expect(refresh).resolves.toBe(true);
	expect(useAgentReviewStore.getState().byTab.boss).toEqual([{ tabId: "kid", title: "Kid" }]);
});

it("keeps no record of a tab once its reads end, however many tabs come and go", async () => {
	const answers: Array<(value: unknown) => void> = [];
	vi.stubGlobal("window", {
		omp: { rpc: { commandForTab: vi.fn(() => new Promise(resolve => answers.push(resolve))) } },
	});
	const ids = Array.from({ length: 100 }, (_, index) => `tab-${index}`);
	useTabsStore.setState({ tabs: ids.map(id => ({ id, cwd: "/p", status: "ready" }) as never) });
	const reads = ids.map(id => {
		useAgentReviewStore.getState().apply({ tabId: id, items: [] });
		return useAgentReviewStore.getState().refresh(id);
	});
	expect(reviewReadsInFlightForTest()).toBe(100);
	for (const answer of answers) answer({ success: true, data: { items: [] } });
	await Promise.all(reads);
	useTabsStore.setState({ tabs: [] });
	expect(reviewReadsInFlightForTest()).toBe(0);
	// A read still out at reset is called off and leaves nothing either.
	const late = useAgentReviewStore.getState().refresh("tab-0");
	useAgentReviewStore.getState().reset();
	expect(reviewReadsInFlightForTest()).toBe(0);
	answers.at(-1)?.({ success: true, data: { items: [{ tabId: "kid" }] } });
	await late;
	expect(useAgentReviewStore.getState().byTab["tab-0"]).toBeUndefined();
	expect(reviewReadsInFlightForTest()).toBe(0);
});
