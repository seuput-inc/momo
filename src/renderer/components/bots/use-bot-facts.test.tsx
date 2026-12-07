import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Bot } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import type { SessionSummary } from "../../../shared/session-summary";
import { I18nProvider } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { useHostedSessionsStore } from "../../stores/hosted-sessions";
import { useRemoteStore } from "../../stores/remote";
import { resetSessionListFeeds, sessionListFeed } from "../../stores/session-list";
import { botPageKey } from "./bot-page";
import type { BotFacts } from "./bot-view";
import { useBotFacts } from "./use-bot-facts";

// A paired Mac mini's bot: its Home chat is idle while two workers it opened there run (#55).
const momo: Bot = {
	id: "momo",
	name: "모모",
	device: "mini",
	folder: "/Users/me/.momo/bots/momo",
	home: "/Users/me/.omp/sessions/momo/home.jsonl",
	sessions: ["/Users/me/.omp/sessions/momo/home.jsonl"],
	workerLinks: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	lookAround: null,
	tidy: null,
	quiet: [],
	createdAt: "2026-11-01T00:00:00Z",
};

const row = (path: string, cwd: string, openedBySession?: string): SessionInfo => ({
	id: path,
	path,
	cwd,
	title: path,
	firstMessage: "hi",
	messageCount: 2,
	modified: "2026-12-01T00:00:00Z",
	created: "2026-12-01T00:00:00Z",
	size: 100,
	status: "complete",
	...(openedBySession ? { openedBySession } : {}),
});

const hostRows: SessionInfo[] = [
	row(momo.home as string, momo.folder),
	row("/Users/me/.omp/sessions/app/w1.jsonl", "/Users/me/momo/workspaces/app/w1", momo.home as string),
	row("/Users/me/.omp/sessions/app/w2.jsonl", "/Users/me/momo/workspaces/app/w2", momo.home as string),
];

const summary = (sessionPath: string, cwd: string, status: SessionSummary["status"]): SessionSummary => ({
	sessionPath,
	tabId: `t-${sessionPath}`,
	cwd,
	kind: "agent",
	status,
	agents: [],
});

/** The host pushes its summaries: Home idle, each worker running or not. */
function hostSays(w1: SessionSummary["status"], w2: SessionSummary["status"]): void {
	useHostedSessionsStore.setState({
		summaries: {
			mini: {
				version: `v-${w1}-${w2}`,
				sessions: [
					summary(hostRows[0].path, hostRows[0].cwd, "ready"),
					summary(hostRows[1].path, hostRows[1].cwd, w1),
					summary(hostRows[2].path, hostRows[2].cwd, w2),
				],
			},
		},
	});
}

let root: Root;
let facts: ReadonlyMap<string, BotFacts> = new Map();
let listShared: ReturnType<typeof vi.fn>;

function Probe({ bots = [momo] }: { bots?: readonly Bot[] } = {}) {
	facts = useBotFacts(bots);
	return null;
}

beforeEach(() => {
	const { window, document, HTMLElement, Event, Node } = parseHTML("<html><body></body></html>");
	for (const [key, value] of Object.entries({
		window,
		document,
		HTMLElement,
		Event,
		Node,
		IS_REACT_ACT_ENVIRONMENT: true,
	})) {
		vi.stubGlobal(key, value);
	}
	listShared = vi.fn(async (device?: string) => ({ version: "1", sessions: device === "mini" ? hostRows : [] }));
	Reflect.set(window, "omp", {
		sessions: { list: vi.fn(async () => []), listShared },
		events: { onSessionsChanged: () => () => {} },
	});
	resetSessionListFeeds();
	useBotsStore.setState({ state: { bots: [momo], items: [] } } as never);
	useRemoteStore.setState({
		state: { hosts: [{ deviceId: "mini", name: "맥미니", state: "online", platform: "darwin" }] },
	} as never);
	root = createRoot(globalThis.document.body);
});

afterEach(async () => {
	await act(async () => root.unmount());
	useHostedSessionsStore.setState({ summaries: {} });
	useRemoteStore.setState({ state: null } as never);
	resetSessionListFeeds();
	vi.unstubAllGlobals();
});

it("turns a paired host's idle bot working while workers it opened there run, and stops when they end (#55)", async () => {
	hostSays("ready", "ready");
	await act(async () => {
		root.render(
			<I18nProvider>
				<Probe />
			</I18nProvider>,
		);
	});
	// The host's list is read for its openers.
	expect(listShared).toHaveBeenCalledWith("mini");
	const working = () => facts.get(botPageKey("momo", "mini"))?.working;
	expect(working()).toBe(false);
	// Both workers start: the bot's row turns at once though its Home chat stays idle.
	await act(async () => hostSays("running", "running"));
	expect(working()).toBe(true);
	// One ends, one still runs.
	await act(async () => hostSays("ready", "running"));
	expect(working()).toBe(true);
	// Both end: the arc stops.
	await act(async () => hostSays("ready", "ready"));
	expect(working()).toBe(false);
});

it("reads a host list that arrives after the summaries", async () => {
	listShared.mockImplementation(async () => ({ version: "1", sessions: [] }));
	hostSays("running", "ready");
	await act(async () => {
		root.render(
			<I18nProvider>
				<Probe />
			</I18nProvider>,
		);
	});
	expect(facts.get(botPageKey("momo", "mini"))?.working).toBe(false);
	// The host's list changes (its push): the opener is known now.
	await act(async () => sessionListFeed("global", "mini").store.setState({ sessions: hostRows }));
	expect(facts.get(botPageKey("momo", "mini"))?.working).toBe(true);
});

it("turns a paired host's idle bot working when two delegated non-OMP workers run in project worktrees (#90)", async () => {
	const agyBot: Bot = {
		...momo,
		home: "agy-momo-home",
		sessions: ["agy-momo-home"],
		workerLinks: [],
	};
	const nonOmpRows: SessionInfo[] = [
		{
			...row(
				"momo-journal:antigravity:hash-w1",
				"/Users/owner/momo/workspaces/momo/agent-40db850a",
				"agy-momo-home",
			),
			viewPath: "agy-w1",
			ownerTabId: "tab-w1",
		},
		{
			...row("momo-live:w2", "/Users/owner/momo/workspaces/momo/agent-99aa22bb", "agy-momo-home"),
			ownerTabId: "tab-w2",
		},
	];
	listShared.mockImplementation(async (device?: string) => ({
		version: "1",
		sessions: device === "mini" ? nonOmpRows : [],
	}));
	useBotsStore.setState({ state: { bots: [agyBot], items: [] } } as never);
	const setRuns = (first: SessionSummary["status"], second: SessionSummary["status"]) =>
		useHostedSessionsStore.setState({
			summaries: {
				mini: {
					version: "1",
					sessions: [
						{
							sessionPath: "agy-momo-home",
							tabId: "tab-home",
							cwd: agyBot.folder,
							kind: "agent",
							status: "ready",
							agents: [],
						},
						{
							sessionPath: "agy-w1",
							tabId: "tab-w1",
							cwd: "/Users/owner/momo/workspaces/momo/agent-40db850a",
							kind: "agent",
							status: first,
							agents: [],
						},
						{
							sessionPath: "unsaved:tab-w2",
							tabId: "tab-w2",
							cwd: "/Users/owner/momo/workspaces/momo/agent-99aa22bb",
							kind: "agent",
							status: second,
							agents: [],
						},
					],
				},
			},
		});
	setRuns("running", "running");
	await act(async () => {
		root.render(
			<I18nProvider>
				<Probe bots={[agyBot]} />
			</I18nProvider>,
		);
	});
	expect(facts.get(botPageKey("momo", "mini"))?.working).toBe(true);
	await act(async () => setRuns("ready", "running"));
	expect(facts.get(botPageKey("momo", "mini"))?.working).toBe(true);
	await act(async () => setRuns("ready", "ready"));
	expect(facts.get(botPageKey("momo", "mini"))?.working).toBe(false);
});
