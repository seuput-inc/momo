/**
 * The strip's page tabs (a bot group's room, a bot's page) among the session tabs: where each stands, what a restart
 * keeps, and how focus, close, step and reorder treat both kinds of tab alike (`lib/strip-tabs.ts`).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Room } from "../../shared/bots";
import { installPageTabs } from "../lib/page-tab-keeper";
import { readPageTabs, writePageTabs } from "../lib/page-tab-memory";
import { moveStripItems } from "../lib/strip-move";
import { closePageTab, discardPageTab, focusStripAt, focusStripItem, stepStrip } from "../lib/strip-tabs";
import { closeActiveTab, closeTabsInScope, dismissSelectedTabs } from "../lib/tab-close";
import { installTabHistory, navigateHistory, useTabHistoryStore } from "../lib/tab-history";
import { setBotFileDraft, unsavedBotFiles, useBotFileDrafts } from "./bot-file-drafts";
import { useBotsStore } from "./bots";
import { openPageTab, pageTabId, stripItemsOf, usePageTabs } from "./page-tabs";
import { type SessionTab, useTabsStore } from "./tabs";
import { useUiStore } from "./ui";

const globals = globalThis as Record<string, unknown>;
const closeWindow = vi.fn();
const reorder = vi.fn(async () => true);
let kept: Map<string, string>;
let stops: (() => void)[] = [];

const session = (id: string, fields: Partial<SessionTab> = {}): SessionTab => ({
	id,
	cwd: "/w",
	kind: "agent",
	status: "ready",
	unreadDone: false,
	sessionPath: `/s/${id}.jsonl`,
	...fields,
});
const strip = () => stripItemsOf().map(item => item.id);
const shown = () => {
	const { destination, pageTab } = useUiStore.getState();
	return destination === "tab"
		? pageTab
		: destination === "session"
			? useTabsStore.getState().activeTabId
			: destination;
};
const room = (id: string) => ({ id, name: id }) as Room;
const rooms = (...ids: string[]) =>
	useBotsStore.setState({ live: true, state: { ...useBotsStore.getState().state, rooms: ids.map(room) } });

const botsAtStart = useBotsStore.getState();

function openWindow(slot = "0"): void {
	globals.window = {
		location: { search: `?slot=${slot}` },
		close: closeWindow,
		omp: {
			tabs: {
				reorder,
				list: vi.fn(async () => []),
				close: vi.fn(async () => true),
				setActive: vi.fn(async () => true),
				setView: vi.fn(async () => true),
			},
		},
	};
}

beforeEach(() => {
	kept = new Map();
	globals.localStorage = {
		getItem: (key: string) => kept.get(key) ?? null,
		setItem: (key: string, value: string) => void kept.set(key, value),
		removeItem: (key: string) => void kept.delete(key),
	};
	openWindow();
	useTabsStore.setState({ tabs: [session("a"), session("b")], activeTabId: "a", listed: true });
});

afterEach(() => {
	for (const stop of stops) stop();
	stops = [];
	usePageTabs.setState({ tabs: [], order: [] });
	useUiStore.setState({ destination: "session", pageTab: null });
	useTabsStore.getState().reset();
	useBotsStore.setState({ live: botsAtStart.live, state: botsAtStart.state });
	useTabHistoryStore.setState({ mru: [], back: [], forward: [] });
	delete globals.window;
	delete globals.localStorage;
	vi.clearAllMocks();
});

describe("a page tab's place in the strip", () => {
	it("opens at the right end, and only shows the one already open", () => {
		openPageTab("room", "r1");
		openPageTab("bot", "bot-1", "settings");
		expect(strip()).toEqual(["a", "b", "room:r1", "bot:bot-1"]);
		expect(shown()).toBe("bot:bot-1");

		openPageTab("room", "r1");
		expect(strip()).toEqual(["a", "b", "room:r1", "bot:bot-1"]);
		expect(shown()).toBe("room:r1");
		// The view a tab was left on stays unless one is asked for.
		openPageTab("bot", "bot-1");
		expect(usePageTabs.getState().tabs[1]?.view).toBe("settings");
		openPageTab("bot", "bot-1", "chats");
		expect(usePageTabs.getState().tabs[1]?.view).toBe("chats");
	});

	it("keeps its place as sessions open after it and its neighbour closes", () => {
		stops.push(installPageTabs());
		openPageTab("room", "r1");
		useTabsStore.setState({ tabs: [session("a"), session("b"), session("c")] });
		expect(strip()).toEqual(["a", "b", "room:r1", "c"]);
		useTabsStore.setState({ tabs: [session("a"), session("c")] });
		expect(strip()).toEqual(["a", "room:r1", "c"]);
	});

	it("moves among the sessions, and tells the core only of a session that moved", async () => {
		openPageTab("room", "r1");
		await moveStripItems(new Set(["room:r1"]), "a", false);
		expect(strip()).toEqual(["room:r1", "a", "b"]);
		expect(reorder).not.toHaveBeenCalled();

		await moveStripItems(new Set(["b"]), "room:r1", false);
		expect(strip()).toEqual(["b", "room:r1", "a"]);
		expect(reorder).toHaveBeenCalledTimes(1);
	});
});

describe("over a restart", () => {
	it("keeps the tabs, the one on screen, its view and the order by the sessions, whose tab ids change", () => {
		stops.push(installPageTabs());
		openPageTab("room", "r1");
		openPageTab("bot", "host\0bot-1", "settings");
		useTabsStore.setState({ tabs: [session("a"), session("b"), session("c")] });

		const memory = readPageTabs();
		expect(memory.active).toBe(pageTabId("bot", "host\0bot-1"));
		expect(memory.tabs.map(tab => [tab.kind, tab.key, tab.view])).toEqual([
			["room", "r1", ""],
			["bot", "host\0bot-1", "settings"],
		]);
		usePageTabs.setState({ tabs: memory.tabs, order: memory.order });
		useTabsStore.setState({
			tabs: ["a", "b", "c"].map(id => session(`new-${id}`, { sessionPath: `/s/${id}.jsonl` })),
			activeTabId: "new-a",
		});
		expect(strip()).toEqual(["new-a", "new-b", "room:r1", pageTabId("bot", "host\0bot-1"), "new-c"]);
	});

	it("waits for the core's own list: last run's ghosts do not rewrite the order", () => {
		const order = [{ id: "x", keys: ["/s/b.jsonl"] }, { id: "room:r1" }, { id: "y", keys: ["/s/a.jsonl"] }];
		usePageTabs.setState({ tabs: [{ id: "room:r1", kind: "room", key: "r1", view: "" }], order });
		useTabsStore.setState({ tabs: [session("a", { ghost: true })] });
		stops.push(installPageTabs());
		useTabsStore.setState({ tabs: [session("a", { ghost: true }), session("b", { ghost: true })] });
		expect(usePageTabs.getState().order).toEqual(order);
	});

	it("drops an older window's page tabs from a new one in its slot, never the first window's", () => {
		const start = (slot: string) => {
			openWindow(slot);
			usePageTabs.setState({
				tabs: [{ id: "room:r1", kind: "room", key: "r1", view: "" }],
				order: [{ id: "gone", keys: ["/s/gone.jsonl"] }, { id: "room:r1" }],
			});
			useUiStore.getState().showPageTab("room:r1");
			writePageTabs({ ...usePageTabs.getState(), active: "room:r1" });
			stops.push(installPageTabs());
		};
		start("0");
		expect(strip()).toContain("room:r1");
		stops.pop()?.();
		start("2");
		expect(strip()).toEqual(["a", "b"]);
		expect(shown()).toBe("a");
	});

	it("reads a damaged or foreign entry as no page tabs", () => {
		kept.set("omp.pageTabs:0", "{");
		expect(readPageTabs().tabs).toEqual([]);
		kept.set(
			"omp.pageTabs:0",
			JSON.stringify({ tabs: [{ kind: "shell", key: "x" }, null, { kind: "room" }], active: "x" }),
		);
		expect(readPageTabs()).toEqual({ tabs: [], active: null, order: [] });
		writePageTabs({ tabs: [], active: null, order: [] });
		expect(kept.size).toBe(0);
	});
});

describe("focus and close", () => {
	it("steps and jumps through both kinds of tab in the strip's order", async () => {
		openPageTab("room", "r1");
		await focusStripItem("a");
		expect(shown()).toBe("a");
		await stepStrip(-1);
		expect(shown()).toBe("room:r1");
		await stepStrip(1);
		expect(shown()).toBe("a");
		await focusStripAt("last");
		expect(shown()).toBe("room:r1");
		await focusStripAt(2);
		expect(shown()).toBe("b");
	});

	it("gives way to the tab focused before it", async () => {
		stops.push(installTabHistory());
		openPageTab("room", "r1");
		openPageTab("bot", "bot-1");
		await focusStripItem("b");
		openPageTab("bot", "bot-1");
		closePageTab("bot:bot-1");
		expect(shown()).toBe("b");
		openPageTab("room", "r1");
		openPageTab("bot", "bot-2");
		closePageTab("bot:bot-2");
		expect(shown()).toBe("room:r1");
	});

	it("closes in the background, and under a destination page, without moving the view", () => {
		openPageTab("room", "r1");
		openPageTab("bot", "bot-1");
		closePageTab("room:r1");
		expect(shown()).toBe("bot:bot-1");
		useUiStore.getState().openSettings();
		closePageTab("bot:bot-1");
		expect(shown()).toBe("settings");
		useUiStore.getState().leavePage();
		expect(shown()).toBe("a");
	});

	it("returns from Settings to the page tab it stood over", () => {
		openPageTab("room", "r1");
		useUiStore.getState().openSettings();
		useUiStore.getState().leavePage();
		expect(shown()).toBe("room:r1");
		// Esc on the tab itself is not a way out of it.
		useUiStore.getState().leavePage();
		expect(shown()).toBe("room:r1");
	});

	it("⌘W closes the page tab on screen, and never the window while another is open", () => {
		useTabsStore.setState({ tabs: [session("a")] });
		openPageTab("room", "r1");
		openPageTab("bot", "bot-1");
		expect(closeActiveTab()).toBe("closed");
		expect(strip()).toEqual(["a", "room:r1"]);
		useUiStore.getState().closeDestination();
		expect(closeActiveTab()).toBe("nothing");
		closePageTab("room:r1");
		expect(closeActiveTab()).toBe("window");
		expect(closeWindow).toHaveBeenCalledTimes(1);
	});

	it("Close others and Close to the right take page tabs along", async () => {
		openPageTab("room", "r1");
		openPageTab("bot", "bot-1");
		await closeTabsInScope("room:r1", "right");
		expect(strip()).toEqual(["a", "b", "room:r1"]);
		await closeTabsInScope("a", "others");
		expect(strip()).toEqual(["a"]);
		expect(shown()).toBe("a");
	});

	it("steps back and forward through page tabs, past one that closed", async () => {
		stops.push(installTabHistory());
		openPageTab("room", "r1");
		openPageTab("bot", "bot-1");
		await navigateHistory(-1);
		expect(shown()).toBe("room:r1");
		await navigateHistory(1);
		expect(shown()).toBe("bot:bot-1");
		closePageTab("room:r1");
		await navigateHistory(-1);
		expect(shown()).toBe("a");
	});

	it("goes back to the page tab left for another session, not to the session that stood under it", async () => {
		stops.push(installTabHistory());
		openPageTab("room", "r1");
		await focusStripItem("b");
		expect(shown()).toBe("b");
		await navigateHistory(-1);
		expect(shown()).toBe("room:r1");
		await navigateHistory(-1);
		expect(shown()).toBe("a");
		await navigateHistory(1);
		await navigateHistory(1);
		expect(shown()).toBe("b");
		// The session under it, picked for itself, is a step of its own.
		openPageTab("room", "r1");
		await focusStripItem("b");
		await focusStripItem("a");
		await navigateHistory(-1);
		expect(shown()).toBe("b");
	});
});

describe("unsaved edits of a bot's files", () => {
	const base = { exists: true, content: "Kind.", mtimeMs: 1, topics: [], history: [] };
	const edit = (bot: string) => setBotFileDraft(bot, "SOUL.md", { base, content: "Kind and brief." });
	const asked = () => useBotFileDrafts.getState().closing;

	it("keep their tab through every close, until the person says Discard", async () => {
		openPageTab("bot", "bot-1");
		openPageTab("room", "r1");
		edit("bot-1");
		await focusStripItem("a");
		// Close others leaves it with the tabs that need a decision, and asks nothing.
		expect(await closeTabsInScope("a", "others")).toBe(1);
		expect(strip()).toEqual(["a", "bot:bot-1"]);
		expect(asked()).toBeNull();
		// Its ✕, ⌘W and a close of the picked tabs bring it into view and ask.
		expect(closePageTab("bot:bot-1")).toBe(false);
		expect([shown(), asked()]).toEqual(["bot:bot-1", "bot:bot-1"]);
		useBotFileDrafts.setState({ closing: null });
		expect(closeActiveTab()).toBe("armed");
		expect(asked()).toBe("bot:bot-1");
		useBotFileDrafts.setState({ closing: null });
		openPageTab("room", "r2");
		useTabsStore.setState({ stripSelection: new Set(["bot:bot-1", "room:r2"]) });
		dismissSelectedTabs();
		expect(strip()).toEqual(["a", "bot:bot-1"]);
		expect(asked()).toBe("bot:bot-1");
		expect(unsavedBotFiles("bot-1")).toEqual(["SOUL.md"]);

		discardPageTab("bot:bot-1");
		expect(strip()).toEqual(["a"]);
		expect([asked(), unsavedBotFiles("bot-1")]).toEqual([null, []]);
	});

	it("hold no tab once the text is the file's again, nor another bot's", () => {
		openPageTab("bot", "bot-1");
		openPageTab("bot", "bot-2");
		edit("bot-1");
		expect(closePageTab("bot:bot-2")).toBe(true);
		setBotFileDraft("bot-1", "SOUL.md", { base, content: base.content });
		expect(closePageTab("bot:bot-1")).toBe(true);
	});
});

describe("a deleted group or bot", () => {
	it("closes its tab, but not one opened before the list names it", () => {
		rooms("r1");
		openPageTab("room", "r1");
		stops.push(installPageTabs());
		openPageTab("room", "new");
		rooms("r1");
		expect(strip()).toEqual(["a", "b", "room:r1", "room:new"]);
		rooms("new");
		expect(strip()).toEqual(["a", "b", "room:new"]);
		rooms();
		expect(strip()).toEqual(["a", "b"]);
		expect(shown()).toBe("a");
	});

	it("keeps last run's tab until the list is read live", () => {
		openPageTab("room", "r1");
		writePageTabs({ ...usePageTabs.getState(), active: null });
		stops.push(installPageTabs());
		useBotsStore.setState({ live: false, state: { ...useBotsStore.getState().state, rooms: [] } });
		expect(strip()).toContain("room:r1");
		rooms();
		expect(strip()).not.toContain("room:r1");
	});

	it("keeps a paired computer's group apart from the one here, and until that computer says it is gone", () => {
		const far = pageTabId("room", "mini\0r1");
		const theirs = { ...room("r1"), device: "mini" };
		let online = false;
		const list = (known: Room[]) =>
			useBotsStore.setState({
				live: true,
				hostLive: device => !device || online,
				state: { ...useBotsStore.getState().state, rooms: known },
			});
		const { hostLive } = useBotsStore.getState();
		stops.push(() => useBotsStore.setState({ hostLive }));
		list([room("r1"), theirs]);
		openPageTab("room", "r1");
		openPageTab("room", "mini\0r1");
		writePageTabs({ ...usePageTabs.getState(), active: null });
		stops.push(installPageTabs());
		list([theirs]);
		expect(strip()).toEqual(["a", "b", far]);
		// Away: nobody can say it is gone.
		list([]);
		expect(strip()).toContain(far);
		online = true;
		list([]);
		expect(strip()).not.toContain(far);
	});
});
