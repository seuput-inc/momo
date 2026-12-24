import { beforeEach, describe, expect, it, vi } from "vitest";

const tabsState = vi.hoisted(() => ({
	tabs: [] as {
		id: string;
		kind: string;
		cwd: string;
		sessionPath?: string;
		sessionId?: string;
		device?: string;
		status?: string;
		needsAccount?: boolean;
		shared?: boolean;
	}[],
	openTab: vi.fn(async (_args: unknown) => "opened" as string | null),
}));
const focusSessionTab = vi.hoisted(() => vi.fn(async (_id: string) => {}));
const syncBotFeed = vi.hoisted(() => vi.fn());
const command = vi.hoisted(() => vi.fn());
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
	syncBotFeed,
	useBotsStore: { getState: () => ({ command, state: { bots: botsState.bots, remote: [] } }) },
}));
vi.mock("../../stores/ui", () => ({
	useUiStore: { getState: () => ({ closeDestination: () => {} }), setState: () => {} },
}));
vi.mock("../../hooks/use-shell-mode", () => ({ drawerModeNow: () => false }));
vi.mock("../../web/runtime", () => ({ webRuntime: () => false }));
const storedTail = vi.hoisted(() => vi.fn(async (..._args: unknown[]) => null));
vi.mock("../../lib/stored-tail", () => ({ storedTail }));

import { createBot, openBotChat, openBotHome } from "./bot-launch";

describe("openBotHome", () => {
	beforeEach(() => {
		tabsState.tabs = [];
		tabsState.openTab.mockClear();
		focusSessionTab.mockClear();
		storedTail.mockClear();
		botsState.bots = [];
	});

	it("reads the last rows of the chat it opens beside the open, never of a worker or a chat being replaced (#1009)", async () => {
		const bot = { id: "b1", folder: "/bot", home: "thread_home", sessions: ["thread_home", "thread_side"] };
		await openBotHome(bot);
		await openBotChat(bot, "thread_side");
		await openBotChat({ ...bot, device: "far" }, "thread_side");
		expect(storedTail.mock.calls).toEqual([
			["thread_home", undefined, "b1"],
			["thread_side", undefined, "b1"],
			["thread_side", "far", "b1"],
		]);
		storedTail.mockClear();
		await openBotHome(bot, undefined, true);
		await openBotChat(bot, "thread_worker");
		const homeless = { ...bot, home: null };
		await openBotHome(homeless);
		tabsState.tabs = [{ id: "home", kind: "agent", cwd: "/bot", sessionPath: "thread_home" }];
		await openBotHome(bot);
		expect(storedTail).not.toHaveBeenCalled();
	});

	it("asks the host for home when only an alias is open and focuses an exact native ID without a path (#881)", async () => {
		const bot = {
			id: "b1",
			folder: "/bot",
			home: "thread_home",
			sessions: ["thread_home", "thread_side"],
			sessionAliases: { thread_new: "thread_home" },
		};
		tabsState.tabs = [
			{ id: "home", kind: "agent", cwd: bot.folder, sessionPath: "thread_new" },
			{ id: "side", kind: "agent", cwd: bot.folder, sessionId: "thread_side" },
		];
		expect(await openBotHome(bot)).toBe("opened");
		expect(tabsState.openTab).toHaveBeenCalledExactlyOnceWith({
			cwd: bot.folder,
			localBot: bot.id,
			botHome: { id: bot.id, rotate: false },
			expects: "thread_home",
		});
		expect(await openBotChat(bot, "thread_side")).toBe("side");
		expect(focusSessionTab).toHaveBeenCalledExactlyOnceWith("side");
	});

	it("keeps a directly selected earlier chat separate from its registered replacement (#881)", async () => {
		const bot = {
			id: "b1",
			device: "far",
			folder: "/bot",
			home: "thread_home",
			sessions: ["thread_home", "thread_B"],
			sessionAliases: { thread_A: "thread_B" },
		};
		tabsState.tabs = [{ id: "held", device: "far", kind: "agent", cwd: bot.folder, sessionPath: "thread_A" }];
		expect(await openBotChat(bot, "thread_B")).toBe("opened");
		expect(tabsState.openTab).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ sessionPath: "thread_B", device: "far", botHome: { id: "b1", rotate: false } }),
		);
		expect(await openBotChat(bot, "thread_A")).toBe("held");
		expect(focusSessionTab).toHaveBeenCalledExactlyOnceWith("held");
		tabsState.tabs = [{ id: "current", device: "far", kind: "agent", cwd: bot.folder, sessionPath: "thread_B" }];
		expect(await openBotChat(bot, "thread_A")).toBe("opened");
		expect(tabsState.openTab).toHaveBeenLastCalledWith({
			cwd: bot.folder,
			kind: "agent",
			device: "far",
			sessionPath: "thread_A",
		});
	});

	it("opens a paired worker under a bot chat as the worker itself (#881)", async () => {
		const bot = { id: "b1", device: "far", folder: "/bot", home: "thread_home", sessions: ["thread_home"] };
		await openBotChat(bot, "thread_worker");
		expect(tabsState.openTab).toHaveBeenCalledExactlyOnceWith({
			cwd: bot.folder,
			kind: "agent",
			sessionPath: "thread_worker",
			device: "far",
		});
	});

	it("opens the requested file when no host alias links it to a shared tab (#881)", async () => {
		const bot = { id: "b1", folder: "/bot", home: "thread_home", sessions: ["thread_home", "/s/old.jsonl"] };
		tabsState.tabs = [
			{
				id: "moving",
				kind: "agent",
				cwd: bot.folder,
				shared: true,
				sessionPath: "thread_B",
			},
		];
		await openBotChat(bot, "/s/old.jsonl");
		expect(tabsState.openTab).toHaveBeenCalledExactlyOnceWith({
			localBot: bot.id,
			cwd: bot.folder,
			kind: "agent",
			sessionPath: "/s/old.jsonl",
		});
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

	it.each([{ status: "error" }, { status: "exited" }, { needsAccount: true }])(
		"asks the host to recover a home tab with %o",
		async state => {
			botsState.bots = [{ id: "b1", home: "/bot/home.jsonl" }];
			tabsState.tabs = [{ id: "stale", kind: "agent", cwd: "/bot", sessionPath: "/bot/home.jsonl", ...state }];
			expect(await openBotHome({ id: "b1", folder: "/bot" })).toBe("opened");
			expect(tabsState.openTab).toHaveBeenCalledWith({
				cwd: "/bot",
				localBot: "b1",
				botHome: { id: "b1", rotate: false },
			});
			expect(focusSessionTab).not.toHaveBeenCalled();
		},
	);

	it("leaves an explicitly selected chat on its own tab even when it failed", async () => {
		const home = "/bot/home.jsonl";
		tabsState.tabs = [{ id: "old", kind: "agent", cwd: "/bot", sessionPath: home, status: "error" }];
		expect(await openBotChat({ id: "b1", folder: "/bot", home }, home)).toBe("old");
		expect(focusSessionTab).toHaveBeenCalledWith("old");
		expect(tabsState.openTab).not.toHaveBeenCalled();
	});

	it("asks the host when the home tab is not open, and refreshes only that host after a new side chat", async () => {
		botsState.bots = [{ id: "b1", device: "far", home: "/far/bot/home.jsonl" }];
		expect(await openBotHome({ id: "b1", folder: "/far/bot", device: "far" })).toBe("opened");
		expect(tabsState.openTab).toHaveBeenLastCalledWith({
			cwd: "/far/bot",
			botHome: { id: "b1", rotate: false },
			device: "far",
			expects: "/far/bot/home.jsonl",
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
		expect(syncBotFeed).toHaveBeenCalledExactlyOnceWith("far", true);
	});
});

it("sends the preview on a paired create and keeps the host's final assignment", async () => {
	const made = { id: "bot-new", name: "Nova", folder: "/far/nova", avatarShape: "cloud", avatarColor: "mint" };
	command.mockResolvedValueOnce({ remote: [{ device: "far", bots: [made] }] });
	const avatar = { avatarColor: "iris", avatarShape: "cat", avatarAuto: true } as const;
	const result = await createBot({ name: "Nova", device: "far", avatar });
	expect(command).toHaveBeenCalledWith({ action: "create", device: "far", name: "Nova", ...avatar });
	expect(result).toEqual({ ...made, device: "far" });
});
