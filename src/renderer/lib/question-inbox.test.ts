import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, Item } from "../../shared/bots";
import type { Schedule } from "../../shared/schedules";
import type { SessionSummary } from "../../shared/session-summary";
import { useBotsStore } from "../stores/bots";
import { useExtensionUiStore } from "../stores/extension-ui";
import { useRemoteStore } from "../stores/remote";
import { useTabsStore } from "../stores/tabs";
import { useToastStore } from "../stores/toast";
import { useUiStore } from "../stores/ui";
import * as web from "../web/runtime";
import { type QuestionRow, questionRows } from "./question-inbox";
import { groupQuestions, openQuestionInChat } from "./question-inbox-view";

const t = (key: string) => key;
const bot: Bot = {
	id: "b",
	name: "Courier",
	folder: "/work/project",
	home: "/s/home",
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: "",
};
const at = new Date(1000).toISOString();
const item: Item = {
	id: "item",
	number: 1,
	bot: bot.id,
	session: "/s/home",
	title: "Launch",
	status: "needs_you",
	question: { text: "Where?", options: ["Test", "Live"], recommended: 0, id: 11 },
	links: [],
	createdAt: at,
	updatedAt: at,
	events: [{ actor: "bot", kind: "asked", id: 11, at }],
	version: 1,
};
const session: SessionSummary = {
	tabId: "tab",
	sessionPath: "/s/home",
	title: "첫 인사",
	cwd: bot.folder,
	kind: "agent",
	status: "ready",
	agents: [],
	ask: "approval",
	requests: [
		{ id: "r1", kind: "input", label: "Choose a region", askedAt: 3000 },
		{ id: "r2", kind: "approval", label: "Allow tool: read", askedAt: 2000 },
	],
};
const empty = { schedules: [] };

describe("question inbox", () => {
	it("groups bot items and live requests by the bot's registered name without changing their paths", () => {
		const managed = { ...bot, name: "모모", folder: "/fixture/.momo/bots/모모-2" };
		const live = { ...session, cwd: managed.folder };
		const rows = questionRows({ bots: [managed], items: [item] }, [{ summaries: [live] }], empty, 5000, t);
		expect(rows.map(row => row.project)).toEqual(["모모", "모모", "모모"]);
		expect(groupQuestions(rows)).toHaveLength(1);
		expect(rows.find(row => "session" in row)?.session.cwd).toBe(managed.folder);
	});

	it("orders a summary-only question by its asking time, not the latest item update", () => {
		const { events: _events, links: _links, ...fields } = item;
		const summary = { ...fields, touched: 30, sessionLinks: [], lastEvent: 30, othersLast: 11, askedAt: 2500 };
		const rows = questionRows({ bots: [bot], items: [summary] }, [{ summaries: [session] }], empty, 5000, t);
		expect(rows.map(row => [row.source, row.askedAt])).toEqual([
			["approval", 2000],
			["item", 2500],
			["ask", 3000],
		]);
	});

	it("keeps all requests of an unviewed session, isolates identical hosts' ids and orders a bot's rows by when asked", () => {
		const rows = questionRows(
			{ bots: [bot, { ...bot, device: "peer" }], items: [item, { ...item, device: "peer" }] },
			[{ summaries: [session] }, { device: "peer", name: "Laptop", summaries: [session] }],
			empty,
			5000,
			t,
		);
		expect(new Set(rows.map(row => row.key)).size).toBe(6);
		expect(rows.filter(row => row.source !== "item").map(row => row.title)).toEqual(
			Array(4).fill("bots.chats.homeOf"),
		);
		const groups = groupQuestions(rows);
		expect(groups).toHaveLength(2);
		expect(groups[0]?.key).not.toBe(groups[1]?.key);
		for (const group of groups) {
			expect(group.project).toBe("project");
			expect(group.askers.map(asker => asker.asker)).toEqual(["Courier"]);
			expect(group.askers[0]?.rows.map(row => row.source)).toEqual(["item", "approval", "ask"]);
		}
	});

	it("merges the dock's prompt with its host copy, not another session's or device's, and keeps bot items", () => {
		const rows = questionRows(
			{ bots: [bot], items: [item] },
			[{ summaries: [session, { ...session, sessionPath: "/s/other" }] }, { summaries: [session], device: "peer" }],
			empty,
			5000,
			t,
			{
				tabId: "here",
				tab: {
					id: "here",
					cwd: bot.folder,
					kind: "agent",
					sessionPath: session.sessionPath,
					status: "ready",
					unreadDone: false,
				},
				pendingRequests: [
					{ type: "extension_ui_request", id: "r1", method: "input", title: "The local question" },
					{ type: "extension_ui_request", id: "r2", method: "input", title: "Paste code" },
					{ type: "extension_ui_request", id: "r3", method: "input", title: "Not listed yet" },
				],
				loginRequestIds: { r2: true },
				arrivedAt: { r1: 10, r3: 20 },
			},
		);
		const here = rows.filter(
			row => !row.device && (!("session" in row) || row.session.sessionPath === session.sessionPath),
		);
		expect(here.map(row => row.detail)).toEqual(["The local question", "Not listed yet", "Where?"]);
		expect(here[0]).toMatchObject({ source: "ask", requestId: "r1", localTabId: "here" });
		expect(rows.filter(row => row.detail === "Choose a region")).toHaveLength(2);
		expect(rows.filter(row => "session" in row && row.requestId === "r2")).toHaveLength(2);
	});

	it("does not conflate ordinary sessions with the same displayed title in the same project", () => {
		const other = { ...session, title: "Checks" };
		const rows = questionRows(
			{ bots: [], items: [] },
			[{ summaries: [other, { ...other, sessionPath: "/s/other" }] }],
			empty,
			0,
			t,
		);
		expect(groupQuestions(rows)[0]?.askers.map(group => group.rows.length)).toEqual([2, 2]);
	});

	it("removes withdrawn, self-decided, snoozed and closed questions; a replacement keeps the row, not the old answer id", () => {
		const build = (next: Item) => questionRows({ bots: [bot], items: [next] }, [], empty, 2000, t);
		const original = build(item)[0];
		const replaced = build({ ...item, question: { id: 12, text: "When?", options: [] } })[0];
		expect(replaced).toMatchObject({
			key: original?.key,
			detail: "When?",
			item: { question: { id: 12 } },
			askedAt: null,
		});
		for (const kind of ["withdrawn", "self_decided"] as const) {
			expect(
				build({
					...item,
					status: "working",
					question: undefined,
					events: [...item.events, { actor: "bot", kind, id: 12, at, question: 11, text: "Use staging" }],
				}),
			).toEqual([]);
		}
		expect(build({ ...item, closedAt: at })).toEqual([]);
		expect(build({ ...item, snoozedUntil: new Date(2001).toISOString() })).toEqual([]);
		expect(build({ ...item, snoozedUntil: new Date(2000).toISOString() })).toHaveLength(1);
	});

	it("keeps an older host's open ask without inventing its request id or age, and omits a down session", () => {
		const old = { ...session, requests: undefined };
		const rows = questionRows(
			{ bots: [], items: [] },
			[{ summaries: [old, { ...session, status: "exited" }] }],
			empty,
			0,
			t,
		);
		expect(rows).toHaveLength(1);
		expect(rows[0]).toMatchObject({ source: "approval", requestId: undefined, askedAt: null });
	});

	it("lists only the bot connector's still-open requests, never grants them, and carries no schedule command", () => {
		const schedule: Schedule = {
			id: "connector",
			cwd: bot.folder,
			name: "Messages",
			prompt: "private",
			enabled: true,
			model: null,
			autoApprove: false,
			createdAt: at,
			frequency: { kind: "event", event: { source: "slack", account: "account", from: ["member"] } },
		};
		const person = { name: "Ada", person: "new", place: "Slack", at };
		const rows = questionRows(
			{ bots: [bot], items: [] },
			[],
			{
				schedules: [schedule],
				asking: {
					connector: [person, { ...person, person: "member" }, { ...person, person: "declined", declined: true }],
				},
			},
			0,
			t,
		);
		expect(rows).toHaveLength(1);
		expect(rows[0]).toMatchObject({ source: "access", scheduleId: "connector", person, askedAt: 1000 });
		expect(JSON.stringify(rows)).not.toContain("private");
		// A paired host's bot of the same id is asked there, and only its own schedules count for it.
		const held = { schedules: [schedule], asking: { connector: [person] } };
		const across = questionRows(
			{ bots: [bot, { ...bot, device: "peer" }], items: [] },
			[{ device: "peer", name: "Laptop", summaries: [] }],
			empty,
			0,
			t,
			undefined,
			new Map([["peer", held]]),
		);
		expect(across).toHaveLength(1);
		expect(across[0]).toMatchObject({ source: "access", device: "peer", deviceName: "Laptop" });
	});
});

describe("openQuestionInChat", () => {
	const previousWindow = globalThis.window;

	afterEach(() => {
		if (previousWindow === undefined) delete (globalThis as Record<string, unknown>).window;
		else (globalThis as Record<string, unknown>).window = previousWindow;
		useTabsStore.setState({ tabs: [], activeTabId: null });
		useExtensionUiStore.getState().clearAll();
		useBotsStore.setState({ state: { bots: [], items: [] } });
		useRemoteStore.getState().reset();
		useUiStore.setState({ destination: "session" });
		useToastStore.setState({ toasts: [] });
		vi.restoreAllMocks();
	});

	it("selects only a still-pending question from the active pane before its tab is listed", async () => {
		useTabsStore.setState({ tabs: [], activeTabId: "here" });
		const ui = useExtensionUiStore.getState();
		ui.pushRequest({ type: "extension_ui_request", id: "ask", method: "input", title: "Where?" });
		const [ask] = questionRows({ bots: [], items: [] }, [], empty, 5000, t, {
			tabId: "here",
			...useExtensionUiStore.getState(),
		});
		if (ask?.source !== "ask") throw new Error("missing local question");
		await openQuestionInChat({ ...ask, device: "peer" });
		expect(useExtensionUiStore.getState().selectedRequestId).toBeNull();
		useTabsStore.setState({ activeTabId: "other" });
		await openQuestionInChat(ask);
		expect(useExtensionUiStore.getState().selectedRequestId).toBeNull();

		useTabsStore.setState({ activeTabId: "here" });
		await openQuestionInChat(ask);
		expect(useExtensionUiStore.getState().selectedRequestId).toBe("ask");

		ui.removeRequest("ask");
		await openQuestionInChat(ask);
		expect(useExtensionUiStore.getState().selectedRequestId).toBeNull();
	});

	it.each(
		["local", "web", "paired"].flatMap(view => [undefined, "/s/before.jsonl"].map(previous => ({ view, previous }))),
	)(
		"opens the exact session of a $view question, including a previous file at $previous (d14 #881)",
		async ({ view, previous }) => {
			const device = view === "paired" ? "peer" : undefined;
			if (view === "web") {
				vi.spyOn(web, "webRuntime");
				vi.mocked(web.webRuntime, { partial: true }).mockReturnValue({});
			} else if (device) {
				vi.spyOn(useRemoteStore, "getState").mockReturnValue({
					...useRemoteStore.getState(),
					state: {
						...useRemoteStore.getState().state!,
						hosts: [{ deviceId: device, name: "Desk", state: "online", platform: "darwin" }],
					},
				});
			}
			const path = "thread_side";
			const target = { ...bot, device, sessions: [path], ...(previous && { sessionAliases: { [previous]: path } }) };
			const [ask] = questionRows(
				{ bots: [target], items: [] },
				[{ device, summaries: [{ ...session, sessionPath: previous ?? path }] }],
				empty,
				5000,
				t,
			);
			const open = vi.fn(async (_args: unknown) => null);
			const openBotChat = vi.fn(async () => null);
			(globalThis as Record<string, unknown>).window = { omp: { tabs: { spawn: open, openBotChat } } };
			await openQuestionInChat(ask!);
			if (!previous && view === "local") {
				expect(openBotChat).toHaveBeenCalledExactlyOnceWith(bot.id, path, undefined, expect.any(String));
				expect(open).not.toHaveBeenCalled();
				return;
			}
			expect(openBotChat).not.toHaveBeenCalled();
			expect(open).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({
					sessionPath: previous ?? path,
					...(!previous && { botHome: { id: bot.id, rotate: false } }),
					...(device && { device }),
				}),
			);
			if (previous) expect(open.mock.calls[0]?.[0]).not.toHaveProperty("botHome");
		},
	);

	it.each(["ask", "item"])("opens B for its %s when an agent reopened only A (d14 #881)", async source => {
		const previous = "/s/before.jsonl";
		const home = "/s/current.jsonl";
		const target = { ...bot, home, sessions: [home], sessionAliases: { [previous]: home } };
		const state = { bots: [target], items: [{ ...item, session: home }] };
		useBotsStore.setState({ state });
		useTabsStore.getState().applyTabStatus({
			tabId: "earlier",
			openedBy: "agent",
			cwd: bot.folder,
			kind: "agent",
			status: "ready",
			sessionPath: previous,
		});
		const openBotChat = vi.fn(async () => null);
		const setActive = vi.fn(async () => true);
		(globalThis as Record<string, unknown>).window = {
			omp: {
				tabs: { openBotChat, setActive },
				rpc: { commandForTab: vi.fn(async () => ({ type: "response", success: false })) },
			},
		};
		const rows = questionRows(state, [{ summaries: [{ ...session, sessionPath: home }] }], empty, 5000, t);
		await openQuestionInChat(rows.find(row => row.source === source)!);
		expect.soft(setActive).not.toHaveBeenCalled();
		expect(openBotChat).toHaveBeenCalledExactlyOnceWith(bot.id, home, undefined, expect.any(String));
	});

	it.each(["peer", undefined])(
		"does not focus an unrelated tab on %s for a stale web question (#881)",
		async device => {
			vi.spyOn(web, "webRuntime");
			vi.mocked(web.webRuntime, { partial: true }).mockReturnValue({});
			const path = "thread_side";
			const target = { ...bot, sessions: [path] };
			const [ask] = questionRows(
				{ bots: [target], items: [] },
				[{ summaries: [{ ...session, sessionPath: path }] }],
				empty,
				5000,
				t,
			);
			if (ask?.source !== "approval") throw new Error("missing approval");
			useTabsStore.setState({
				tabs: [
					{
						id: "other",
						status: "ready",
						device,
						cwd: bot.folder,
						kind: "agent",
						unreadDone: false,
						sessionPath: device ? path : "thread_other",
					},
				],
			});
			const spawn = vi.fn(async () => null);
			(globalThis as Record<string, unknown>).window = { omp: { tabs: { spawn, setActive: async () => true } } };
			await openQuestionInChat({ ...ask, localTabId: "other" });
			expect(spawn).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({ sessionPath: path, botHome: { id: bot.id, rotate: false } }),
			);
		},
	);

	it("keeps the web question of an ordinary native worker off bot chat IPC (#881)", async () => {
		vi.spyOn(web, "webRuntime");
		vi.mocked(web.webRuntime, { partial: true }).mockReturnValue({});
		const [ask] = questionRows({ bots: [bot], items: [{ ...item, session: "thread_worker" }] }, [], empty, 5000, t);
		const spawn = vi.fn(async (_args: unknown) => null);
		(globalThis as Record<string, unknown>).window = { omp: { tabs: { spawn } } };
		await openQuestionInChat(ask!);
		expect(spawn).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ sessionPath: "thread_worker" }));
		expect(spawn.mock.calls[0]?.[0]).not.toHaveProperty("botHome");
	});

	it("routes shared local bot tabs through Main openBotChat for both item and ask rows, while focusing owned live bot tabs directly", async () => {
		const openBotChatIpc = vi.fn(async () => ({ tabId: null, refusal: "bot-chat-occupied" as const }));
		const setActiveIpc = vi.fn(async () => true);
		const commandForTab = vi.fn(async () => ({
			type: "response" as const,
			command: "get_state",
			success: true,
			data: { sessionId: "s", isStreaming: false, todoPhases: [] },
		}));
		(globalThis as Record<string, unknown>).window = {
			omp: {
				tabs: { openBotChat: openBotChatIpc, setActive: setActiveIpc, spawn: vi.fn(async () => null) },
				rpc: { commandForTab },
			},
		};

		const rows = questionRows({ bots: [bot], items: [item] }, [{ summaries: [session] }], empty, 5000, t);
		const itemRow = rows.find(row => row.source === "item");
		const askRow = rows.find(
			(row): row is Extract<QuestionRow, { source: "ask" | "approval" }> => row.source === "ask",
		);
		if (!itemRow || !askRow) throw new Error("expected item and ask rows");

		// 1) Shared/hosted local bot tab: MUST invoke Main's openBotChat instead of focusing directly.
		useTabsStore.setState({
			tabs: [
				{
					id: "t-shared",
					cwd: bot.folder,
					kind: "agent",
					sessionPath: "/s/home",
					status: "ready",
					shared: true,
					unreadDone: false,
				},
				{
					id: "t-other",
					cwd: "/other",
					kind: "agent",
					sessionPath: "/s/other",
					status: "ready",
					unreadDone: false,
				},
			],
			activeTabId: "t-other",
		});
		useUiStore.setState({ destination: "questions" });

		await openQuestionInChat(itemRow);
		expect(openBotChatIpc).toHaveBeenCalledTimes(1);
		expect(openBotChatIpc).toHaveBeenLastCalledWith(bot.id, "/s/home", undefined, expect.any(String));
		expect(useTabsStore.getState().activeTabId).toBe("t-other");
		expect(useUiStore.getState().destination).toBe("questions");

		await openQuestionInChat({ ...askRow, localTabId: "t-shared" });
		expect(openBotChatIpc).toHaveBeenCalledTimes(2);
		expect(openBotChatIpc).toHaveBeenLastCalledWith(bot.id, "/s/home", undefined, expect.any(String));
		expect(useTabsStore.getState().activeTabId).toBe("t-other");

		// 2) Owned non-shared live local bot tab: exits Question Inbox and focuses directly without Main openBotChat.
		openBotChatIpc.mockClear();
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => (tab.id === "t-shared" ? { ...tab, shared: undefined } : tab)),
			activeTabId: "t-shared",
		}));
		useUiStore.setState({ destination: "questions" });

		await openQuestionInChat(itemRow);
		expect(openBotChatIpc).not.toHaveBeenCalled();
		expect(useUiStore.getState().destination).toBe("session");
		expect(useTabsStore.getState().activeTabId).toBe("t-shared");
	});

	it("routes an unsaved shared bot tab (by authoritative botChatId, including /tmp vs /private/tmp alias) to openBotChat, while keeping an ordinary unsaved shared tab in a bot folder off bot IPC", async () => {
		const openBotChatIpc = vi.fn(async () => ({ tabId: null, refusal: "bot-chat-occupied" as const }));
		const setActiveIpc = vi.fn(async () => true);
		const spawnIpc = vi.fn(async () => null);
		const commandForTab = vi.fn(async (_id: string, request: unknown) => {
			const type = request && typeof request === "object" && "type" in request ? request.type : undefined;
			const data =
				type === "get_state"
					? { sessionId: "s", isStreaming: false, todoPhases: [] }
					: type === "get_transcript_page"
						? { messages: [], total: 0 }
						: undefined;
			return { type: "response", command: type, success: data !== undefined, data };
		});
		(globalThis as Record<string, unknown>).window = {
			omp: {
				tabs: { openBotChat: openBotChatIpc, setActive: setActiveIpc, spawn: spawnIpc },
				rpc: { commandForTab },
			},
		};

		const tmpBot: Bot = {
			...bot,
			id: "tmp-bot",
			folder: "/private/tmp/bot-home",
			home: "/private/tmp/bot-home/home.jsonl",
			sessions: ["/private/tmp/bot-home/home.jsonl"],
		};
		useBotsStore.setState({ state: { bots: [bot, tmpBot], items: [] } });

		// 1) Aliased unsaved shared bot tab (`/tmp/bot-home` vs `/private/tmp/bot-home`, authoritative `botChatId`):
		//    MUST route through Main `openBotChat(tmpBot.id, null)` and NEVER bypass Main via `switchTab`.
		const aliasedUnsavedSummary: SessionSummary = {
			tabId: "t-shared-bot-unsaved",
			sessionPath: "tab:t-shared-bot-unsaved",
			cwd: "/tmp/bot-home",
			kind: "agent",
			status: "ready",
			agents: [],
			ask: "input",
			requests: [{ id: "r-bot-unsaved", kind: "input", label: "Need approval", askedAt: 4000 }],
		};
		const [botUnsavedRow] = questionRows(
			{ bots: [bot, tmpBot], items: [] },
			[{ summaries: [aliasedUnsavedSummary] }],
			empty,
			5000,
			t,
		);
		if (botUnsavedRow?.source !== "ask") throw new Error("expected unsaved bot ask row");
		expect(botUnsavedRow.bot?.id).toBe(tmpBot.id);

		useTabsStore.setState({
			tabs: [
				{
					id: "t-shared-bot-unsaved",
					cwd: "/tmp/bot-home",
					kind: "agent",
					status: "ready",
					shared: true,
					botChatId: tmpBot.id,
					unreadDone: false,
				},
				{
					id: "t-ordinary-unsaved",
					cwd: bot.folder,
					kind: "agent",
					status: "ready",
					shared: true,
					unreadDone: false,
				},
				{
					id: "t-other",
					cwd: "/other",
					kind: "agent",
					sessionPath: "/s/other",
					status: "ready",
					unreadDone: false,
				},
			],
			activeTabId: "t-other",
		});
		useUiStore.setState({ destination: "questions" });

		await openQuestionInChat({ ...botUnsavedRow, localTabId: "t-shared-bot-unsaved" });
		expect(openBotChatIpc).toHaveBeenCalledTimes(1);
		expect(openBotChatIpc).toHaveBeenCalledWith(tmpBot.id, null, "home", expect.any(String));
		// Nothing opened: the window is back on the tab it came from.
		expect(setActiveIpc).not.toHaveBeenCalledWith("t-shared-bot-unsaved");
		expect(useTabsStore.getState().activeTabId).toBe("t-other");
		expect(useUiStore.getState().destination).toBe("questions");

		// 2) Ordinary unsaved shared tab that merely lives in a bot's folder (`botChatId` absent):
		//    MUST NOT call bot IPC (`openBotChat`); focuses directly via ordinary session switching.
		openBotChatIpc.mockClear();
		const ordinaryUnsavedSummary: SessionSummary = {
			tabId: "t-ordinary-unsaved",
			sessionPath: "tab:t-ordinary-unsaved",
			cwd: bot.folder,
			kind: "agent",
			status: "ready",
			agents: [],
			ask: "input",
			requests: [{ id: "r-ord-unsaved", kind: "input", label: "Proceed?", askedAt: 4100 }],
		};
		const [ordUnsavedRow] = questionRows(
			{ bots: [bot, tmpBot], items: [] },
			[{ summaries: [ordinaryUnsavedSummary] }],
			empty,
			5000,
			t,
		);
		if (ordUnsavedRow?.source !== "ask") throw new Error("expected unsaved ordinary ask row");

		await openQuestionInChat({ ...ordUnsavedRow, localTabId: "t-ordinary-unsaved" });
		expect(openBotChatIpc).not.toHaveBeenCalled();
		expect(useTabsStore.getState().activeTabId).toBe("t-ordinary-unsaved");
		expect(useUiStore.getState().destination).toBe("session");

		// 3) Even when the bots list is empty/unloaded yet, a shared tab with Main's authoritative `botChatId`
		//    MUST STILL invoke Main's `openBotChat` and NEVER fall through to direct `switchTab`.
		openBotChatIpc.mockClear();
		setActiveIpc.mockClear();
		useBotsStore.setState({ state: { bots: [], items: [] } });
		useTabsStore.setState({ activeTabId: "t-other" });
		useUiStore.setState({ destination: "questions" });
		const [unloadedBotRow] = questionRows(
			{ bots: [], items: [] },
			[{ summaries: [aliasedUnsavedSummary] }],
			empty,
			5000,
			t,
		);
		if (unloadedBotRow?.source !== "ask") throw new Error("expected ask row with unloaded bots");
		expect(unloadedBotRow.bot).toBeUndefined();

		await openQuestionInChat({ ...unloadedBotRow, localTabId: "t-shared-bot-unsaved" });
		expect(openBotChatIpc).toHaveBeenCalledTimes(1);
		expect(openBotChatIpc).toHaveBeenCalledWith(tmpBot.id, null, "home", undefined);
		// Nothing opened: the window is back on the tab it came from.
		expect(setActiveIpc).not.toHaveBeenCalledWith("t-shared-bot-unsaved");
		expect(useTabsStore.getState().activeTabId).toBe("t-other");
		expect(useUiStore.getState().destination).toBe("questions");
	});

	it("opens an unregistered ordinary session in a bot's folder via the ordinary opener, not openBotChat", async () => {
		const openBotChatIpc = vi.fn(async () => ({ tabId: null, refusal: "bot-chat-occupied" as const }));
		const spawnIpc = vi.fn(async () => ({ tabId: "t-manual", cwd: bot.folder }));
		const setActiveIpc = vi.fn(async () => true);
		(globalThis as Record<string, unknown>).window = {
			omp: {
				tabs: { openBotChat: openBotChatIpc, setActive: setActiveIpc, spawn: spawnIpc },
				rpc: { commandForTab: vi.fn(async () => ({ type: "response", success: true, data: {} })) },
			},
		};

		const manualSummary: SessionSummary = {
			tabId: "t-manual-elsewhere",
			sessionPath: "/work/project/manual-unregistered.jsonl",
			cwd: bot.folder,
			kind: "agent",
			status: "ready",
			agents: [],
			ask: "input",
			requests: [{ id: "r-manual", kind: "input", label: "Proceed?", askedAt: 4000 }],
		};
		const [manualRow] = questionRows({ bots: [bot], items: [] }, [{ summaries: [manualSummary] }], empty, 5000, t);
		if (manualRow?.source !== "ask") throw new Error("expected manual ask row");
		// Grouped under the bot by folder, yet NOT a registered bot chat path.
		expect(manualRow.bot?.id).toBe(bot.id);

		useTabsStore.setState({ tabs: [], activeTabId: null });
		useUiStore.setState({ destination: "questions" });

		await openQuestionInChat(manualRow);
		expect(openBotChatIpc).not.toHaveBeenCalled();
		expect(spawnIpc).toHaveBeenCalledWith(
			expect.objectContaining({ sessionPath: "/work/project/manual-unregistered.jsonl", cwd: bot.folder }),
		);
		expect(useUiStore.getState().destination).toBe("session");
	});

	it("matches Windows-host UNC tabs from a macOS viewer while keeping POSIX-host // paths distinct", async () => {
		const prevDocument = (globalThis as Record<string, unknown>).document;
		(globalThis as Record<string, unknown>).document = { documentElement: { dataset: { platform: "darwin" } } };
		try {
			const setActiveIpc = vi.fn(async () => true);
			const spawnIpc = vi.fn(async () => ({ tabId: "t-spawned", cwd: "//srv/Share/repo" }));
			const commandForTab = vi.fn(async (_id: string, request: unknown) => {
				const type = request && typeof request === "object" && "type" in request ? request.type : undefined;
				const data =
					type === "get_state"
						? { sessionId: "s", isStreaming: false, todoPhases: [] }
						: type === "get_transcript_page"
							? { messages: [], total: 0 }
							: undefined;
				return { type: "response", command: type, success: data !== undefined, data };
			});
			(globalThis as Record<string, unknown>).window = {
				omp: {
					tabs: { openBotChat: vi.fn(async () => null), setActive: setActiveIpc, spawn: spawnIpc },
					rpc: { commandForTab },
				},
			};
			useRemoteStore.getState().apply({
				tailnet: "ready",
				host: {
					enabled: false,
					name: "mac",
					port: null,
					addresses: [],
					listenError: null,
					peers: [],
					keepAwake: true,
					keepingAwake: false,
					usedBy: [],
				},
				hosts: [
					{ deviceId: "win-box", name: "WinPC", state: "online", platform: "win32" },
					{ deviceId: "mac-box", name: "MacMini", state: "online", platform: "darwin" },
				],
				forgotten: [],
			});

			// 1) Paired Windows host: `//srv/Share/...` matches open tab `\\srv\Share\...` -> focuses without spawning.
			useTabsStore.setState({
				tabs: [
					{
						id: "t-win-unc",
						device: "win-box",
						cwd: "\\\\srv\\Share\\repo",
						kind: "agent",
						sessionPath: "\\\\srv\\Share\\sessions\\chat.jsonl",
						status: "ready",
						unreadDone: false,
					},
					{
						id: "t-mac-unc",
						device: "mac-box",
						cwd: "//srv/Share/repo",
						kind: "agent",
						sessionPath: "\\\\srv\\Share\\sessions\\chat.jsonl",
						status: "ready",
						unreadDone: false,
					},
				],
				activeTabId: "t-mac-unc",
			});

			const winSummary: SessionSummary = {
				tabId: "remote-1",
				sessionPath: "//srv/Share/sessions/chat.jsonl",
				cwd: "//srv/Share/repo",
				kind: "agent",
				status: "ready",
				agents: [],
				ask: "input",
				requests: [{ id: "r-win", kind: "input", label: "Check?", askedAt: 4000 }],
			};
			const [winRow] = questionRows(
				{ bots: [], items: [] },
				[{ device: "win-box", name: "WinPC", summaries: [winSummary] }],
				empty,
				5000,
				t,
			);
			if (!winRow) throw new Error("expected winRow");
			await openQuestionInChat(winRow);
			expect(useTabsStore.getState().activeTabId).toBe("t-win-unc");
			expect(spawnIpc).not.toHaveBeenCalled();

			// 2) Paired POSIX host: `//srv/Share/...` MUST NOT match `\\srv\Share\...` -> opens a new tab instead.
			const [macRow] = questionRows(
				{ bots: [], items: [] },
				[{ device: "mac-box", name: "MacMini", summaries: [winSummary] }],
				empty,
				5000,
				t,
			);
			if (!macRow) throw new Error("expected macRow");
			await openQuestionInChat(macRow);
			expect(spawnIpc).toHaveBeenCalledWith(
				expect.objectContaining({ device: "mac-box", sessionPath: "//srv/Share/sessions/chat.jsonl" }),
			);
		} finally {
			if (prevDocument === undefined) delete (globalThis as Record<string, unknown>).document;
			else (globalThis as Record<string, unknown>).document = prevDocument;
		}
	});
});
