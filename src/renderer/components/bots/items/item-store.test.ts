import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Bot, BotsRequest, BotsState, Item, ItemChangeRequest, ItemChangeResult } from "../../../../shared/bots";

const date = "2026-11-28T00:00:00.000Z";
const bot: Bot = {
	id: "b",
	name: "Courier",
	folder: "/b",
	home: null,
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: date,
};
const item: Item = {
	id: "i",
	bot: "b",
	number: 1,
	title: "Ship it",
	session: "/chat",
	status: "working",
	links: [],
	events: [],
	createdAt: date,
	updatedAt: date,
	version: 1,
};
const command = vi.fn<(request: BotsRequest) => Promise<ItemChangeResult>>();

async function openPage(current: BotsState) {
	vi.resetModules();
	const { useBotsStore } = await import("../../../stores/bots");
	useBotsStore.setState({ state: current });
	vi.stubGlobal("window", {
		omp: {
			bots: {
				itemChange: (device: string | null, request: ItemChangeRequest) => command({ ...request, device }),
				itemsV2: async () => ({ protocol: 2, outcome: "unknown" }),
			},
		},
	});
	return import("./item-store");
}

beforeEach(() => {
	command.mockReset().mockResolvedValue({});
});
afterEach(() => {
	vi.unstubAllGlobals();
});

it("shows and retries a lost answer on the originating item only when host ids collide", async () => {
	const remote = { ...item, device: "desk" };
	const page = await openPage({
		bots: [bot],
		items: [item, remote],
		remote: [{ device: "desk", name: "Desk", online: true, bots: [bot], items: [item] }],
	});
	command.mockRejectedValueOnce(new Error("Disconnected"));
	page.sendComment(remote, "Only on Desk", 4);
	const key = page.itemUiKey(remote);
	await vi.waitFor(() => expect(page.useItemsUi.getState().pending[key]?.[0]?.failed).toBe(true));
	expect(page.useItemsUi.getState().pending[page.itemUiKey(item)]).toBeUndefined();
	const requestId = page.useItemsUi.getState().pending[key][0].requestId;
	page.retryComment(item, requestId);
	expect(command).toHaveBeenCalledTimes(1);
	page.retryComment(remote, requestId);
	await vi.waitFor(() => expect(page.useItemsUi.getState().pending[key]).toEqual([]));
	const request = {
		action: "item",
		device: "desk",
		id: "i",
		answer: { text: "Only on Desk", question: 4 },
		requestId,
	};
	expect(command.mock.calls).toEqual([[request], [request]]);
});
