import { describe, expect, it, vi } from "vitest";
import { botRowOwners } from "../../../shared/bot-row-owners";
import type { Bot } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import { botTemplateWords } from "../../locales/bot-templates";
import { BOT_TEMPLATES } from "./bot-templates";
import {
	type BotChatFacts,
	type BotFacts,
	botChatHome,
	botFacts,
	botMatches,
	botWorkerChildren,
	freeBotName,
	remoteBotTree,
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
	lookAround: null,
	tidy: null,
	quiet: [],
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

it("prefers the local host-created home without changing the paired bot's destination", () => {
	const ada = bot("a", { chatHome: "/s/new" });
	expect(botChatHome(ada)).toBe("/s/new");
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

	it("keeps the person's order with a bot it does not name on top, and drops paused ones on request", () => {
		const bots = [bot("a"), bot("b"), bot("c", { paused: true }), bot("new", { createdAt: "2026-11-25T00:00:00Z" })];
		const order = sortBots(bots, "manual", ["c", "a", "b"], facts([]), false).map(b => b.id);
		expect(order).toEqual(["new", "c", "a", "b"]);
		expect(sortBots(bots, "manual", ["c", "a", "b"], facts([]), true).map(b => b.id)).toEqual(["new", "a", "b"]);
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
		const drift = row("C:\\Users\\Kim\\.omp\\agent\\sessions\\drift.jsonl", "C:\\code\\app");
		const loose = row("C:\\Users\\Kim\\.omp\\agent\\sessions\\loose.jsonl", "c:/users/kim/.omp/bots/ada", {
			kind: "chat",
		});
		const other = row("C:\\Users\\Kim\\.omp\\agent\\sessions\\work.jsonl", "C:\\code\\app");
		const options = { windows: true };
		const { chats } = remoteBotTree(ada, [other, loose, drift, home], projects, options);
		// The home chat first, then the newest.
		expect(chats.map(chat => chat.path)).toEqual([home.path, loose.path, drift.path]);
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
