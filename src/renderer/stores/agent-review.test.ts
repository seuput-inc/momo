import { afterEach, expect, it, vi } from "vitest";
import { useAgentReviewStore } from "./agent-review";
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
