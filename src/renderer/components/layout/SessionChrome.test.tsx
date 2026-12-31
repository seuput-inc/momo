import { parseHTML } from "linkedom";
import { act, Profiler } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, onTestFinished, vi } from "vitest";
import type { Bot, BotWorker, Room } from "../../../shared/bots";
import type { RemoteState } from "../../../shared/ipc-types";
import type { BotUsageDay, RpcResponse } from "../../../shared/rpc-types";
import { type SessionSummary, unsavedSessionKey } from "../../../shared/session-summary";
import { quietBots } from "../../dev-harness/fixture-quiet-bot";
import { formatTimeAgo } from "../../lib/format";
import { I18nProvider, loadLocale, setLanguageOverride, translate } from "../../lib/i18n";
import { compileKeymap, KEYMAP_ACTIONS } from "../../lib/keymap";
import { closeActiveTab } from "../../lib/tab-close";
import { useAccountsStore } from "../../stores/accounts";
import { useBotsStore } from "../../stores/bots";
import { LOCAL_SUMMARIES, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { useMessagesStore } from "../../stores/messages";
import { openPageTab, pageTabId, usePageTabs } from "../../stores/page-tabs";
import { useRemoteStore } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { sessionListFeed } from "../../stores/session-list";
import { deleteSessionRuntime, SessionRuntimeProvider } from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
import { useToolsStore } from "../../stores/tools";
import { useUiStore } from "../../stores/ui";
import { botPageKey } from "../bots/bot-page";
import { DesktopSessionTabs } from "./DesktopSessionTabs";
import { preloadPanelViews } from "./panel-view-slot";
import { WebSessionBar } from "./SessionChrome";

/** What the computer running tab `tabId` says of its session (main's `SessionSummaries`), its only session there. */
function summarize(tabId: string, fields: Partial<SessionSummary>, device?: string): void {
	const summary: SessionSummary = {
		sessionPath: unsavedSessionKey(tabId),
		tabId,
		cwd: "/tmp/project",
		kind: "agent",
		status: "ready",
		agents: [],
		...fields,
	};
	useHostedSessionsStore.setState(state => ({
		summaries: { ...state.summaries, [device ?? LOCAL_SUMMARIES]: { version: "test.1", sessions: [summary] } },
	}));
}

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(window as unknown as Record<string, number>, { innerHeight: 768, innerWidth: 1024 });
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

interface TestButton {
	title: string;
	click: () => void;
}

interface TestElement {
	textContent: string | null;
	remove: () => void;
	querySelectorAll: (selector: string) => TestButton[];
}

const sessions = {
	list: vi.fn(async () => []),
	// The feed's read, answered by `list` (a test sets that).
	listShared: async () => ({ version: "test.1", sessions: await sessions.list() }),
	delete: vi.fn(async () => {}),
	rename: vi.fn(async () => {}),
};
const events = {
	onSessionsChanged: vi.fn(() => () => {}),
};
const today: BotUsageDay = {
	cost: 2.82,
	tokens: 2_200_000,
	cacheHitPercent: 65.7,
	durationMs: 3_720_000,
	workers: 14,
	workerCost: 2.4,
	workerTokens: 1_600_000,
};
const yesterday: BotUsageDay = {
	cost: 1.4,
	tokens: 1_500_000,
	cacheHitPercent: null,
	durationMs: 520_000,
	workers: 5,
	workerCost: 1,
	workerTokens: 1_100_000,
};

const statsResponse = (day = today) => ({
	type: "response" as const,
	command: "get_session_stats",
	success: true as const,
	data: {
		sessionId: "session-1",
		userMessages: 1,
		assistantMessages: 1,
		toolCalls: 1,
		toolResults: 1,
		totalMessages: 3,
		tokens: { input: 100, output: 1_100, reasoning: 0, cacheRead: 200, cacheWrite: 100, total: 1_500 },
		premiumRequests: 0,
		cost: 0.1234,
		botUsage: { today: day, yesterday },
	},
});
const getSessionStats = vi.fn(async () => statsResponse());

// SessionUsage also refreshes on minute changes, including while the figures load.
function freezeUsageClock() {
	vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
	onTestFinished(() => {
		vi.useRealTimers();
	});
}

function selectBotChat() {
	freezeUsageClock();
	useTabsStore.setState({
		tabs: [
			{ id: "tab-1", botChatId: "bot-1", cwd: "/tmp/project", status: "ready", kind: "chat", unreadDone: false },
		],
		activeTabId: "tab-1",
	});
	useSessionStore.setState({ status: "ready", sessionId: "session-1", cwd: "/tmp/project" });
}
const setSessionName = vi.fn(async (_name: string) => ({
	type: "response" as const,
	command: "set_session_name",
	success: true as const,
}));
const regenerateSessionTitle = vi.fn(
	async (): Promise<RpcResponse> => ({
		type: "response",
		command: "regenerate_session_title",
		success: true,
		data: { title: "Generated" },
	}),
);
const tabsApi = {
	spawn: vi.fn(async () => ({ tabId: "blank" })),
	reorder: vi.fn(async () => true),
	close: vi.fn(async () => true),
	setActive: vi.fn(async () => true),
	setView: vi.fn(async () => true),
	list: vi.fn(async () => []),
};
(
	window as unknown as {
		omp: {
			sessions: typeof sessions;
			events: typeof events;
			tabs: typeof tabsApi;
			rpc: {
				getSessionStats: typeof getSessionStats;
				setSessionName: typeof setSessionName;
				regenerateSessionTitle: typeof regenerateSessionTitle;
			};
		};
	}
).omp = { sessions, events, tabs: tabsApi, rpc: { getSessionStats, setSessionName, regenerateSessionTitle } };

let container: TestElement;
let root: Root;

// The desktop strip starts this import even when a focused run skips the web bar tests.
beforeAll(() => preloadPanelViews());

async function mount(tabId?: string, bar = <WebSessionBar />): Promise<void> {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as globalThis.Element);
	const view = tabId ? <SessionRuntimeProvider runtime={ensureTabRuntime(tabId)}>{bar}</SessionRuntimeProvider> : bar;
	await act(async () => {
		root.render(<I18nProvider>{view}</I18nProvider>);
	});
}

afterEach(async () => {
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
	setLanguageOverride(null);
	useSessionStore.getState().reset();
	useMessagesStore.getState().reset();
	useToolsStore.getState().reset();
	useUiStore.getState().closeSessionOverlays();
	useRemoteStore.getState().reset();
	useTabsStore.getState().reset();
	useHostedSessionsStore.setState({ summaries: {} });
	getSessionStats.mockRestore();
	vi.clearAllMocks();
	sessions.list.mockResolvedValue([]);
});

it("names untitled tabs by their host's bot and still numbers repeated untitled tabs", async () => {
	const state = useBotsStore.getState().state;
	onTestFinished(() => useBotsStore.setState({ state }));
	const cwd = "/fixture/.momo/bots/모모-2";
	const bot = { ...quietBots("/sessions/home", true)[0]!, folder: cwd, name: "모모" };
	const peer = { ...bot, name: "Peer", device: "studio" };
	useBotsStore.setState({ state: { ...state, bots: [bot, peer] } });
	const blank = { cwd, status: "ready" as const, kind: "agent" as const, unreadDone: false };
	useTabsStore.setState({
		tabs: [
			{ ...blank, id: "home", sessionPath: bot.home ?? undefined },
			{ ...blank, id: "one" },
			{ ...blank, id: "two" },
			{ ...blank, id: "peer", device: peer.device },
		],
		activeTabId: "home",
	});
	await mount(undefined, <DesktopSessionTabs />);
	const title = (id: string) => document.querySelector(`[data-session-tab="${id}"]`)?.textContent;
	expect(title("one")).toBe("모모");
	expect(title("two")).toBe("모모 #2");
	expect(title("peer")).toBe("Peer");
	act(() => useBotsStore.setState({ state: { ...state, bots: [{ ...bot, name: "Courier" }, peer] } }));
	expect(title("two")).toBe("Courier #2");
});

it.each(["web", "desktop"])("keeps a registered Home title and removes rename from the %s header", async view => {
	const state = useBotsStore.getState().state;
	onTestFinished(() => useBotsStore.setState({ state }));
	const home = "/sessions/home.jsonl";
	const bots = [{ ...quietBots(home, true)[0]!, name: "모모", folder: "/fixture/.momo/bots/모모-2" }];
	useBotsStore.setState({ state: { ...state, bots } });
	useTabsStore.setState({
		tabs: [
			{
				id: "home",
				sessionPath: home,
				cwd: bots[0]!.folder,
				title: "첫 인사",
				status: "ready",
				kind: "agent",
				unreadDone: false,
			},
		],
		activeTabId: "home",
	});
	useSessionStore.setState({
		status: "ready",
		cwd: bots[0]!.folder,
		sessionId: "home",
		sessionName: "첫 인사",
		autoTitle: "Generated",
	});
	await mount(undefined, view === "web" ? <WebSessionBar /> : <DesktopSessionTabs />);
	// A home chat reads `<bot> Home chat` (#251), so two bots' home chats stay told apart.
	const homeOf = translate("bots.chats.homeOf", { name: bots[0]!.name });
	expect(container.textContent).toContain(homeOf);
	expect(container.textContent).not.toContain("모모-2");
	if (view === "web") {
		// The web bar says the home chat once (#72): the bot's face and name as its title, at every width, with no
		// "Home chat" title beside a "Name · Home" pill. The heading keeps the words for a screen reader.
		const pill = document.querySelector('[data-bot-banner="home"]');
		expect(pill?.textContent).toBe(bots[0]!.name);
		expect(document.querySelector(".omp-session-status-trigger")).not.toBeNull();
		expect(pill?.className).not.toMatch(/\bhidden\b/);
		expect(document.querySelector("[data-titlebar-session-name]")).toBeNull();
		expect(document.querySelector("[data-titlebar-heading]")?.textContent).toBe(homeOf);
		expect(container.textContent).not.toContain(translate("bots.banner.home", { name: bots[0]!.name }));
	}
	expect(container.textContent).not.toMatch(/첫 인사|Generated/);
	expect(document.querySelector("button[data-titlebar-session-name]")).toBeNull();
	const menu = document.querySelector(`button[aria-label="${translate("titlebar.actions")}"]`);
	expect(menu).toBeInstanceOf(HTMLElement);
	await act(async () => (menu as unknown as TestButton).click());
	expect(document.querySelector('[role="menu"]')).not.toBeNull();
	const actions = document.querySelector('[role="menu"]')?.textContent;
	for (const key of ["titlebar.rename", "cmd.branch", "cmd.import"]) expect(actions).not.toContain(translate(key));
	expect(actions).toContain(translate("cmd.tree"));
});

describe("WebSessionBar", () => {
	it("reads only the registered chat on its host, never ordinary tabs or a worker in the same folder", async () => {
		freezeUsageClock();
		const state = useBotsStore.getState().state;
		onTestFinished(() => useBotsStore.setState({ state }));
		const side = "/sessions/side.jsonl";
		const bot = { ...quietBots("/sessions/home.jsonl", true)[0]!, device: "host", sessions: [side] };
		useBotsStore.setState({ state: { ...state, bots: [bot] } });
		const base = { cwd: bot.folder, kind: "chat" as const, status: "ready" as const, unreadDone: false };
		useTabsStore.setState({
			tabs: [
				{ ...base, id: "ordinary", sessionPath: side },
				{ ...base, id: "worker", device: "host", openedBy: "side" },
				{ ...base, id: "side", device: "host", sessionPath: side },
			],
			activeTabId: "ordinary",
		});
		useSessionStore.setState({ status: "ready", sessionId: "session-1", cwd: bot.folder });
		await mount();
		const trigger = () => document.querySelector(".omp-session-status-trigger");
		expect(trigger()).toBeNull();
		await act(async () => useTabsStore.setState({ activeTabId: "worker" }));
		expect(trigger()).toBeNull();
		expect(getSessionStats).not.toHaveBeenCalled();
		await act(async () => useTabsStore.setState({ activeTabId: "side" }));
		expect(trigger()?.textContent).toBe("$2.82 ($1.40)");
		await act(async () => useBotsStore.setState({ state: { ...state, bots: [{ ...bot, workers: [] }] } }));
		expect(getSessionStats).toHaveBeenCalledTimes(2);
		await act(async () => useTabsStore.setState({ activeTabId: "ordinary" }));
		expect(trigger()).toBeNull();
	});

	it.each(["en", "ko"] as const)(
		"compares both days and today's bot and worker shares, then opens Stats (%s)",
		async lang => {
			await loadLocale(lang);
			setLanguageOverride(lang);
			selectBotChat();
			await mount();
			expect(getSessionStats).toHaveBeenCalledTimes(1);
			const ko = lang === "ko";
			const trigger = document.querySelector<HTMLButtonElement>(".omp-session-status-trigger");
			expect(trigger?.getAttribute("aria-label")).toBe(
				ko ? "봇 상태, 오늘 $2.82, 전날 $1.40" : "Bot status, today $2.82, yesterday $1.40",
			);
			expect(trigger?.textContent).toBe("$2.82 ($1.40)");
			await act(async () => trigger?.click());
			expect(getSessionStats).toHaveBeenCalledTimes(2);
			await act(async () => vi.dynamicImportSettled());
			const popover = document.querySelector(`[role="dialog"][aria-label="${ko ? "봇 상태" : "Bot status"}"]`);
			expect(popover?.querySelector('[data-status-dot="success"]')?.textContent).toBe(ko ? "준비됨" : "Ready");
			await act(async () => summarize("tab-1", { status: "running" }));
			expect(popover?.querySelector('[data-status-dot="working"]')?.textContent).toBe(ko ? "작업 중" : "Working");
			expect(Array.from(popover?.querySelectorAll("thead th") ?? [], cell => cell.textContent)).toEqual(
				ko ? ["오늘", "전날"] : ["Today", "Yesterday"],
			);
			expect(
				Array.from(popover?.querySelectorAll("tbody tr") ?? [], row =>
					Array.from(row.querySelectorAll("td"), cell => cell.textContent),
				),
			).toEqual([
				["$2.82", "$1.40"],
				["2.2M", "1.5M"],
				["66%", "—"],
				ko ? ["1시간 2분", "8분 40초"] : ["1h 2m", "8m 40s"],
				["14", "5"],
			]);
			expect(popover?.textContent).toContain(ko ? "압축된 기록 포함" : "Includes compacted history");
			expect(popover?.textContent).toContain(
				ko ? "봇 채팅 $0.42 · 하위 14개 $2.40" : "Bot chats $0.42 · Workers (14) $2.40",
			);
			const insights = Array.from(popover?.querySelectorAll("button") ?? []).find(button =>
				button.textContent?.includes(ko ? "통계에서 보기" : "Open in Stats"),
			) as unknown as TestButton | undefined;
			await act(async () => insights?.click());
			expect(useUiStore.getState()).toMatchObject({
				destination: "insights",
				insightsTab: "stats",
			});
			expect(getSessionStats).toHaveBeenCalledTimes(2);
			useUiStore.getState().closeDestination();
		},
	);

	it("shows partial costs and missing prices consistently in the trigger and popover", async () => {
		const response = statsResponse();
		const days = {
			today: { ...today, costKnown: true, costPartial: true },
			yesterday: { ...yesterday, cost: 0, workerCost: 0, costKnown: false },
		};
		response.data.botUsage = days;
		getSessionStats.mockResolvedValue(response);
		selectBotChat();
		await mount();
		const trigger = document.querySelector<HTMLButtonElement>(".omp-session-status-trigger");
		await act(async () => trigger?.click());
		await act(async () => vi.dynamicImportSettled());
		const cells = document.querySelectorAll('[role="dialog"] tbody tr:first-child td');
		expect(Array.from(cells, cell => cell.textContent)).toEqual(["~$2.82", "—"]);
		expect(trigger?.textContent).toBe("~$2.82 (—)");
	});

	it("picks up spend that landed without a transcript entry", async () => {
		getSessionStats.mockResolvedValueOnce(statsResponse({ ...today, cost: 0, workerCost: 0 }));
		selectBotChat();
		useSessionStore.setState({ isStreaming: true });
		await mount();
		const trigger = document.querySelector(".omp-session-status-trigger");
		expect(trigger?.textContent).toBe("2.2M (1.5M)");
		expect(trigger?.getAttribute("aria-label")).toBe("Bot status, today 2.2M tokens, yesterday 1.5M tokens");
		await act(async () => {
			useSessionStore.setState(state => ({ statsPulse: state.statsPulse + 1 }));
		});
		expect(trigger?.textContent).toBe("$2.82 ($1.40)");
		expect(getSessionStats).toHaveBeenCalledTimes(2);
	});

	it("ignores a late usage reply after switching bot tabs with the same session ID", async () => {
		const late = Promise.withResolvers<ReturnType<typeof statsResponse>>();
		getSessionStats.mockReturnValueOnce(late.promise);
		selectBotChat();
		await mount();
		await act(async () => {
			useTabsStore.setState({
				tabs: [
					{ id: "tab-2", botChatId: "bot-2", cwd: "/tmp/other", status: "ready", kind: "chat", unreadDone: false },
				],
				activeTabId: "tab-2",
			});
		});
		expect(getSessionStats).toHaveBeenCalledTimes(2);
		await act(async () => late.resolve(statsResponse({ ...today, cost: 42 })));
		expect(document.querySelector(".omp-session-status-trigger")?.textContent).toBe("$2.82 ($1.40)");
	});

	it("refreshes a quiet chat across midnight without waiting for a new message", async () => {
		selectBotChat();
		vi.setSystemTime(new Date(2026, 11, 14, 23, 59, 58));
		await mount();
		expect(getSessionStats).toHaveBeenCalledTimes(1);
		await act(async () => {
			vi.advanceTimersByTime(1_000);
		});
		expect(getSessionStats).toHaveBeenCalledTimes(1);
		getSessionStats.mockResolvedValueOnce(
			statsResponse({ ...today, cost: 0, tokens: 0, workerCost: 0, workerTokens: 0, workers: 0 }),
		);
		await act(async () => {
			vi.advanceTimersByTime(1_000);
		});
		expect(document.querySelector(".omp-session-status-trigger")?.textContent).toBe("0 (1.5M)");
		expect(getSessionStats).toHaveBeenCalledTimes(2);
	});

	it("names an untitled session by its first prompt, as the sidebar row does", async () => {
		sessions.list.mockResolvedValue([
			{
				path: "/tmp/project/s.jsonl",
				id: "session-1",
				title: null,
				cwd: "/tmp/project",
				created: "2026-01-01T00:00:00Z",
				modified: "2026-01-01T00:00:00Z",
				messageCount: 3,
				size: 10,
				status: "complete",
				firstMessage: "Build the Tally app",
			},
		] as never);
		useSessionStore.setState({ status: "ready", sessionId: "session-1", cwd: "/tmp/project", sessionName: null });
		await mount();
		await act(async () => new Promise<void>(resolve => setTimeout(resolve, 0)));
		const name = document.querySelector("[data-titlebar-session-name]");
		expect(name?.textContent).toContain("Build the Tally app");
		// The session's name is the window's level-one heading (axe page-has-heading-one).
		expect(document.querySelector("h1[data-titlebar-heading]")?.textContent).toBe("Build the Tally app");
		expect(container.textContent).not.toContain(translate("sidebar.newSession"));
	});

	it("shows the name the person set with the automatic title beside it, and the field edits only the name", async () => {
		sessions.list.mockResolvedValue([]);
		useSessionStore.setState({
			status: "ready",
			sessionId: "session-1",
			cwd: "/tmp/project",
			sessionName: "Release prep",
			autoTitle: "Fix login bug",
		});
		await mount();
		await act(async () => new Promise<void>(resolve => setTimeout(resolve, 0)));
		const name = document.querySelector("[data-titlebar-session-name]");
		expect(name?.querySelector("[data-title-name]")?.textContent).toBe("Release prep");
		expect(name?.querySelector("[data-title-auto]")?.textContent).toContain("Fix login bug");
		expect(name?.getAttribute("aria-label")).toContain("Release prep · Fix login bug");
		expect(document.querySelector("h1[data-titlebar-heading]")?.textContent).toBe("Release prep · Fix login bug");

		await act(async () => useSessionStore.setState({ autoTitle: null }));
		expect(document.querySelector("[data-titlebar-session-name] [data-title-auto]")).toBeNull();
	});

	it("says where a forked session came from, so it never reads as a second copy of the original", async () => {
		const row = {
			cwd: "/tmp/project",
			created: "2026-01-01T00:00:00Z",
			modified: "2026-01-01T00:00:00Z",
			messageCount: 3,
			size: 10,
			status: "complete",
			firstMessage: "hello",
		};
		sessions.list.mockResolvedValue([
			{ ...row, path: "/tmp/project/parent.jsonl", id: "parent", title: "Recommended prompts" },
			{
				...row,
				path: "/tmp/project/fork.jsonl",
				id: "session-1",
				title: "Recommended prompts",
				parentSessionPath: "/tmp/project/parent.jsonl",
			},
		] as never);
		useSessionStore.setState({ status: "ready", sessionId: "session-1", cwd: "/tmp/project", sessionName: null });
		await mount();
		await act(async () => new Promise<void>(resolve => setTimeout(resolve, 0)));
		const origin = document.querySelector("[data-titlebar-fork]");
		expect(origin?.textContent).toContain(translate("session.fork.from", { name: "Recommended prompts" }));
		expect(origin?.querySelector("svg")).not.toBeNull();
		expect(origin?.getAttribute("aria-label")).toBe(
			translate("session.fork.tooltip", { name: "Recommended prompts", time: formatTimeAgo(row.created) }),
		);

		// The original itself carries no such mark.
		await act(async () => useSessionStore.setState({ sessionId: "parent" }));
		expect(document.querySelector("[data-titlebar-fork]")).toBeNull();
	});

	it("claims the Escape that cancels a rename, so the same keystroke cannot abort the turn", async () => {
		useSessionStore.setState({
			status: "ready",
			sessionId: "session-1",
			cwd: "/tmp/project",
			sessionName: "demo-run",
		});
		await mount();
		await act(async () => Promise.resolve());

		const rename = (container.querySelectorAll("button") as unknown as TestButton[]).find(b =>
			(b as unknown as Element).hasAttribute("data-titlebar-session-name"),
		);
		expect(rename).toBeDefined();
		// linkedom ships no HTMLInputElement.select(); the field autofocuses through it.
		const proto = HTMLElement.prototype as unknown as { select: () => void };
		proto.select = () => {};
		try {
			await act(async () => rename?.click());
			const input = document.querySelector("input") as unknown as { dispatchEvent: (event: Event) => boolean };
			expect(input).toBeTruthy();

			const escapeKey = new Event("keydown", { bubbles: true, cancelable: true });
			Object.defineProperty(escapeKey, "key", { value: "Escape" });
			// App.tsx aborts the active turn on any Escape nobody prevented.
			let claimed = true;
			await act(async () => {
				claimed = !input.dispatchEvent(escapeKey);
			});
			expect(claimed).toBe(true);
			expect(container.textContent).toContain("demo-run");
		} finally {
			delete (HTMLElement.prototype as unknown as { select?: () => void }).select;
		}
	});

	it("renames a session while it is running and shows the new title at once", async () => {
		useSessionStore.setState({
			status: "ready",
			sessionId: "session-1",
			cwd: "/tmp/project",
			sessionName: "demo-run",
			isStreaming: true,
		});
		await mount();
		await act(async () => Promise.resolve());

		// A linkedom node standing in for the button: only click() is used.
		const rename = document.querySelector("[data-titlebar-session-name]") as unknown as TestButton | null;
		if (!rename) throw new Error("title rename button missing while running");
		// linkedom ships no HTMLInputElement.select(); the field autofocuses through it.
		const proto = HTMLElement.prototype as unknown as { select: () => void };
		proto.select = () => {};
		try {
			await act(async () => rename.click());
			// Handlers close over the draft, so read them fresh after every render.
			const inputHandler = (name: "onChange" | "onKeyDown"): ((event: unknown) => void) => {
				const input = document.querySelector("input");
				if (!input) throw new Error("rename input missing while running");
				const propsKey = Object.getOwnPropertyNames(input).find(key => key.startsWith("__reactProps$"));
				const props: unknown = propsKey ? Reflect.get(input, propsKey) : undefined;
				const handler = props && typeof props === "object" && name in props ? Reflect.get(props, name) : undefined;
				if (typeof handler !== "function") throw new Error(`rename input ${name} missing`);
				return handler;
			};
			await act(async () => inputHandler("onChange")({ target: { value: "Mid-run title" } }));
			await act(async () =>
				inputHandler("onKeyDown")({ key: "Enter", nativeEvent: { isComposing: false }, preventDefault: () => {} }),
			);
			await act(async () => Promise.resolve());

			expect(setSessionName).toHaveBeenCalledWith("Mid-run title");
			expect(useSessionStore.getState().sessionName).toBe("Mid-run title");
			expect(container.textContent).toContain("Mid-run title");
		} finally {
			Reflect.deleteProperty(HTMLElement.prototype, "select");
		}
	});

	describe("auto button in the rename field", () => {
		const reply = (data: unknown): RpcResponse => ({
			type: "response",
			command: "regenerate_session_title",
			success: true,
			data,
		});
		const startRename = async () => {
			useSessionStore.setState({
				status: "ready",
				sessionId: "session-1",
				cwd: "/tmp/project",
				sessionName: "My own name",
			});
			await mount();
			await act(async () => Promise.resolve());
			const rename = document.querySelector("[data-titlebar-session-name]") as unknown as TestButton | null;
			if (!rename) throw new Error("title rename button missing");
			await act(async () => rename.click());
			const auto = document.querySelector("[data-auto-title]") as unknown as Element | null;
			if (!auto) throw new Error("auto button missing in the rename field");
			return auto;
		};

		it("is named in the UI language, keeps the field focused when pressed, and asks the tab's omp once", async () => {
			// linkedom ships no HTMLInputElement.select(); the field autofocuses through it.
			(HTMLElement.prototype as unknown as { select: () => void }).select = () => {};
			try {
				regenerateSessionTitle.mockResolvedValueOnce(reply({ title: "🐛 Fix login bug" }));
				const auto = await startRename();
				expect(auto.getAttribute("aria-label")).toBe(translate("titleAuto.label"));
				// Pressing it must not blur the field: blur saves the draft as the person's own name.
				const press = new Event("mousedown", { bubbles: true, cancelable: true });
				auto.dispatchEvent(press);
				expect(press.defaultPrevented).toBe(true);
				await act(async () => (auto as unknown as TestButton).click());
				expect(regenerateSessionTitle).toHaveBeenCalledTimes(1);
			} finally {
				Reflect.deleteProperty(HTMLElement.prototype, "select");
			}
		});

		it("shows it is working, then fills in the saved title and closes the editor without renaming over it", async () => {
			(HTMLElement.prototype as unknown as { select: () => void }).select = () => {};
			try {
				const pending = Promise.withResolvers<RpcResponse>();
				regenerateSessionTitle.mockReturnValueOnce(pending.promise);
				const auto = await startRename();
				await act(async () => (auto as unknown as TestButton).click());
				expect(document.querySelector("[data-auto-title]")?.getAttribute("aria-busy")).toBe("true");
				await act(async () => pending.resolve(reply({ title: "🐛 Fix login bug" })));
				expect(document.querySelector("input")).toBeNull();
				expect(useSessionStore.getState().sessionName).toBe("🐛 Fix login bug");
				expect(container.textContent).toContain("🐛 Fix login bug");
				// The omp saved it: the editor never sends the old draft as a typed name.
				expect(setSessionName).not.toHaveBeenCalled();
			} finally {
				Reflect.deleteProperty(HTMLElement.prototype, "select");
			}
		});

		const failed: RpcResponse = {
			type: "response",
			command: "regenerate_session_title",
			success: false,
			error: "title model unavailable",
		};
		it.each([
			["nothing to name yet", reply({ title: null, reason: "none" }), "titleAuto.none"],
			["a newer rename won", reply({ title: null, reason: "superseded" }), "titleAuto.superseded"],
			["the title model failed", failed, "titleAuto.failed"],
		] as const)(
			"says why in one inline sentence when %s, never a toast, and leaves the editor open",
			async (_when, answer, key) => {
				(HTMLElement.prototype as unknown as { select: () => void }).select = () => {};
				try {
					regenerateSessionTitle.mockResolvedValueOnce(answer);
					const auto = await startRename();
					await act(async () => (auto as unknown as TestButton).click());
					const alert = document.querySelector("[data-auto-title-error]");
					expect(alert?.getAttribute("role")).toBe("alert");
					expect(alert?.textContent).toBe(translate(key));
					expect(document.querySelector("input")).not.toBeNull();
					expect(useToastStore.getState().toasts).toEqual([]);
					expect(useSessionStore.getState().sessionName).toBe("My own name");
				} finally {
					Reflect.deleteProperty(HTMLElement.prototype, "select");
				}
			},
		);
	});

	it("opens session actions and the side panel from visible toolbar buttons", async () => {
		useSessionStore.setState({ status: "ready", sessionId: "session-1", cwd: "/tmp/project" });
		await mount();

		const named = (label: string) =>
			(container.querySelectorAll("button") as unknown as TestButton[]).find(
				button => (button as unknown as Element).getAttribute("aria-label") === label,
			);
		const panel = named("Side panel");
		expect(panel).toBeDefined();
		await act(async () => panel?.click());
		expect(useUiStore.getState().panelVisible).toBe(true);
		await act(async () => useUiStore.setState({ panelVisible: false }));

		const actions = named("Session actions");
		expect(actions).toBeDefined();
		await act(async () => actions?.click());
		const importItem = Array.from(document.querySelectorAll("[data-menu-item]")).find(item =>
			item.textContent?.includes(translate("cmd.import")),
		) as unknown as TestButton | undefined;
		expect(importItem).toBeDefined();
		await act(async () => importItem?.click());
		expect(useUiStore.getState().importDialogOpen).toBe(true);
	});

	it("names what a blocked session waits for, and a removed host as no longer paired", async () => {
		useTabsStore.setState({
			tabs: [{ id: "t1", cwd: "/tmp/project", status: "ready", kind: "agent", device: "host-b", unreadDone: false }],
			activeTabId: "t1",
		});
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "host-b", name: "Studio", state: "online" }] } as unknown as RemoteState,
		});
		await mount("t1");
		// What the host running it says, not what this window's own stores hold.
		await act(async () => summarize("t1", { ask: "input" }, "host-b"));
		// A question is not an approval.
		expect(container.textContent).toContain(translate("attention.question"));
		expect(container.textContent).not.toContain(translate("attention.approval"));
		await act(async () => summarize("t1", { status: "running", ask: "approval" }, "host-b"));
		expect(container.textContent).toContain(translate("attention.approval"));

		// Unpaired in Settings: the host is gone for good, not reconnecting.
		await act(async () => {
			useRemoteStore.setState({ state: { hosts: [] } as unknown as RemoteState });
		});
		expect(container.textContent).toContain(translate("remote.tab.statusRemoved"));
		expect(container.textContent).not.toContain(translate("remote.tab.statusReconnecting"));
		deleteSessionRuntime("t1");
	});

	it("says a waiting child on an idle session, as a question is said", async () => {
		useTabsStore.setState({
			tabs: [
				{ id: "t1", cwd: "/tmp/project", status: "ready", kind: "agent", unreadDone: false },
				{
					id: "c1",
					cwd: "/tmp/project",
					status: "running",
					kind: "agent",
					unreadDone: false,
					openedBy: "t1",
					awaitingInput: "input",
				},
			],
			activeTabId: "t1",
		});
		await mount("t1");
		await act(async () => summarize("t1", {}));
		expect(container.textContent).toContain(translate("attention.childWaiting"));
		expect(container.textContent).not.toContain(translate("titlebar.status.ready"));
		// A phone's bar hides the word: the status keeps it as its accessible name and tooltip.
		const status = document.querySelector(".omp-titlebar-status");
		expect(status?.getAttribute("aria-label")).toBe(translate("attention.childWaiting"));
		expect(status?.getAttribute("title")).toBe(translate("attention.childWaiting"));
		await act(async () => {
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab => (tab.id === "c1" ? { ...tab, awaitingInput: undefined } : tab)),
			}));
		});
		expect(container.textContent).not.toContain(translate("attention.childWaiting"));
		deleteSessionRuntime("t1");
	});

	it("says a session that is down over what it needs from the person", async () => {
		useTabsStore.setState({
			tabs: [{ id: "t1", cwd: "/tmp/project", status: "ready", kind: "agent", unreadDone: false }],
			activeTabId: "t1",
		});
		await mount("t1");
		await act(async () => summarize("t1", { ask: "input" }));
		expect(container.textContent).toContain(translate("attention.question"));
		for (const status of ["error", "exited", "restarting", "starting"] as const) {
			await act(async () => summarize("t1", { status, ask: "input" }));
			expect(container.textContent, status).not.toContain(translate("attention.question"));
		}
		expect(container.textContent).toContain(translate("titlebar.status.connecting"));
		deleteSessionRuntime("t1");
	});

	it("shows a session another omp still holds as a wait, not an error", async () => {
		useTabsStore.setState({
			tabs: [{ id: "t1", cwd: "/tmp/project", status: "error", kind: "agent", unreadDone: false }],
			activeTabId: "t1",
		});
		await mount("t1");
		await act(async () => summarize("t1", { status: "error", sessionHeld: true }));
		expect(container.textContent).toContain(translate("titlebar.status.sessionHeld"));
		expect(container.textContent).not.toContain(translate("titlebar.status.error"));
		await act(async () => summarize("t1", { status: "error", failure: { message: "crashed" } }));
		expect(container.textContent).toContain(translate("titlebar.status.error"));
		deleteSessionRuntime("t1");
	});

	it("says what the session's summary says, whatever this window's own stream holds", async () => {
		useTabsStore.setState({
			tabs: [{ id: "t1", cwd: "/tmp/project", status: "ready", kind: "agent", unreadDone: false }],
			activeTabId: "t1",
		});
		await mount("t1");
		// Background work after the turn, then a compaction between turns: both are work, as on the session's row.
		await act(async () => summarize("t1", { status: "running", settling: true }));
		expect(container.textContent).toContain(translate("titlebar.status.working"));
		await act(async () => summarize("t1", { compacting: true }));
		expect(container.textContent).toContain(translate("titlebar.status.working"));
		await act(async () => summarize("t1", {}));
		expect(container.textContent).toContain(translate("titlebar.status.ready"));
		deleteSessionRuntime("t1");
	});
});

it.each(["web", "desktop"])("shows each session’s own service in the %s header", async view => {
	const saved = useAccountsStore.getState();
	onTestFinished(() => useAccountsStore.setState(saved));
	useAccountsStore.setState({
		accounts: [
			{
				id: "agy",
				kind: "provider_cli",
				backend: { kind: "provider_cli", provider: "antigravity" },
				label: "Antigravity",
				enabled: true,
				storage: { kind: "managed_cli_home", isolated: true },
				cachedModels: [],
				status: { state: "ready" },
				createdAtMs: 1,
				updatedAtMs: 1,
			},
		],
		selectionByTab: {
			one: { accountId: "agy", modelId: "gemini-4-neon" },
			two: { accountId: "agy", modelId: "old" },
		},
	});
	useTabsStore.setState({
		activeTabId: "one",
		tabs: [
			{
				id: "one",
				title: "First",
				cwd: "/w",
				status: "ready",
				kind: "agent",
				unreadDone: false,
				// The session has reported its selection before the tab list has a backend.
			},
			{
				id: "two",
				title: "Second",
				cwd: "/w",
				status: "ready",
				kind: "agent",
				unreadDone: false,
				backend: { kind: "omp" },
			},
		],
	});
	useSessionStore.setState({ sessionId: "session-1", sessionName: "First", status: "ready" });
	await mount(undefined, view === "web" ? <WebSessionBar /> : <DesktopSessionTabs />);
	expect(document.querySelector('[data-titlebar-session-name] [data-provider-mark="antigravity"]')).not.toBeNull();
	if (view === "desktop") expect(document.querySelector('[data-session-tab="two"] [data-omp-mark]')).not.toBeNull();
});

describe("DesktopSessionTabs", () => {
	const click = async (node: unknown) => {
		if (!(node instanceof HTMLElement)) throw new Error("Expected a mounted control");
		await act(async () => node.click());
	};

	const start = async () => {
		useTabsStore.setState({
			tabs: [
				{ id: "one", title: "First task", cwd: "/w", status: "running", kind: "agent", unreadDone: false },
				{ id: "two", title: "Second task", cwd: "/w", status: "ready", kind: "agent", unreadDone: false },
				{
					id: "old",
					title: "Restored",
					cwd: "/w",
					status: "starting",
					kind: "agent",
					unreadDone: false,
					ghost: true,
				},
			],
			activeTabId: "one",
		});
		useSessionStore.setState({ sessionId: "session-1", sessionName: "First task", status: "ready" });
		await mount(undefined, <DesktopSessionTabs />);
	};

	const chip = (id: string) => document.querySelector<HTMLElement>(`[data-session-tab="${id}"]`)!;
	const tabIds = () =>
		Array.from(document.querySelectorAll('[role="tab"][data-session-tab]')).map(el =>
			el.getAttribute("data-session-tab"),
		);
	const picked = () =>
		[...document.querySelectorAll<HTMLElement>("[data-session-tab][data-picked]")].map(
			node => node.dataset.sessionTab,
		);
	const send = async (id: string, type: string, fields: Record<string, unknown>) => {
		await act(async () => {
			chip(id).dispatchEvent(
				Object.assign(new Event(type, { bubbles: true, cancelable: true }), { button: 0, pointerId: 1, ...fields }),
			);
		});
	};
	const strip = async () => {
		useTabsStore.setState({
			tabs: ["a", "b", "c", "d"].map(id => ({
				id,
				title: id,
				cwd: "/w",
				status: "ready",
				kind: "agent",
				unreadDone: false,
			})),
			activeTabId: "a",
		});
		await mount(undefined, <DesktopSessionTabs />);
	};

	const botStrip = async () => {
		const state = useBotsStore.getState().state;
		onTestFinished(() => useBotsStore.setState({ state }));
		const home = "/sessions/home.jsonl";
		const local: Bot = { ...quietBots(home, true)[0]!, workers: [] };
		// The same bot id and path on another computer belong to a different bot.
		const remote: Bot = { ...local, name: "Courier", device: "host", avatarShape: "cat", avatarColor: "mint" };
		useBotsStore.setState({ state: { ...state, bots: [local, remote], items: [] } });
		const base = {
			cwd: local.folder,
			kind: "chat",
			status: "ready",
			unreadDone: false,
			backend: { kind: "provider_cli", provider: "antigravity" },
		} as const;
		useTabsStore.setState({
			tabs: [
				{ ...base, id: "local", sessionPath: home },
				{ ...base, id: "remote", device: remote.device, botChatId: remote.id, sessionPath: home },
				{ ...base, id: "ordinary", sessionPath: "/sessions/ordinary.jsonl" },
				{ ...base, id: "worker", kind: "agent", openedBy: "local", stripVisible: true },
			],
			activeTabId: "local",
		});
		await mount(undefined, <DesktopSessionTabs />);
		return { local, remote, home };
	};

	it("shows each host's bot face instead of the backend and keeps ordinary chats and workers unchanged", async () => {
		const { local, remote } = await botStrip();
		const mark = '[data-provider-mark="antigravity"]';
		expect(chip("local").querySelector("[data-bot-face]")?.getAttribute("data-bot-face")).toBe(local.id);
		expect(chip("remote").querySelector("[data-bot-face]")?.getAttribute("data-face-shape")).toBe(remote.avatarShape);
		for (const id of ["local", "remote"]) expect(chip(id).querySelector(mark)).toBeNull();
		for (const id of ["ordinary", "worker"]) {
			expect(chip(id).querySelector(mark)).not.toBeNull();
			expect(chip(id).querySelector("[data-bot-avatar]")).toBeNull();
		}
	});

	const spinning = (id: string) => chip(id).querySelectorAll('[role="status"] svg').length;

	it("shows one spinner for a bot's own turn, including a paired bot in the background", async () => {
		const { home, remote } = await botStrip();
		const order = tabIds();
		const spin = () => ["local", "remote", "ordinary", "worker"].map(spinning);
		expect(spin()).toEqual([0, 0, 0, 0]);
		// A dedicated lane can start a turn before its host has reported a file.
		await act(async () => {
			useTabsStore.setState(s => ({
				tabs: s.tabs.map(tab => (tab.id === "remote" ? { ...tab, sessionPath: undefined } : tab)),
			}));
			summarize("remote", { status: "running" }, remote.device);
		});
		expect(spin()).toEqual([0, 1, 0, 0]);
		expect(chip("remote").querySelector("[data-bot-face]")).not.toBeNull();
		expect(chip("remote").textContent).toContain(translate("titlebar.status.working"));
		await act(async () => summarize("local", { sessionPath: home, status: "running" }));
		expect(spin()).toEqual([1, 1, 0, 0]);
		await act(async () => useTabsStore.setState({ activeTabId: "ordinary" }));
		expect(spin()).toEqual([1, 1, 0, 0]);
		await act(async () => summarize("remote", {}, remote.device));
		expect(spin()).toEqual([1, 0, 0, 0]);
		await act(async () => summarize("local", { sessionPath: home }));
		expect(spin()).toEqual([0, 0, 0, 0]);
		expect(tabIds()).toEqual(order);
	});

	it("keeps the owning bot busy until the last worker finishes", async () => {
		const { local, remote, home } = await botStrip();
		const worker: BotWorker = {
			session: "/project/build.jsonl",
			cwd: "/project",
			title: "Build",
			branch: null,
			since: local.createdAt,
			state: "working",
		};
		const show = (bots: Bot[]) => act(async () => useBotsStore.setState(s => ({ state: { ...s.state, bots } })));
		const active = { ...local, workers: [worker] };
		await show([active, remote]);
		expect([spinning("local"), spinning("remote")]).toEqual([1, 0]);
		expect(chip("local").querySelector(".omp-titlebar-status")?.getAttribute("data-tone")).toBe("busy");
		await act(async () => summarize("local", { sessionPath: home, status: "running" }));
		expect(spinning("local")).toBe(1);
		await act(async () => summarize("local", { sessionPath: home }));
		expect(spinning("local")).toBe(1);
		await show([active, { ...remote, workers: [worker] }]);
		expect([spinning("local"), spinning("remote")]).toEqual([1, 1]);
		await act(async () => summarize("build", { sessionPath: worker.session, status: "ready" }, remote.device));
		expect([spinning("local"), spinning("remote")]).toEqual([1, 0]);
		await show([{ ...local, workers: [{ ...worker, state: "idle" }] }, remote]);
		expect(spinning("local")).toBe(0);
		expect(chip("local").querySelector(".omp-titlebar-status")?.getAttribute("data-tone")).toBe("ready");
		expect(tabIds()).toEqual(["local", "remote", "ordinary", "worker"]);
	});

	it("follows live item links by device and ignores a disconnected host's last activity", async () => {
		const { home, remote } = await botStrip();
		const item = {
			id: "item",
			bot: remote.id,
			device: remote.device,
			session: home,
			title: "Build",
			status: "working",
			number: 1,
			version: 1,
			createdAt: remote.createdAt,
			updatedAt: remote.createdAt,
			lastEvent: 1,
			othersLast: 0,
			touched: 1,
			askedAt: null,
		} as const;
		const show = (live: true | undefined, online = true) =>
			act(async () =>
				useBotsStore.setState(s => ({
					state: {
						...s.state,
						items: [{ ...item, sessionLinks: [], live }],
						remote: [{ device: "host", name: "Studio", online, bots: [remote], items: [] }],
					},
				})),
			);
		await show(true);
		expect([spinning("local"), spinning("remote")]).toEqual([0, 1]);
		await show(undefined);
		expect(spinning("remote")).toBe(0);
		await show(true, false);
		expect(spinning("remote")).toBe(0);
		expect(chip("remote").querySelector("[data-bot-avatar]")).not.toBeNull();
	});

	it("keeps the same work mark on a bot's page after closing Home, including a late worker link", async () => {
		const { remote, home } = await botStrip();
		const feed = sessionListFeed("global", remote.device).store;
		const previous = feed.getState().sessions;
		onTestFinished(() => {
			feed.setState({ sessions: previous });
			usePageTabs.setState({ tabs: [], order: [] });
			useUiStore.getState().closeDestination();
		});
		const key = botPageKey(remote.id, remote.device);
		await act(async () => openPageTab("bot", key, "items"));
		const page = pageTabId("bot", key);
		await act(async () => summarize("remote", { sessionPath: home, status: "running" }, remote.device));
		expect([spinning("remote"), spinning(page)]).toEqual([1, 1]);
		await act(async () => {
			useTabsStore.setState(s => ({ tabs: s.tabs.filter(tab => tab.id !== "remote") }));
			summarize("remote", { sessionPath: home }, remote.device);
		});
		expect(spinning(page)).toBe(0);
		const path = "/sessions/build.jsonl";
		await act(async () => summarize("build", { sessionPath: path, status: "running" }, remote.device));
		expect(spinning(page)).toBe(0);
		await act(async () =>
			feed.setState({
				sessions: [
					{
						id: "build",
						path,
						cwd: "/project",
						openedBySession: home,
						title: "Build",
						firstMessage: "",
						messageCount: 1,
						status: "pending",
						size: 10,
						created: remote.createdAt,
						modified: remote.createdAt,
					},
				],
			}),
		);
		expect(spinning(page)).toBe(1);
		await act(async () => summarize("build", { sessionPath: path }, remote.device));
		expect(spinning(page)).toBe(0);
		expect(tabIds()).toEqual(["local", "ordinary", "worker", page]);
	});

	it("stands a group's room and a bot's page among the sessions, with their own names, menu and ✕", async () => {
		const state = useBotsStore.getState().state;
		onTestFinished(() => {
			useBotsStore.setState({ state });
			usePageTabs.setState({ tabs: [], order: [] });
			useUiStore.getState().closeDestination();
		});
		const bots = quietBots("/sessions/home.jsonl", true);
		const bot = bots[0]!;
		const room = {
			id: "r1",
			name: "Launch crew",
			members: [bot.id],
			replyMode: "bot",
			createdAt: "2026-12-01T00:00:00Z",
			messages: [],
			lastSeq: 0,
			seen: {},
			threads: {},
			maxHandoffDepth: 2,
			maxHandoffsPerTurn: 3,
		} as unknown as Room;
		useBotsStore.setState({ state: { ...state, bots, rooms: [room] } });
		await strip();
		await act(async () => {
			openPageTab("room", "r1");
			openPageTab("bot", bot.id, "settings");
		});
		const page = `bot:${bot.id}`;
		const selected = () =>
			document.querySelector('[role="tab"][aria-selected="true"]')?.getAttribute("data-session-tab");
		expect(tabIds()).toEqual(["a", "b", "c", "d", "room:r1", page]);
		expect(chip("room:r1").textContent).toContain("Launch crew");
		expect(chip(page).textContent).toContain(bot.name);
		expect(chip(page).textContent).toContain(translate("bots.pane.settings"));
		expect(selected()).toBe(page);
		// The session's own buttons and menu have nothing to act on here.
		expect(document.querySelector(`button[aria-label="${translate("titlebar.actions")}"]`)).toBeNull();

		await click(chip("room:r1"));
		expect(useUiStore.getState()).toMatchObject({ destination: "tab", pageTab: "room:r1" });
		expect(selected()).toBe("room:r1");
		await click(chip("b"));
		expect(useUiStore.getState().destination).toBe("session");
		expect(selected()).toBe("b");

		await send("room:r1", "contextmenu", { clientX: 4, clientY: 4 });
		const close = translate("tabOverview.close", { title: "Launch crew" });
		const row = [...document.querySelectorAll('[role="menuitem"]')].find(item => item.textContent === close);
		await click(row);
		expect(tabIds()).toEqual(["a", "b", "c", "d", page]);
		expect(tabsApi.close).not.toHaveBeenCalled();
	});

	it("marks a group's tab with a session tab's spinner only while the group is at work, and never with counts", async () => {
		const state = useBotsStore.getState().state;
		onTestFinished(() => {
			useBotsStore.setState({ state });
			usePageTabs.setState({ tabs: [], order: [] });
			useUiStore.getState().closeDestination();
		});
		const bot = { ...quietBots("/sessions/home.jsonl", true)[0]!, workers: undefined };
		const worker = { session: "/s/w1", title: "Build", state: "working" } as unknown as BotWorker;
		const room = (turn?: "asked" | "replied") =>
			({
				id: "r1",
				name: "Launch crew",
				members: [bot.id],
				replyMode: "all",
				createdAt: "2026-12-01T00:00:00Z",
				messages: turn
					? [
							{
								id: "m1",
								seq: 1,
								at: "",
								author: "owner",
								name: "",
								text: "go",
								turns: [{ bot: bot.id, name: bot.name, state: turn, at: "" }],
								hops: 0,
							},
						]
					: [],
				lastSeq: 1,
				seen: {},
				threads: {},
			}) as unknown as Room;
		const show = (bots: Bot[], rooms: Room[]) =>
			act(async () => useBotsStore.setState({ state: { ...state, bots, items: [], rooms } }));
		const spins = () => chip("room:r1").querySelector('[role="status"] svg') !== null;
		const words = () => chip("room:r1").textContent;
		await show([bot], [room()]);
		await strip();
		await act(async () => openPageTab("room", "r1"));
		expect([spins(), words()]).toEqual([false, "Launch crew"]);
		const atWork = `Launch crew${translate("titlebar.status.working")}`;
		await show([bot], [room("asked")]);
		expect([spins(), words()]).toEqual([true, atWork]);
		await show([bot], [room("replied")]);
		expect([spins(), words()]).toEqual([false, "Launch crew"]);
		// Neither the room thread nor a member's own tab needs to be open here.
		const paired = { ...bot, device: "studio" };
		const crew = { ...room(), roster: [paired] };
		await show([bot, paired], [crew]);
		const home = { sessionPath: "/sessions/home.jsonl", status: "running", settling: true } as const;
		act(() => summarize("home", home));
		expect(spins()).toBe(false);
		act(() => summarize("home", home, paired.device));
		expect([spins(), words()]).toEqual([true, atWork]);
		act(() => useHostedSessionsStore.setState({ summaries: {} }));
		expect(spins()).toBe(false);
		// A member's worker, also while another tab is on screen.
		await show([{ ...bot, workers: [worker] }], [room("replied")]);
		await click(chip("b"));
		expect([spins(), words()]).toEqual([true, atWork]);
		expect(chip("room:r1").querySelector("[data-bot-count]")).toBeNull();
		await show([{ ...bot, workers: [{ ...worker, state: "idle" } as BotWorker] }], [room("replied")]);
		expect([spins(), words()]).toEqual([false, "Launch crew"]);
	});

	it("does not render the strip again for a tab off the strip, only for one on it", async () => {
		useTabsStore.setState({
			tabs: [
				{ id: "a", title: "a", cwd: "/w", status: "ready", kind: "agent", unreadDone: false },
				{ id: "b", title: "b", cwd: "/w", status: "ready", kind: "agent", unreadDone: false },
				{ id: "worker", cwd: "/w", status: "running", kind: "agent", unreadDone: false, stripVisible: false },
			],
			activeTabId: "a",
		});
		let renders = 0;
		const counted = (
			<Profiler id="strip" onRender={() => (renders += 1)}>
				<DesktopSessionTabs />
			</Profiler>
		);
		await mount(undefined, counted);
		// What the strip reads besides the tabs (the session lists it names tabs from) settles first.
		await act(async () => {});
		expect(tabIds()).toEqual(["a", "b"]);
		const before = renders;
		// A background worker (an agent's, kept off the strip) reports its steps.
		await act(async () => {
			for (const title of ["step 1", "step 2", "step 3"])
				useTabsStore
					.getState()
					.applyTabStatus({ kind: "agent", tabId: "worker", cwd: "/w", status: "running", title });
		});
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "worker")?.title).toBe("step 3");
		expect(renders).toBe(before);
		await act(async () => {
			useTabsStore
				.getState()
				.applyTabStatus({ kind: "agent", tabId: "b", cwd: "/w", status: "ready", title: "b renamed" });
		});
		expect(renders).toBeGreaterThan(before);
		expect(chip("b").textContent).toContain("b renamed");
		expect(tabIds()).toEqual(["a", "b"]);
	});

	it("skips list activity that leaves the strip's names alone, including a change of recency", async () => {
		const ids = ["a", "b"];
		useTabsStore.setState({
			tabs: ids.map(id => ({
				id,
				cwd: "/w",
				sessionPath: `/s/${id}`,
				status: "running",
				kind: "agent",
				unreadDone: false,
			})),
			activeTabId: "a",
		});
		useSessionStore.setState({ sessionId: "a", sessionName: null });
		const renders = vi.fn();
		await mount(
			undefined,
			<Profiler id="strip" onRender={renders}>
				<DesktopSessionTabs />
			</Profiler>,
		);
		const feed = sessionListFeed("global").store;
		const previous = feed.getState().sessions;
		onTestFinished(() => feed.setState({ sessions: previous }));
		const [a, b] = ids.map(id => ({
			id,
			path: `/s/${id}`,
			cwd: "/w",
			title: null,
			firstMessage: `Prompt ${id}`,
			messageCount: 2,
			status: "complete" as const,
			size: 10,
			created: "2026-01-01T00:00:00Z",
			modified: "2026-01-01T00:00:00Z",
		}));
		act(() => feed.setState({ sessions: [a, b] }));
		expect(chip("a").textContent).toContain("Prompt a");
		expect(chip("b").textContent).toContain("Prompt b");
		renders.mockClear();
		act(() => feed.setState({ sessions: [{ ...b, modified: "2026-01-01T00:00:01Z", size: 20 }, a] }));
		expect(renders).not.toHaveBeenCalled();
		const renamed = { ...b, firstMessage: "Updated" };
		act(() => feed.setState({ sessions: [renamed, a] }));
		expect(chip("b").textContent).toContain("Updated");
		const named = { ...a, title: "Named" };
		act(() => feed.setState({ sessions: [renamed, named] }));
		expect(chip("a").textContent).toContain("Named");
		act(() => feed.setState({ sessions: [renamed, { ...named, autoTitle: "New subtitle" }] }));
		expect(chip("a").textContent).toContain("New subtitle");
		act(() => feed.setState({ sessions: [named] }));
		expect(chip("b").textContent).not.toContain("Updated");
		expect(tabIds()).toEqual(ids);
	});

	it("keeps the strip in place as C becomes the newest session, finishes and B takes focus", async () => {
		await strip();
		const feed = sessionListFeed("global").store;
		const previous = feed.getState().sessions;
		onTestFinished(() => feed.setState({ sessions: previous }));
		const order = ["a", "b", "c", "d"];
		await click(chip("c"));
		expect(tabIds()).toEqual(order);
		await act(async () => {
			for (const tabId of order)
				useTabsStore.getState().applyTabStatus({
					kind: "agent",
					cwd: "/w",
					tabId,
					sessionPath: `/s/${tabId}`,
					status: tabId === "c" ? "running" : "ready",
				});
			feed.setState({
				sessions: ["mail", "c", "d", "b", "a"].map((id, index) => ({
					id,
					path: `/s/${id}`,
					cwd: "/w",
					title: `Chat ${id}`,
					firstMessage: "hello",
					messageCount: 2,
					status: "complete",
					size: 10,
					created: "2026-01-01T00:00:00Z",
					modified: `2026-01-01T00:00:0${4 - index}Z`,
				})),
			});
		});
		expect(tabIds()).toEqual(order);
		await click(chip("b"));
		await act(async () => {
			useTabsStore.getState().applyTabStatus({ tabId: "c", cwd: "/w", kind: "agent", status: "ready" });
		});
		expect(chip("b").getAttribute("aria-selected")).toBe("true");
		expect(tabIds()).toEqual(order);
		expect(tabsApi.reorder).not.toHaveBeenCalled();
	});

	it("selects from the active tab or last toggle, and clears on Escape and plain click", async () => {
		await strip();
		await send("c", "click", { shiftKey: true });
		expect(picked()).toEqual(["a", "b", "c"]);
		await send("b", "click", { metaKey: true });
		expect(picked()).toEqual(["a", "c"]);
		await send("d", "click", { ctrlKey: true });
		expect(picked()).toEqual(["a", "c", "d"]);
		await send("c", "click", { shiftKey: true });
		expect(picked()).toEqual(["c", "d"]);
		expect(useTabsStore.getState().activeTabId).toBe("a");
		await act(async () => {
			window.dispatchEvent(Object.assign(new Event("keydown", { cancelable: true }), { key: "Escape" }));
		});
		expect(picked()).toEqual([]);
		await send("d", "click", { shiftKey: true });
		expect(picked()).toEqual(["a", "b", "c", "d"]);
		await click(chip("a"));
		expect(picked()).toEqual([]);
	});

	it("keeps the last remaining tab active after toggling off the focused tab", async () => {
		await strip();
		await send("d", "click", { ctrlKey: true });
		await send("a", "click", { ctrlKey: true });
		expect(picked()).toEqual([]);
		expect(useTabsStore.getState().activeTabId).toBe("d");
	});

	it("cancels a drag with Escape without changing the saved order", async () => {
		await strip();
		await send("a", "pointerdown", { clientX: 10 });
		await send("a", "pointermove", { clientX: 310 });
		await act(async () => {
			window.dispatchEvent(Object.assign(new Event("keydown", { cancelable: true }), { key: "Escape" }));
		});
		await send("a", "pointerup", { clientX: 310 });
		expect(document.querySelector("[data-drop]")).toBeNull();
		expect(tabsApi.reorder).not.toHaveBeenCalled();
	});

	it.each([false, true])("shows the drop edge and persists one ordered move (group %s)", async group => {
		await strip();
		if (group) await send("c", "click", { metaKey: true });
		for (const [i, id] of ["a", "b", "c", "d"].entries()) {
			Object.assign(chip(id).closest('[role="presentation"]')!, {
				getBoundingClientRect: () => ({ left: i * 80, width: 80 }),
			});
		}
		await send("a", "pointerdown", { clientX: 10 });
		await send("a", "pointermove", { clientX: 310 });
		expect(chip("d").getAttribute("data-drop")).toBe("after");
		await send("a", "pointerup", { clientX: 310 });
		await click(chip("a"));
		expect(chip("d").getAttribute("data-drop")).toBeNull();
		const expected = group ? ["b", "d", "a", "c"] : ["b", "c", "d", "a"];
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(expected);
		expect(tabsApi.reorder).toHaveBeenCalledExactlyOnceWith(expected);
		expect(picked()).toEqual(group ? ["a", "c"] : []);
	});

	it.each(["cross", "menu", "mac", "windows"] as const)("dismisses only selected tabs through %s", async route => {
		await strip();
		await send("c", "click", { metaKey: true });
		if (route === "cross")
			await click(chip("c").closest('[role="presentation"]')?.querySelector("button[aria-hidden]"));
		else if (route === "menu") {
			await send("c", "contextmenu", { clientX: 100, clientY: 20 });
			await click(
				[...document.querySelectorAll('[role="menuitem"]')].find(node =>
					node.textContent?.includes("Close 2 selected tabs"),
				),
			);
		} else {
			expect(compileKeymap(KEYMAP_ACTIONS, {}, route).get(route === "mac" ? "⌘W" : "⌃W")).toBe("tab.close");
			await act(async () => {
				expect(closeActiveTab()).toBe("closed");
			});
		}
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["b", "d"]);
		expect(tabsApi.close).toHaveBeenCalledTimes(2);
		expect(picked()).toEqual([]);
	});

	it("leaves a blank start tab after selecting all, keeping running sessions alive off the strip", async () => {
		await strip();
		await act(async () =>
			useTabsStore.setState(s => ({
				tabs: s.tabs.map(tab => (tab.id === "c" ? { ...tab, status: "running" } : tab)),
			})),
		);
		await send("d", "click", { shiftKey: true });
		await click(chip("d").closest('[role="presentation"]')?.querySelector("button[aria-hidden]"));
		expect(tabsApi.spawn).toHaveBeenCalledOnce();
		expect(tabsApi.close).toHaveBeenCalledTimes(3);
		expect(useTabsStore.getState().tabs).toMatchObject([
			{ id: "c", stripHidden: true },
			{ id: "blank", placeholder: true },
		]);
	});

	it("lists real tabs, hides running work on Delete without stopping it, and never fetches usage in the strip", async () => {
		await start();
		const active = document.querySelector('[role="tab"][aria-selected="true"]');
		expect(active?.textContent).toContain("First task");
		expect(active?.textContent).toContain(translate("titlebar.status.ready"));
		expect(active?.getAttribute("aria-keyshortcuts")).toBe("Shift+F10 Delete");
		expect(document.querySelector('[role="tab"][data-tab-id]')).toBeNull();
		expect(document.querySelector('[role="tab"][data-session-tab="old"]')?.hasAttribute("disabled")).toBe(true);
		await act(async () => summarize("one", { status: "running", ask: "approval" }));
		expect(active?.textContent).toContain(translate("attention.approval"));
		await act(async () => summarize("one", { status: "running" }));
		expect(active?.textContent).toContain(translate("titlebar.status.working"));
		const pick = vi.spyOn(useTabsStore.getState(), "switchTab").mockResolvedValue(undefined);
		try {
			await click(document.querySelector('[role="tab"][data-session-tab="two"]'));
			expect(pick).toHaveBeenCalledWith("two");
		} finally {
			pick.mockRestore();
		}
		const press = new Event("keydown", { bubbles: true, cancelable: true });
		Object.defineProperty(press, "key", { value: "Delete" });
		await act(async () => {
			active?.dispatchEvent(press);
		});
		// The strip's close only takes the running tab off the strip: no close, no confirm, the run goes on.
		await vi.waitFor(() =>
			expect(useTabsStore.getState().tabs.find(tab => tab.id === "one")?.stripHidden).toBe(true),
		);
		expect(useUiStore.getState().armedCloseTab).toBeNull();
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toContain("one");
		expect(useTabsStore.getState().activeTabId).toBe("two");
		expect(document.querySelector('[role="tab"][data-session-tab="one"]')).toBeNull();
		expect(getSessionStats).not.toHaveBeenCalled();
	});

	it("opens the active tab's actions using Shift+F10 or the visible menu button", async () => {
		await start();
		await act(async () => {
			useSessionStore.setState({ cwd: "/work/route" });
			useRemoteStore.setState({
				state: { hosts: [{ deviceId: "studio", name: "Studio", state: "offline" }] } as unknown as RemoteState,
			});
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab =>
					tab.id === "one"
						? {
								...tab,
								device: "studio",
								worktree: {
									baseCwd: "/work/project",
									path: "/work/route",
									branch: "feature/route",
									name: "route",
								},
							}
						: tab,
				),
			}));
		});
		const active = document.querySelector('[role="tab"][aria-selected="true"]');
		const press = new Event("keydown", { bubbles: true, cancelable: true });
		Object.defineProperties(press, { key: { value: "F10" }, shiftKey: { value: true } });
		await act(async () => {
			active?.dispatchEvent(press);
		});
		expect(press.defaultPrevented).toBe(true);
		const menu = document.querySelector('[role="menu"]');
		const item = (key: string) =>
			Array.from(document.querySelectorAll('[role="menuitem"]')).find(row =>
				row.textContent?.includes(translate(key)),
			);
		expect(menu?.getAttribute("aria-label")).toBe(translate("titlebar.actions"));
		for (const key of [
			"titlebar.rename",
			"titlebar.switchProject",
			"cmd.branch",
			"cmd.tree",
			"cmd.share",
			"cmd.tools",
			"cmd.import",
			"sessionStatus.openInsights",
		]) {
			expect(item(key), key).toBeDefined();
		}
		await click(item("titlebar.details"));
		const details = document.querySelector("[data-session-tab-details]");
		expect(details?.querySelector(".omp-titlebar-project")?.textContent).toBe("project");
		expect(details?.querySelector("[data-titlebar-worktree]")?.textContent).toBe("feature/route");
		expect(details?.querySelector('[data-device-chip="studio"]')?.getAttribute("data-link-state")).toBe("offline");
		await act(async () => useRemoteStore.setState({ state: { hosts: [] } as unknown as RemoteState }));
		expect(active?.textContent).toContain(translate("remote.tab.statusRemoved"));
		await click(document.querySelector("[data-session-tab-menu]"));
		await click(item("cmd.import"));
		expect(useUiStore.getState().importDialogOpen).toBe(true);
	});

	it("offers automatic titling in the rename dialog's tab order", async () => {
		await start();
		Reflect.defineProperty(HTMLElement.prototype, "select", { configurable: true, value: () => {} });
		try {
			await click(document.querySelector("[data-session-tab-menu]"));
			const rename = Array.from(document.querySelectorAll('[role="menuitem"]')).find(
				item => item.textContent === translate("titlebar.rename"),
			);
			await click(rename);
			const field = document.querySelector('[role="dialog"] input');
			const auto = document.querySelector('[role="dialog"] [data-auto-title]');
			expect(field?.getAttribute("aria-label")).toBe(translate("titlebar.rename"));
			expect(auto?.getAttribute("tabindex")).toBe("0");
			await click(auto);
			expect(useSessionStore.getState().sessionName).toBe("Generated");
			expect(setSessionName).not.toHaveBeenCalled();
		} finally {
			Reflect.deleteProperty(HTMLElement.prototype, "select");
		}
	});

	it("commits a typed name on Enter without that Enter pressing the actions button it hands focus back to", async () => {
		await start();
		Reflect.defineProperty(HTMLElement.prototype, "select", { configurable: true, value: () => {} });
		try {
			await click(document.querySelector("[data-session-tab-menu]"));
			const rename = Array.from(document.querySelectorAll('[role="menuitem"]')).find(
				item => item.textContent === translate("titlebar.rename"),
			);
			await click(rename);
			const field = document.querySelector('[role="dialog"] input') as HTMLInputElement;
			const press = new Event("keydown", { bubbles: true, cancelable: true });
			Object.defineProperties(press, { key: { value: "Enter" } });
			await act(async () => {
				field.dispatchEvent(press);
			});
			// A browser presses a focused button on Enter's keypress: unprevented, the menu reopened after a rename.
			expect(press.defaultPrevented).toBe(true);
			expect(document.querySelector('[role="dialog"] input')).toBeNull();
			expect(document.querySelector('[role="menu"]')).toBeNull();
		} finally {
			Reflect.deleteProperty(HTMLElement.prototype, "select");
		}
	});

	it("exits Settings when clicking the already-active session tab in the strip", async () => {
		await start();
		await act(async () => useUiStore.getState().openSettings("general"));
		expect(useUiStore.getState().destination).toBe("settings");
		await click(document.querySelector('[role="tab"][data-session-tab="one"]'));
		expect(useUiStore.getState().destination).toBe("session");
		expect(useTabsStore.getState().activeTabId).toBe("one");
	});

	it("hides background agent workers from the top tab bar until explicitly opened or focused, while always showing normal and bot home tabs", async () => {
		useTabsStore.setState({
			tabs: [
				{
					id: "bot-home",
					title: "유유",
					cwd: "/bots/yuyu",
					status: "ready",
					kind: "chat",
					botChatId: "yuyu",
					unreadDone: false,
				},
				{
					id: "user-tab",
					title: "모모",
					cwd: "/work/momo",
					status: "ready",
					kind: "agent",
					unreadDone: false,
				},
				{
					id: "worker-bg-1",
					title: "Phase 2",
					cwd: "/work/momo",
					status: "running",
					kind: "agent",
					openedBy: "bot-home",
					openedBySession: "/bots/yuyu/home.jsonl",
					unreadDone: false,
				},
				{
					id: "worker-bg-2",
					title: "AWS SES",
					cwd: "/work/momo",
					status: "ready",
					kind: "agent",
					openedBySession: "/bots/yuyu/home.jsonl",
					unreadDone: false,
				},
			],
			activeTabId: "bot-home",
			split: null,
		});
		useSessionStore.setState({ sessionId: "s-home", sessionName: "유유", status: "ready" });
		await mount(undefined, <DesktopSessionTabs />);

		// Normal user tab and bot home tab are shown; background agent workers stay hidden.
		expect(tabIds()).toEqual(["bot-home", "user-tab"]);

		// Explicitly activating a worker (e.g. clicking Open in bot home panel / sidebar) reveals it in the strip.
		await act(async () => {
			await useTabsStore.getState().switchTab("worker-bg-1");
		});
		expect(tabIds()).toEqual(["bot-home", "user-tab", "worker-bg-1"]);

		// Switching back to the bot home tab keeps the user-opened worker visible in the strip.
		await act(async () => {
			await useTabsStore.getState().switchTab("bot-home");
		});
		expect(tabIds()).toEqual(["bot-home", "user-tab", "worker-bg-1"]);

		// Opening another worker via show: "focus" (applyAgentView) also reveals it in the strip.
		await act(async () => {
			await useTabsStore.getState().applyAgentView({ tabId: "worker-bg-2", how: "focus" });
		});
		expect(tabIds()).toEqual(["bot-home", "user-tab", "worker-bg-1", "worker-bg-2"]);
	});
});
