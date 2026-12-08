import { beforeEach, describe, expect, it, vi } from "vitest";

const tabsState = vi.hoisted(() => ({
	tabs: [] as { id: string; kind: string; cwd: string; sessionPath?: string; device?: string; status?: string }[],
	openTab: vi.fn(async (_args: unknown) => "opened" as string | null),
}));
const focusSessionTab = vi.hoisted(() => vi.fn(async (_id: string) => {}));
const botsState = vi.hoisted(() => ({ bots: [] as { id: string; device?: string; home: string | null }[] }));

vi.mock("../../stores/tabs", () => ({
	focusSessionTab,
	useTabsStore: { getState: () => tabsState },
}));
vi.mock("../../stores/remote", () => ({
	sessionPathOptionsForDevice: () => undefined,
	useRemoteStore: {
		getState: () => ({ state: { hosts: [{ deviceId: "far", state: "online", name: "Far" }] } }),
	},
}));
vi.mock("../../stores/bots", () => ({
	useBotsStore: { getState: () => ({ state: { bots: botsState.bots, remote: [] } }) },
}));
vi.mock("../../stores/ui", () => ({
	useUiStore: { getState: () => ({ closeDestination: () => {} }), setState: () => {} },
}));
vi.mock("../../hooks/use-shell-mode", () => ({ drawerModeNow: () => false }));
vi.mock("../../web/runtime", () => ({ webRuntime: () => false }));

import { openBotHome } from "./bot-launch";

describe("openBotHome", () => {
	beforeEach(() => {
		tabsState.tabs = [];
		tabsState.openTab.mockClear();
		focusSessionTab.mockClear();
		botsState.bots = [];
	});

	it("focuses a paired bot's home tab already open without asking its host's homeChat", async () => {
		tabsState.tabs = [
			{ id: "other", kind: "agent", cwd: "/far/bot", sessionPath: "/far/bot/home.jsonl" },
			{ id: "home-tab", kind: "agent", cwd: "/far/bot", sessionPath: "/far/bot/home.jsonl", device: "far" },
		];
		botsState.bots = [{ id: "b1", device: "far", home: "/far/bot/home.jsonl" }];
		expect(await openBotHome({ id: "b1", folder: "/far/bot", device: "far" })).toBe("home-tab");
		expect(focusSessionTab).toHaveBeenCalledWith("home-tab");
		expect(tabsState.openTab).not.toHaveBeenCalled();
	});

	it("asks the host when the home tab is not open, or when a fresh home is wanted", async () => {
		botsState.bots = [{ id: "b1", device: "far", home: "/far/bot/home.jsonl" }];
		expect(await openBotHome({ id: "b1", folder: "/far/bot", device: "far" })).toBe("opened");
		expect(tabsState.openTab).toHaveBeenLastCalledWith({
			cwd: "/far/bot",
			botHome: { id: "b1", rotate: false },
			device: "far",
		});
		tabsState.tabs = [
			{ id: "home-tab", kind: "agent", cwd: "/far/bot", sessionPath: "/far/bot/home.jsonl", device: "far" },
		];
		expect(await openBotHome({ id: "b1", folder: "/far/bot", device: "far" }, undefined, true)).toBe("opened");
		expect(tabsState.openTab).toHaveBeenLastCalledWith({
			cwd: "/far/bot",
			botHome: { id: "b1", rotate: true },
			device: "far",
		});
		expect(focusSessionTab).not.toHaveBeenCalled();
	});
});
