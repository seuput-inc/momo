import { describe, expect, it, vi } from "vitest";
import { botRowOwners } from "../../../shared/bot-row-owners";
import type { Bot } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import type { ListedItem } from "../../../shared/items-v2";
import type { SessionSummary } from "../../../shared/session-summary";
import { botTemplateWords } from "../../locales/bot-templates";
import { BOT_TEMPLATES } from "./bot-templates";
import {
	type BotChatFacts,
	type BotFacts,
	botChatHome,
	botFacts,
	botMatches,
	botOrderKey,
	botTree,
	botTreeFacts,
	botWorkerChildren,
	botWorkRuns,
	freeBotName,
	itemWorkerDone,
	keepUnshownOrder,
	reorderBots,
	sortBots,
	withoutBotFolders,
} from "./bot-view";

const bot = (id: string, over: Partial<Bot> = {}): Bot => ({
	id,
	name: `Bot ${id}`,
	folder: `/b/${id}`,
	home: `/s/${id}-home.jsonl`,
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: 7,
	createdAt: "2026-11-01T00:00:00.000Z",
	...over,
});

const chat = (path: string, over: Partial<BotChatFacts> = {}): BotChatFacts => ({
	path,
	title: path,
	modified: "2026-11-20T00:00:00.000Z",
	waiting: null,
	running: false,
	failed: false,
	unread: false,
	...over,
});

it("shows the same host-owned Home on desktop and paired clients", () => {
	const ada = bot("a", { chatHome: "/s/new" });
	expect(botChatHome(ada)).toBe(ada.home);
	expect(botChatHome({ ...ada, device: "peer" })).toBe("/s/a-home.jsonl");
	expect(botChatHome(bot("a"))).toBe("/s/a-home.jsonl");
});

describe("a bot row's second line", () => {
	it("says paused first, then what waits on the person, its home chat winning a tie", () => {
		const ada = bot("a");
		const chats = [
			chat("/s/side", { waiting: "Waiting for your answer" }),
			chat("/s/a-home.jsonl", { waiting: "Wants your approval", title: "Home" }),
		];
		expect(botFacts({ ...ada, paused: true }, chats, 0).line).toEqual({ kind: "paused" });
		expect(botFacts(ada, chats, 2)).toMatchObject({
			needsYou: 4,
			line: { kind: "waiting", label: "Wants your approval", chat: "Home" },
		});
	});

	it("falls back from items needing the owner to work, an unseen end, the purpose and a first hello", () => {
		const ada = bot("a", { specialty: "Reviews pull requests." });
		expect(botFacts(ada, [chat("/s/x", { running: true })], 1).line).toEqual({ kind: "needsYou", count: 1 });
		expect(botFacts(ada, [chat("/s/x", { running: true, title: "Fix" })], 0).line).toEqual({
			kind: "working",
			chat: "Fix",
		});
		expect(botFacts(ada, [chat("/s/x", { unread: true, title: "Fix" })], 0).line).toEqual({
			kind: "done",
			chat: "Fix",
		});
		expect(botFacts(ada, [chat("/s/x")], 0).line).toEqual({ kind: "purpose", text: "Reviews pull requests." });
		expect(botFacts(bot("b"), [], 0).line).toEqual({ kind: "hello" });
	});
});

describe("the Bots section's order", () => {
	const facts = (entries: [string, Partial<BotFacts>][]) =>
		new Map(
			entries.map(([id, fact]) => [
				id,
				{
					needsYou: 0,
					working: false,
					failed: false,
					unread: false,
					latest: "2026-11-01T00:00:00.000Z",
					line: { kind: "idle" },
					...fact,
				} as BotFacts,
			]),
		);

	it("keeps the person's order with a bot it does not name at the bottom, and drops paused ones on request", () => {
		const bots = [bot("new", { createdAt: "2026-11-25T00:00:00Z" }), bot("a"), bot("b"), bot("c", { paused: true })];
		const order = sortBots(bots, "manual", ["c", "a", "b"], facts([]), false).map(b => b.id);
		expect(order).toEqual(["c", "a", "b", "new"]);
		expect(sortBots(bots, "manual", ["c", "a", "b"], facts([]), true).map(b => b.id)).toEqual(["a", "b", "new"]);
	});

	it("adds a new bot at the bottom, oldest first, with or without the person's order (#257)", () => {
		const first = bot("first", { createdAt: "2026-11-01T00:00:00Z" });
		const second = bot("second", { createdAt: "2026-11-10T00:00:00Z" });
		const newer = bot("newer", { createdAt: "2026-12-01T00:00:00Z" });
		const newest = bot("newest", { createdAt: "2026-12-09T00:00:00Z" });
		// Nobody ordered them: by creation, the newest last, whatever order the list came in.
		expect(sortBots([newest, second, newer, first], "manual", [], facts([]), false).map(b => b.id)).toEqual([
			"first",
			"second",
			"newer",
			"newest",
		]);
		// A dragged order keeps its places; the bots made since follow it, oldest first.
		expect(
			sortBots([newest, first, newer, second], "manual", ["second", "first"], facts([]), false).map(b => b.id),
		).toEqual(["second", "first", "newer", "newest"]);
	});

	it("keys a paired host's bot by its host, so one with a local bot's id keeps its own place", () => {
		const here = bot("a");
		const there = bot("a", { device: "studio" });
		const b = bot("b");
		expect(botOrderKey(here)).toBe("a");
		expect(botOrderKey(there)).toBe("studio\0a");
		const order = ["studio\0a", "b", "a"];
		expect(sortBots([here, there, b], "manual", order, facts([]), false)).toEqual([there, b, here]);
		// An order saved before the keys named a host's bot by its bare id: it still finds its place.
		expect(sortBots([b, there], "manual", ["a", "b"], facts([]), false)).toEqual([there, b]);
	});

	it("never drops this computer's bot beside a paired host's, whatever the sort or the saved order (#139)", () => {
		const here = bot("bot-0d12db461b44", { name: "모모", folder: "/Users/me/.momo/bots/모모-2".normalize("NFD") });
		const there = bot("bot-0d12db461b44", { name: "유유", device: "macbook" });
		for (const sort of ["manual", "smart", "recent", "name"] as const)
			for (const order of [[], ["macbook\0bot-0d12db461b44"], ["bot-0d12db461b44"], ["gone"]])
				for (const hidePaused of [false, true])
					expect(new Set(sortBots([there, here], sort, order, facts([]), hidePaused))).toEqual(
						new Set([here, there]),
					);
	});

	it("reorders by a drop: the dragged bot takes the place of the one it is over", () => {
		const bots = [bot("a"), bot("a", { device: "studio" }), bot("c")];
		expect(reorderBots(bots, "a", "c")).toEqual(["studio\0a", "c", "a"]);
		expect(reorderBots(bots, "c", "a")).toEqual(["c", "a", "studio\0a"]);
		expect(reorderBots(bots, "studio\0a", "a")).toEqual(["studio\0a", "a", "c"]);
		expect(reorderBots(bots, "a", "a")).toBeNull();
		expect(reorderBots(bots, "gone", "a")).toBeNull();
	});

	it("keeps a hidden bot's place when the shown ones are reordered", () => {
		const a = bot("a");
		const mac = bot("x", { device: "macbook" });
		const mini = bot("y", { device: "mini" });
		// The mini's bot is not listed now (its host is away): the drop reorders the other two around its place.
		expect(keepUnshownOrder(["a", "mini\0y", "macbook\0x"], [a, mac], ["macbook\0x", "a"])).toEqual([
			"macbook\0x",
			"mini\0y",
			"a",
		]);
		// A bot the order did not name yet joins at the end of the slots; a legacy bare id counts as its bot's slot.
		expect(keepUnshownOrder(["x", "gone"], [mac, mini], ["mini\0y", "macbook\0x"])).toEqual([
			"mini\0y",
			"gone",
			"macbook\0x",
		]);
		expect(keepUnshownOrder([], [a], ["a"])).toEqual(["a"]);
	});

	it("puts a bot that needs the person first, then the most recent", () => {
		const bots = [bot("a"), bot("b"), bot("c")];
		const known = facts([
			["a", { latest: "2026-11-10T00:00:00Z" }],
			["b", { latest: "2026-11-02T00:00:00Z", needsYou: 1 }],
			["c", { latest: "2026-11-20T00:00:00Z" }],
		]);
		expect(sortBots(bots, "smart", [], known, false).map(b => b.id)).toEqual(["b", "c", "a"]);
		expect(sortBots(bots, "recent", [], known, false).map(b => b.id)).toEqual(["c", "a", "b"]);
	});
});

describe("finding and naming bots", () => {
	it("matches the name or the purpose without accents or case", () => {
		const cafe = bot("a", { name: "Café helper", specialty: "Triage für Fehler" });
		expect(botMatches(cafe, "cafe")).toBe(true);
		expect(botMatches(cafe, "FUR")).toBe(true);
		expect(botMatches(cafe, "release")).toBe(false);
	});

	it("numbers a taken name", () => {
		expect(freeBotName("Scout", [bot("a", { name: "scout" }), bot("b", { name: "Scout 2" })])).toBe("Scout 3");
		expect(freeBotName("Rex", [bot("a", { name: "Scout" })])).toBe("Rex");
	});
});

it("restores the last confirmed worker owner on the first frame without live tabs", async () => {
	const saved = new Map<string, string>();
	vi.stubGlobal("localStorage", {
		getItem: (key: string) => saved.get(key) ?? null,
		setItem: (key: string, value: string) => void saved.set(key, value),
		removeItem: (key: string) => void saved.delete(key),
	});
	const feed = vi.fn();
	vi.stubGlobal("window", { omp: { bots: { itemsV2: feed } } });
	try {
		// Each import boots a new store; a static import would reuse its in-memory copy.
		vi.resetModules();
		const { useBotsStore } = await import("../../stores/bots");
		const a = bot("a");
		const b = bot("b");
		const row: SessionInfo = {
			path: "/s/worker.jsonl",
			cwd: "/repo",
			title: "Same task",
			id: "worker",
			messageCount: 2,
			created: a.createdAt,
			modified: a.createdAt,
			status: "complete",
			firstMessage: "",
			size: 100,
		};
		const worker = {
			session: row.path,
			cwd: row.cwd,
			title: "Same task",
			branch: null,
			since: a.createdAt,
			state: "closed" as const,
		};
		const state = (owner: Bot) =>
			[a, b].map(bot => (bot !== owner ? bot : { ...bot, workers: [{ ...worker, openedBySession: bot.home! }] }));
		for (const [i, owner] of [b, a].entries()) {
			feed.mockResolvedValueOnce({
				protocol: 2,
				kind: "seed",
				version: `host.${i}`,
				bots: state(owner),
				open: [],
				counts: {},
			});
			await useBotsStore.getState().command({ action: "get" });
		}

		// Leaving the page flushes the feed's queued snapshot before the next launch.
		(await import("../../lib/snapshot-cache")).snapshots().flush();
		vi.resetModules();
		const { useBotsStore: restored } = await import("../../stores/bots");
		const available = new Map([[row.path, row]]);
		const owners = restored.getState().state.bots.flatMap(bot => {
			const chats = [{ ...row, path: bot.home!, cwd: bot.folder }];
			return (
				botWorkerChildren(bot, chats, available, undefined)
					.get(bot.home!)
					?.map(worker => [bot.id, worker.path]) ?? []
			);
		});
		expect(owners).toEqual([["a", row.path]]);
	} finally {
		vi.unstubAllGlobals();
		vi.resetModules();
	}
});

describe("template words", () => {
	it("every template has its own words in English and in Korean", () => {
		for (const template of BOT_TEMPLATES) {
			const en = botTemplateWords("en", template.id);
			const ko = botTemplateWords("ko", template.id);
			for (const part of ["name", "line", "first", "example"] as const) {
				expect(en[part], `${template.id}.${part}`).not.toBe("");
				expect(ko[part], `${template.id}.${part}`).not.toBe(en[part]);
			}
		}
	});
});

describe("a paired host's bot's chats", () => {
	const row = (path: string, cwd: string, over: Partial<SessionInfo> = {}): SessionInfo => ({
		path,
		id: path,
		title: path,
		cwd,
		created: "2026-11-20T00:00:00.000Z",
		modified: "2026-11-20T00:00:00.000Z",
		messageCount: 2,
		size: 10,
		status: "complete",
		firstMessage: "hi",
		device: "desk",
		...over,
	});
	const projects = { projects: [], removed: [], worktrees: {} };

	it("keeps registered native side chats when the host catalog omits bots, and merges a journal by its view path", () => {
		const ada = bot("ada", {
			device: "desk",
			folder: "/bots/ada",
			home: "thread_home",
			sessions: ["thread_home", "thread_first", "thread_second"],
		});
		const facts = botTreeFacts(projects);
		const paths = (rows: SessionInfo[]) => botTree(ada, rows, facts).chats.map(chat => chat.path);
		expect(paths([])).toEqual(["thread_first", "thread_second"]);
		const journal = (id: string) =>
			row(`momo-journal:codex:hash-${id}`, ada.folder, {
				viewPath: id,
				catalogHistory: true,
				messageCount: 0,
				firstMessage: "",
				title: null,
			});
		expect(paths([journal("thread_home"), journal("thread_first")])).toEqual([
			"thread_home",
			"thread_first",
			"thread_second",
		]);
		const first = journal("thread_first");
		expect(botTree(ada, [{ ...first, device: "other", title: "Private" }], facts).chats[0]?.title).toBeNull();
		expect(botTree(ada, [first], { archived: [first.id] }).chats.map(chat => chat.path)).toEqual(["thread_second"]);
		expect(botTree(ada, [], { archived: ["thread_first"] }).chats.map(chat => chat.path)).toEqual(["thread_second"]);
	});

	it("shows a paired empty stock chat only while open and replaces its live row when indexed", () => {
		const ada = bot("ada", { device: "desk", sessions: ["/s/new.jsonl"] });
		const tab = {
			id: "new",
			cwd: ada.folder,
			kind: "agent",
			status: "ready",
			unreadDone: false,
			sessionPath: "/s/new.jsonl",
		} as const;
		const stock = row(tab.sessionPath, ada.folder, { messageCount: 0, title: null, firstMessage: "" });
		expect(botTree(ada, [stock], { tabs: [tab] }).chats).toEqual([]);
		const tabs = [{ ...tab, device: "desk" }];
		expect(botTree(ada, [stock], { tabs }).chats).toMatchObject([{ liveTabId: "new" }]);
		const saved = { ...stock, title: "First message" };
		expect(botTree(ada, [saved], { tabs }).chats).toEqual([saved]);
	});

	it("lists, by the Windows host's spelling rules, every row its section leaves out", () => {
		const ada = bot("ada", {
			device: "desk",
			folder: "C:\\Users\\Kim\\.omp\\bots\\ada",
			home: "c:/users/kim/.omp/agent/sessions/home.jsonl",
			sessions: ["C:/Users/Kim/.omp/agent/sessions/drift.jsonl"],
		});
		const home = row("C:\\Users\\Kim\\.omp\\agent\\sessions\\home.jsonl", ada.folder, {
			modified: "2026-11-19T00:00:00.000Z",
		});
		const drift = row("C:\\Users\\Kim\\.omp\\agent\\sessions\\drift.jsonl", "C:\\code\\app", {
			created: "2026-11-18T00:00:00.000Z",
		});
		const loose = row("C:\\Users\\Kim\\.omp\\agent\\sessions\\loose.jsonl", "c:/users/kim/.omp/bots/ada", {
			kind: "chat",
			created: "2026-11-21T00:00:00.000Z",
			modified: "2026-11-22T00:00:00.000Z",
		});
		const other = row("C:\\Users\\Kim\\.omp\\agent\\sessions\\work.jsonl", "C:\\code\\app");
		const options = { windows: true };
		const { chats } = botTree(ada, [other, loose, drift, home], botTreeFacts(projects), options);
		// The home chat first, then the rest oldest first: a newer chat lands at the bottom, however recently an older
		// one was active (#257).
		expect(chats.map(chat => chat.path)).toEqual([home.path, drift.path, loose.path]);
		const owners = botRowOwners([ada], options);
		expect(withoutBotFolders([{ cwd: "c:/Users/kim/.omp/bots/ada/" }, { cwd: "C:\\code\\app" }], owners)).toEqual([
			{ cwd: "C:\\code\\app" },
		]);
	});

	it("keeps a Mac host's folders apart by case", () => {
		const ada = bot("ada", { device: "mac", folder: "/Users/kim/.omp/bots/Ada" });
		const owners = botRowOwners([ada], { windows: false });
		expect(withoutBotFolders([{ cwd: "/Users/kim/.omp/bots/ada" }], owners)).toHaveLength(1);
		expect(withoutBotFolders([{ cwd: "/Users/kim/.omp/bots/Ada/" }], owners)).toHaveLength(0);
	});
});

describe("botWorkRuns: work no chat row shows still turns the bot's arc", () => {
	const summary = (sessionPath: string, cwd: string, over: Partial<SessionSummary> = {}): SessionSummary => ({
		sessionPath,
		tabId: `t-${sessionPath}`,
		cwd,
		kind: "agent",
		status: "running",
		agents: [],
		...over,
	});
	const item = (status: ListedItem["status"], live: boolean) =>
		({ id: "i1", bot: "a", number: 1, status, ...(live ? { live: true } : {}) }) as unknown as ListedItem;

	it("reads a running session in its folder, an unsaved chat and any backend's", () => {
		const ada = bot("a");
		expect(botWorkRuns(ada, [summary("/s/x.jsonl", "/b/a")], [])).toBe(true);
		expect(botWorkRuns(ada, [summary("unsaved:t1", "/b/a")], [])).toBe(true);
		expect(botWorkRuns(ada, [summary("momo-pending-1", "/b/a", { backend: "claude_code" } as never)], [])).toBe(true);
		expect(botWorkRuns(ada, [summary("/s/x.jsonl", "/b/a", { status: "ready" })], [])).toBe(false);
		expect(botWorkRuns(ada, [summary("/s/x.jsonl", "/b/other")], [])).toBe(false);
	});

	it("reads its workers in projects by session or tab, and a worker record no summary names yet", () => {
		const worker = {
			session: "/s/w.jsonl",
			title: "Fix",
			cwd: "/code/app",
			branch: null,
			since: "2026-11-20T00:00:00.000Z",
			state: "idle" as const,
		};
		const ada = bot("a", { workers: [worker] });
		expect(botWorkRuns(ada, [summary("/s/w.jsonl", "/code/app")], [])).toBe(true);
		expect(
			botWorkRuns(
				bot("a", { workers: [{ ...worker, session: "tab-9" }] }),
				[summary("unsaved:tab-9", "/code/app", { tabId: "tab-9" })],
				[],
			),
		).toBe(true);
		expect(botWorkRuns(ada, [summary("/s/w.jsonl", "/code/app", { status: "ready" })], [])).toBe(false);
		// The record says working and no summary names it: it counts; a summary that names it idle outranks the record.
		const busy = bot("a", { workers: [{ ...worker, state: "working" }] });
		expect(botWorkRuns(busy, [], [])).toBe(true);
		expect(botWorkRuns(busy, [summary("/s/w.jsonl", "/code/app", { status: "ready" })], [])).toBe(false);
	});

	it("reads a paired host's bot by its worker links on that host's summaries", () => {
		const rex = bot("r", {
			device: "studio",
			workerLinks: [{ session: "/h/w.jsonl", openedBySession: "/h/home.jsonl" }],
		});
		expect(botWorkRuns(rex, [summary("/h/w.jsonl", "/h/code")], [])).toBe(true);
		expect(botWorkRuns(rex, [summary("/h/other.jsonl", "/h/code")], [])).toBe(false);
	});

	it("turns a paired host's idle bot working while a worker its chat opened runs there, by the host's openers (#55)", () => {
		// The host's copy names no worker yet (or no longer): only the host's own list says who opened each session.
		const momo = bot("m", { device: "mini", home: "/h/m-home.jsonl", folder: "/h/bots/m", workerLinks: [] });
		const rows = [
			{ path: "/h/m-home.jsonl", cwd: "/h/bots/m", openedBySession: null },
			{ path: "/h/w1.jsonl", cwd: "/h/work/a", openedBySession: "/h/m-home.jsonl" },
			{ path: "/h/w2.jsonl", cwd: "/h/work/b", openedBySession: "/h/m-home.jsonl" },
			// A worker's own worker counts too; a session someone else opened does not.
			{ path: "/h/w1-child.jsonl", cwd: "/h/work/a", openedBySession: "/h/w1.jsonl" },
			{ path: "/h/other.jsonl", cwd: "/h/work/c", openedBySession: "/h/someone.jsonl" },
		];
		const homeIdle = summary("/h/m-home.jsonl", "/h/bots/m", { status: "ready" });
		const working = (status: SessionSummary["status"]) => [
			homeIdle,
			summary("/h/w1.jsonl", "/h/work/a", { status }),
			summary("/h/w2.jsonl", "/h/work/b", { status }),
		];
		const facts = (summaries: SessionSummary[]) =>
			botFacts(momo, [], 0, botWorkRuns(momo, summaries, [], undefined, rows));
		// Both workers run, the home chat is idle: the bot's row turns its arc.
		expect(facts(working("running")).working).toBe(true);
		// One still runs.
		expect(
			facts([
				homeIdle,
				summary("/h/w1.jsonl", "/h/work/a"),
				summary("/h/w2.jsonl", "/h/work/b", { status: "ready" }),
			]).working,
		).toBe(true);
		// Both end: the arc stops at once.
		expect(facts(working("ready")).working).toBe(false);
		expect(facts([homeIdle]).working).toBe(false);
		// A grandchild works, and an unrelated session does not make the bot work.
		expect(facts([homeIdle, summary("/h/w1-child.jsonl", "/h/work/a")]).working).toBe(true);
		expect(facts([homeIdle, summary("/h/other.jsonl", "/h/work/c")]).working).toBe(false);
		// Without the host's list it cannot know (as before).
		expect(botWorkRuns(momo, working("running"), [])).toBe(false);
	});

	it("follows a Windows host's openers whatever their spelling (#55)", () => {
		const win = bot("w", {
			device: "pc",
			folder: "C:\\Users\\a\\.momo\\bots\\w",
			home: "C:\\Users\\a\\.omp\\sessions\\w\\home.jsonl",
			workerLinks: [],
		});
		const rows = [
			{
				path: "c:/users/a/.omp/sessions/code/fix.jsonl",
				cwd: "C:\\code",
				openedBySession: "c:/Users/A/.omp/sessions/w/home.jsonl",
			},
		];
		expect(
			botWorkRuns(
				win,
				[summary("C:\\Users\\a\\.omp\\sessions\\code\\fix.jsonl", "C:\\code")],
				[],
				{ windows: true },
				rows,
			),
		).toBe(true);
	});

	it("turns a paired host's idle bot working for delegated non-OMP and unsaved worktree workers (#90)", () => {
		// Real-world scenario: Windows desktop viewing Mac mini's bot (`momo`) whose Home chat is idle while two
		// Antigravity workers it opened via `momo_session_open` run in project worktrees.
		const momo = bot("momo", {
			device: "mini",
			folder: "/Users/owner/.momo/bots/momo",
			home: "agy-momo-home",
			sessions: ["agy-momo-home"],
			workerLinks: [],
		});
		const rows = [
			{
				path: "momo-journal:antigravity:hash-w1",
				viewPath: "agy-w1",
				sessionRef: "momo-live:w1",
				ownerTabId: "tab-w1",
				cwd: "/Users/owner/momo/workspaces/momo/agent-40db850a",
				openedBySession: "agy-momo-home",
			},
			{
				path: "momo-live:w2",
				sessionRef: "momo-live:w2",
				ownerTabId: "tab-w2",
				cwd: "/Users/owner/momo/workspaces/momo/agent-99aa22bb",
				openedBySession: "agy-momo-home",
			},
			// A grandchild non-OMP worker opened by w1's raw native session id.
			{
				path: "momo-journal:antigravity:hash-w1-child",
				viewPath: "agy-w1-child",
				ownerTabId: "tab-w1-child",
				cwd: "/Users/owner/momo/workspaces/momo/agent-cc33dd44",
				openedBySession: "agy-w1",
			},
			{
				path: "momo-journal:antigravity:hash-other",
				viewPath: "agy-other",
				ownerTabId: "tab-other",
				cwd: "/Users/owner/work/momo",
				openedBySession: null,
			},
		];
		const homeIdle = summary("agy-momo-home", "/Users/owner/.momo/bots/momo", { status: "ready", tabId: "tab-home" });
		const w1 = (status: SessionSummary["status"]) =>
			summary("agy-w1", "/Users/owner/momo/workspaces/momo/agent-40db850a", { status, tabId: "tab-w1" });
		const w2Unsaved = (status: SessionSummary["status"]) =>
			summary("unsaved:tab-w2", "/Users/owner/momo/workspaces/momo/agent-99aa22bb", { status, tabId: "tab-w2" });

		// 1. Both non-OMP workers running while Home is idle: matched via hostLists viewPath & ownerTabId even with empty workerLinks.
		expect(botWorkRuns(momo, [homeIdle, w1("running"), w2Unsaved("running")], [], { windows: false }, rows)).toBe(
			true,
		);
		// 2. Only the unsaved worker running: matched via ownerTabId.
		expect(botWorkRuns(momo, [homeIdle, w1("ready"), w2Unsaved("running")], [], { windows: false }, rows)).toBe(true);
		// 3. Only the grandchild non-OMP worker running: matched across viewPath hop.
		expect(
			botWorkRuns(
				momo,
				[
					homeIdle,
					summary("agy-w1-child", "/Users/owner/momo/workspaces/momo/agent-cc33dd44", { tabId: "tab-w1-child" }),
				],
				[],
				{ windows: false },
				rows,
			),
		).toBe(true);
		// 4. Both finish, or only an unrelated session runs: bot stops working.
		expect(botWorkRuns(momo, [homeIdle, w1("ready"), w2Unsaved("ready")], [], { windows: false }, rows)).toBe(false);
		expect(
			botWorkRuns(
				momo,
				[homeIdle, summary("agy-other", "/Users/owner/work/momo", { tabId: "tab-other" })],
				[],
				{ windows: false },
				rows,
			),
		).toBe(false);
		// 5. Via paired workerLinks carrying tabId (even before hostLists arrives): still turns working!
		const withLinks = bot("momo", {
			...momo,
			workerLinks: [
				{ session: "agy-w1", openedBySession: "agy-momo-home", tabId: "tab-w1" },
				{ session: "tab-w2", openedBySession: "agy-momo-home", tabId: "tab-w2" },
			],
		});
		expect(botWorkRuns(withLinks, [homeIdle, w1("running")], [], { windows: false }, [])).toBe(true);
		expect(botWorkRuns(withLinks, [homeIdle, w2Unsaved("running")], [], { windows: false }, [])).toBe(true);
		expect(botWorkRuns(withLinks, [homeIdle, w1("ready"), w2Unsaved("ready")], [], { windows: false }, [])).toBe(
			false,
		);
	});

	it("reads a Windows bot's work whatever the path's case, slashes or trailing separator (#42)", () => {
		const win = bot("w", {
			folder: "C:\\Users\\admin\\.momo\\bots\\w",
			home: "C:\\Users\\admin\\.omp\\agent\\sessions\\w\\home.jsonl",
			workers: [
				{
					session: "C:\\Users\\admin\\.omp\\agent\\sessions\\code\\fix.jsonl",
					title: "Fix",
					cwd: "C:\\code\\app",
					branch: null,
					since: "2026-11-20T00:00:00.000Z",
					state: "idle",
				},
			],
		});
		// This Windows computer's own bot (no host rules given, and the Windows rules).
		for (const options of [undefined, { windows: true }]) {
			expect(
				botWorkRuns(
					win,
					[summary("c:/Users/admin/.omp/agent/sessions/w/x.jsonl", "c:/Users/admin/.momo/bots/w/")],
					[],
					options,
				),
			).toBe(true);
			expect(
				botWorkRuns(
					win,
					[summary("\\\\?\\C:\\s\\x.jsonl", "\\\\?\\c:\\users\\ADMIN\\.momo\\bots\\w")],
					[],
					options,
				),
			).toBe(true);
			// A worker in a project, its file spelled with the other slash and drive case.
			expect(
				botWorkRuns(
					win,
					[summary("c:/users/admin/.omp/agent/sessions/code/fix.jsonl", "c:/code/app")],
					[],
					options,
				),
			).toBe(true);
			expect(
				botWorkRuns(
					win,
					[summary("c:/Users/admin/.omp/agent/sessions/w/x.jsonl", "c:/Users/admin/.momo/bots/w2")],
					[],
					options,
				),
			).toBe(false);
		}
	});

	it("reads a paired Windows host's bot from a Mac, by the host's path rules (#42)", () => {
		const rex = bot("r", {
			device: "win-pc",
			folder: "C:\\Users\\admin\\.momo\\bots\\r",
			workerLinks: [
				{ session: "C:\\Users\\admin\\.omp\\agent\\sessions\\p\\w.jsonl", openedBySession: "C:\\h\\home.jsonl" },
			],
		});
		const windows = { windows: true };
		expect(botWorkRuns(rex, [summary("c:/users/admin/.omp/agent/sessions/p/w.jsonl", "D:/code")], [], windows)).toBe(
			true,
		);
		expect(botWorkRuns(rex, [summary("c:/x.jsonl", "c:/users/admin/.momo/bots/r/")], [], windows)).toBe(true);
		// A host that has not said its platform: a drive path still compares as Windows.
		expect(botWorkRuns(rex, [summary("c:/x.jsonl", "c:/users/admin/.momo/bots/r/")], [], undefined)).toBe(true);
		// A summary of an older host without a tab id never names a worker link without one.
		expect(
			botWorkRuns(
				rex,
				[summary("c:/other.jsonl", "D:/code", { tabId: undefined as unknown as string })],
				[],
				windows,
			),
		).toBe(false);
	});

	it("reads an item In progress whose session still works, as its glyph turns", () => {
		const ada = bot("a");
		expect(botWorkRuns(ada, [], [item("working", true)])).toBe(true);
		expect(botWorkRuns(ada, [], [item("working", false)])).toBe(false);
		expect(botWorkRuns(ada, [], [item("waiting", true)])).toBe(false);
	});

	it("makes botFacts working without a running chat row", () => {
		const ada = bot("a");
		expect(botFacts(ada, [], 0).working).toBe(false);
		expect(botFacts(ada, [], 0, true).working).toBe(true);
		expect(botFacts(ada, [chat("/s/x")], 0, true).working).toBe(true);
	});

	it("marks a working item whose linked worker finished and is idle as pending review", () => {
		const baseSummary = {
			id: "i1",
			bot: "a",
			number: 1,
			session: "/s/a-home.jsonl",
			title: "Sync board",
			status: "working" as const,
			version: 1,
			createdAt: "2026-12-01T00:00:00.000Z",
			updatedAt: "2026-12-01T00:00:00.000Z",
			touched: 1,
			askedAt: null,
			sessionLinks: ["/s/w1.jsonl"],
			lastEvent: 2,
			othersLast: 2,
		};
		expect(itemWorkerDone({ ...baseSummary, workerDone: true })).toBe(true);
		expect(itemWorkerDone({ ...baseSummary, live: true, workerDone: true })).toBe(false);
		expect(itemWorkerDone({ ...baseSummary, status: "done", workerDone: true })).toBe(false);
		expect(itemWorkerDone(baseSummary)).toBe(false);
		const detailItem: ListedItem = {
			...baseSummary,
			links: [{ kind: "session", ref: "/s/w1.jsonl", state: "done" }],
			events: [{ id: 2, at: "2026-12-01T00:01:00.000Z", actor: "bot", kind: "worker", state: "done" }],
		};
		expect(itemWorkerDone(detailItem)).toBe(true);
		expect(
			itemWorkerDone({
				...detailItem,
				links: [{ kind: "session", ref: "/s/w1.jsonl", state: "working" }],
			}),
		).toBe(false);
	});
});
