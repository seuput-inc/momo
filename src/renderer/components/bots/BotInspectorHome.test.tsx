import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, type Mock, onTestFinished, vi } from "vitest";
import meters from "../../../../native/momo/crates/agentctl/src/sidecar/tests/item-rates.json";
import type { Bot, BotsRequest, BotsState, BotWorker, Item } from "../../../shared/bots";
import { parseItemsV2Reply, projectLegacyItemsV2 } from "../../../shared/items-v2";
import { useChatInspector } from "../../hooks/use-chat-inspector";
import { useCurrentSessionTitle } from "../../hooks/use-current-session-title";
import { resetShellModeForTests } from "../../hooks/use-shell-mode";
import { I18nProvider, loadLocale, setLanguageOverride } from "../../lib/i18n";
import { TabRuntimeProvider } from "../../lib/tab-runtime-provider";
import { setBotFileDraft, unsavedBotFiles, useBotFileDrafts } from "../../stores/bot-file-drafts";
import { useBotQuestionsUi } from "../../stores/bot-questions";
import { ensureBots, resetBotsForTest, useBotsStore } from "../../stores/bots";
import { openPageTab, usePageTabs, useShownPageTab } from "../../stores/page-tabs";
import { resetSessionListFeeds, sessionListFeed } from "../../stores/session-list";
import { type SessionTab, useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { BotToolCard } from "../chat/bots/BotCards";
import { PanelContainer, preloadPanelViews } from "../layout/PanelContainer";
import { PanelToggle } from "../layout/PanelToggle";
import { loadSidebar } from "../layout/sidebar-chunk";
import { BotInspectorHome } from "./BotInspectorHome";
import { botPageTab, openBotFile, openBotPage, useBotFileRequest } from "./bot-page";
import { itemParticleField } from "./item-particles";
import { itemPlace, panelItemsOwner, showBotItemInPanel } from "./items/item-place";
import { useItemsUi } from "./items/item-store";
import { PageTabView } from "./PageTabView";

// CodeMirror takes the document it loads in, and each test here makes its own.
vi.mock("../common/TextEditor", () => ({ TextEditor: ({ value }: { value: string }) => <pre>{value}</pre> }));

const AT = "2026-12-01T00:00:00Z";
const bot: Bot = {
	id: "maple",
	name: "Maple",
	folder: "/bots/maple",
	home: "/s/maple-home.jsonl",
	sessions: ["/s/maple-home.jsonl"],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: AT,
};

function item(id: string, number: number, extra: Partial<Item>): Item {
	return {
		id,
		number,
		bot: bot.id,
		session: bot.home ?? "",
		title: `Item ${number}`,
		status: "working",
		links: [],
		createdAt: AT,
		updatedAt: AT,
		events: [],
		version: 1,
		...extra,
	};
}

const asking = item("ask-3", 3, {
	title: "Pick the release window",
	status: "needs_you",
	question: { id: 31, text: "When should the release go out?", options: ["Today", "Tomorrow"], recommended: 0 },
	events: [{ id: 31, at: AT, actor: "bot", kind: "asked", text: "When should the release go out?" }],
});
const working = item("work-2", 2, { title: "Tidy the changelog" });

const botTab: SessionTab = {
	id: "t-bot",
	cwd: bot.folder,
	kind: "agent",
	sessionPath: bot.home ?? "",
	status: "ready",
	unreadDone: false,
};
const plainTab: SessionTab = {
	id: "t-plain",
	cwd: "/work/other",
	kind: "agent",
	sessionPath: "/s/other.jsonl",
	status: "ready",
	unreadDone: false,
};

let root: Root;
let command: Mock<(request: BotsRequest) => Promise<BotsState>>;
const initialUi = useUiStore.getState();
const initialBots = useBotsStore.getState();

function click(selector: string) {
	const element = globalThis.document.querySelector(selector);
	if (!element) throw new Error(`Missing ${selector}`);
	return act(async () => {
		element.dispatchEvent(new globalThis.Event("click", { bubbles: true, cancelable: true }));
	});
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
		requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
		cancelAnimationFrame: (id: ReturnType<typeof setTimeout>) => clearTimeout(id),
	})) {
		vi.stubGlobal(key, value);
	}
	const state: BotsState = { bots: [bot], items: [asking, working] };
	command = vi.fn(async (_request: BotsRequest) => state);
	Reflect.set(window, "omp", {
		bots: {
			command,
			// An opened item's lazy Files section asks once its chunk is in: under a loaded run that is inside the test.
			artifacts: async () => ({ artifacts: [], holder: null }),
			onChanged: () => () => {},
			onItemsV2Changed: () => () => {},
		},
		schedules: {
			command: vi.fn(async () => ({ schedules: [], paused: false, runs: [], nextRuns: {} })),
			onState: () => () => {},
			onHostState: () => () => {},
		},
		sessions: {
			list: vi.fn(async () => []),
			listShared: vi.fn(async () => ({ version: "1.1", sessions: [] })),
			onChanged: () => () => {},
		},
		events: { onSessionsChanged: () => () => {} },
	});
	resetSessionListFeeds();
	sessionListFeed("global").store.setState({ sessions: [], isLoading: false, live: true, error: null });
	useBotsStore.setState({ state, command });
	useTabsStore.setState({ activeTabId: botTab.id, tabs: [botTab, plainTab] });
	useUiStore.setState({ panelVisible: false, panelTab: "files", destination: "session" });
	root = createRoot(globalThis.document.body);
});

afterEach(async () => {
	await act(async () => root.unmount());
	resetShellModeForTests();
	useBotFileRequest.setState(useBotFileRequest.getInitialState());
	usePageTabs.setState({ tabs: [], order: [] });
	useItemsUi.setState({ open: {}, pending: {} });
	useUiStore.setState(initialUi);
	resetBotsForTest();
	useBotsStore.setState(initialBots);
	useTabsStore.setState({ tabs: [], activeTabId: null });
	resetSessionListFeeds();
	vi.unstubAllGlobals();
});

describe("the side panel's bot Home", () => {
	it("lists the open items with their done count, and keeps agent markers out of routine titles", async () => {
		const title = "Review the next release checklist and publish the weekly report";
		const items = [
			asking,
			working,
			item("p", 4, { status: "planned" }),
			item("w", 5, { status: "waiting" }),
			...Array.from({ length: 51 }, (_, i) =>
				item(`closed-${i}`, i + 6, {
					status: i === 0 ? "done" : "canceled",
					closedAt: AT,
				}),
			),
		];
		window.omp.bots.itemsV2 = async (_device, request) =>
			projectLegacyItemsV2(request, { version: "fixture.1", state: { bots: [bot], items } });
		ensureBots();
		vi.mocked(window.omp.schedules.command).mockResolvedValue({
			paused: false,
			runs: [],
			nextRuns: {},
			schedules: [
				{
					id: "weekly",
					name: `[agent] ${bot.name}: ${title}`,
					cwd: bot.folder,
					enabled: true,
					prompt: title,
					frequency: { kind: "interval", minutes: 60 },
					createdAt: AT,
					autoApprove: false,
					model: null,
				},
			],
		});
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} />
				</I18nProvider>,
			),
		);
		// One section each, parted by hairlines: Needs you first, the other open items with the archive's done count.
		const sections = [...document.querySelectorAll("[data-inspector-bot] > [data-panel-section]")];
		expect(sections.map(section => section.getAttribute("data-panel-section"))).toEqual([
			"needs",
			"items",
			"routines",
			"identity",
		]);
		const listed = [...document.querySelectorAll("[data-inspector-open-item]")];
		expect(listed.map(row => row.getAttribute("data-inspector-open-item"))).toEqual(["work-2", "w", "p"]);
		// The panel's Items tab names the section: it draws no head of its own, no item count, no done count.
		expect(document.querySelector('[data-panel-section="items"]')?.getAttribute("aria-label")).toBe("Items");
		expect(document.querySelector('[data-panel-section="items"] h3')).toBeNull();
		expect(document.querySelector("[data-inspector-done]")).toBeNull();
		expect(document.querySelector("[data-bot-automation] [data-list-row-title]")?.textContent).toBe(title);
		expect(document.querySelector("[data-bot-automations]")?.textContent).not.toContain("Ask Maple in chat");
		// Needs you folds each question to one line: no quick replies or Reply yourself spread in the panel.
		expect(document.querySelectorAll("[data-inspector-needs] li")).toHaveLength(1);
		expect(document.querySelector("[data-inspector-needs] [data-choice]")).toBeNull();
	});

	it("orders items in progress, waiting, planned, then done: every open one, the three highest done numbers, the rest folded into a list that scrolls in itself (#76)", async () => {
		const stamp = (minute: number) => new Date(Date.parse(AT) + minute * 60_000).toISOString();
		// More open items than any cut would keep, given out of order; 58 done over two archive pages, canceled between.
		const opened = Array.from({ length: 12 }, (_, i) =>
			item(`open-${i}`, 100 + i, { status: (["waiting", "working", "planned"] as const)[i % 3] }),
		);
		const closed = Array.from({ length: 64 }, (_, i) =>
			item(`closed-${i}`, 200 + i, {
				status: i % 11 === 10 ? "canceled" : "done",
				closedAt: stamp(i),
				updatedAt: stamp(i),
			}),
		);
		const items = [asking, ...opened, ...closed];
		const pages: unknown[] = [];
		window.omp.bots.itemsV2 = async (_device, request) => {
			if (request.action === "itemsPage") pages.push(request.before);
			return projectLegacyItemsV2(request, { version: "fixture.1", state: { bots: [bot], items } });
		};
		ensureBots();
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} />
				</I18nProvider>,
			),
		);
		await act(async () => new Promise(resolve => setTimeout(resolve, 0)));
		const doc = globalThis.document;
		const ids = (selector: string, attribute: string) =>
			[...doc.querySelectorAll(selector)].map(row => row.getAttribute(attribute));

		// In progress first, then waiting, then planned, each by number (#323); none is cut.
		const byStatus = (status: Item["status"]) => opened.filter(row => row.status === status).map(row => row.id);
		expect(ids("[data-inspector-open-item]", "data-inspector-open-item")).toEqual([
			...byStatus("working"),
			...byStatus("waiting"),
			...byStatus("planned"),
		]);
		expect(byStatus("working")).toHaveLength(4);
		expect(byStatus("waiting")).toHaveLength(4);
		expect(byStatus("planned")).toHaveLength(4);
		// The question stays under Needs you, never among them.
		expect(doc.querySelector('[data-inspector-open-item="ask-3"]')).toBeNull();

		// Under them the three highest done numbers; a canceled one (closed-54, closed-43, …) is never listed.
		const done = closed.filter(row => row.status === "done").reverse();
		expect(done).toHaveLength(59);
		const recent = done.slice(0, 3);
		expect(ids("[data-inspector-done-item]", "data-inspector-done-item")).toEqual(recent.map(row => row.id));
		const section = doc.querySelector('[data-panel-section="items"]');
		const marks = [...doc.querySelectorAll("[data-inspector-open-item], [data-inspector-done-item]")];
		expect(doc.querySelectorAll("[data-inspector-waiting] [data-inspector-open-item]")).toHaveLength(0);
		expect(section?.querySelectorAll("[data-inspector-open-item]")).toHaveLength(12);
		expect(marks.map(row => row.hasAttribute("data-inspector-done-item"))).toEqual([
			...Array.from({ length: 12 }, () => false),
			true,
			true,
			true,
		]);
		expect(doc.querySelector("[data-inspector-done]")).toBeNull();
		// A done row keeps its status beside its title without striking it through.
		const row = doc.querySelector("[data-inspector-done-item]");
		expect(row?.textContent).toBe(`#${recent[0].number} ${recent[0].title}Done`);
		expect(row?.innerHTML).not.toContain("line-through");

		// The earlier ones wait behind one line.
		const more = doc.querySelector("[data-inspector-done-more]");
		expect(more?.textContent).toBe("+56 more");
		expect(more?.getAttribute("aria-expanded")).toBe("false");
		expect(doc.querySelector("[data-inspector-done-earlier]")).toBeNull();

		// Opened, they scroll inside their own list (a height limit and its own vertical scroll), highest number first.
		expect(pages).toEqual([undefined]);
		await click("[data-inspector-done-more]");
		expect(pages).toEqual([undefined, expect.objectContaining({ number: 214 })]);
		const earlier = doc.querySelector("[data-inspector-done-earlier]");
		expect(earlier?.getAttribute("class")).toMatch(/(^| )max-h-\S+/);
		expect(earlier?.getAttribute("class")).toMatch(/(^| )overflow-y-auto( |$)/);
		expect(ids("[data-inspector-done-earlier] [data-inspector-done-item]", "data-inspector-done-item")).toEqual(
			done.slice(3).map(row => row.id),
		);
		expect(doc.querySelectorAll("[data-inspector-done-items] [data-inspector-done-item]")).toHaveLength(3);
		expect(doc.querySelector("[data-inspector-done-more]")?.getAttribute("aria-expanded")).toBe("true");
		expect(doc.querySelector("[data-inspector-done-more]")?.textContent).toBe("Less");

		// Folded again by the same line.
		await click("[data-inspector-done-more]");
		expect(doc.querySelector("[data-inspector-done-earlier]")).toBeNull();
		expect(doc.querySelectorAll("[data-inspector-done-item]")).toHaveLength(3);

		// A done row opens its item in place, like an open one.
		await click(`[data-inspector-done-item="${done[1].id}"] button`);
		expect(useItemsUi.getState().open[panelItemsOwner(bot)]).toBe(itemPlace(bot.id, undefined, done[1].id));
	});

	it("keeps a worker linked to an older done item out of the folded list without walking the archive", async () => {
		const worker = {
			session: "/s/old.jsonl",
			title: "Previous work",
			cwd: "/w/old",
			branch: null,
			since: AT,
			state: "idle" as const,
			itemId: "d-0",
			itemNumber: 1,
		};
		// Another computer's session at the same path is not that item's, so it keeps its row and its own title.
		const twin = {
			...worker,
			device: "mini",
			tabId: "t-twin",
			title: "Unrelated",
			itemId: undefined,
			itemNumber: undefined,
		};
		const owner = { ...bot, workers: [worker, twin] };
		const items = Array.from({ length: 101 }, (_, i) =>
			item(`d-${i}`, i + 1, {
				status: "done",
				closedAt: AT,
				links: i === 0 ? [{ kind: "session", ref: worker.session }] : [],
			}),
		);
		const reads: string[] = [];
		window.omp.bots.itemsV2 = async (_device, request) => {
			reads.push(request.action);
			return projectLegacyItemsV2(request, { version: "fixture.1", state: { bots: [owner], items } });
		};
		ensureBots();
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={owner} />
				</I18nProvider>,
			),
		);
		expect(document.querySelector("[data-inspector-done-more]")?.textContent).toBe("+98 more");
		expect(reads.filter(action => action === "itemsPage")).toHaveLength(1);
		expect(reads).toContain("itemsLinked");
		expect([...document.querySelectorAll("[data-bot-worker] span.font-medium")].map(e => e.textContent)).toEqual([
			"Unrelated",
		]);
	});

	it("shows no fold while three done items or fewer exist, and lists them in the phone's sheet too", async () => {
		const stamp = (minute: number) => new Date(Date.parse(AT) + minute * 60_000).toISOString();
		const done = [0, 1, 2].map(i =>
			item(`d-${i}`, 10 + i, { status: "done", closedAt: stamp(i), updatedAt: stamp(i) }),
		);
		useBotsStore.setState({ state: { bots: [bot], items: [...done, item("p", 4, { status: "planned" }), working] } });
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} sheet />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		expect(
			doc.querySelector('[data-sheet-fold][data-panel-section="items"] [data-inspector-done]')?.textContent,
		).toBe("2 · Done 3");
		await click('[data-panel-section="items"] button');
		const rows = [...doc.querySelectorAll("[data-inspector-open-item], [data-inspector-done-item]")];
		expect(
			rows.map(row => row.getAttribute("data-inspector-open-item") ?? row.getAttribute("data-inspector-done-item")),
		).toEqual(["work-2", "p", "d-2", "d-1", "d-0"]);
		expect(doc.querySelector("[data-inspector-done-more]")).toBeNull();
	});

	it("orders the open items by status, then by number, and the done ones by descending number (#323, #899)", async () => {
		const stamp = (minute: number) => new Date(Date.parse(AT) + minute * 60_000).toISOString();
		const closed = (id: string, number: number, title: string, minute: number, status: Item["status"] = "done") =>
			item(id, number, { title, status, closedAt: stamp(minute), updatedAt: stamp(minute) });
		// Given in an order no rule would produce; a snoozed question follows the active questions with its wake time.
		const items = [
			item("plan-b", 30, { title: "나 계획", status: "planned" }),
			closed("done-old-b", 40, "Beta notes", 1),
			item("wait-10", 21, { title: "Deploy 10", status: "waiting" }),
			item("work-b", 11, { title: "banana", status: "working" }),
			closed("gone", 50, "Abandoned", 9, "canceled"),
			item("plan-a", 31, { title: "가 계획", status: "planned" }),
			item("snoozed", 60, { title: "Zebra", status: "needs_you", snoozedUntil: "2999-01-01T00:00:00Z" }),
			closed("done-new-z", 41, "Zulu", 5),
			item("wait-2", 20, { title: "Deploy 2", status: "waiting" }),
			item("work-a2", 13, { title: "Apple", status: "working" }),
			closed("done-old-a", 42, "alpha notes", 0),
			item("work-a1", 12, { title: "apple", status: "working" }),
			closed("done-new-m", 43, "Mike", 4),
			closed("done-new-a", 44, "Able", 3),
			asking,
		];
		useBotsStore.setState({ state: { bots: [bot], items } });
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		await click("[data-inspector-done-more]");
		const rows = [...doc.querySelectorAll("[data-inspector-open-item], [data-inspector-done-item]")];
		expect(
			rows.map(row => row.getAttribute("data-inspector-open-item") ?? row.getAttribute("data-inspector-done-item")),
		).toEqual([
			// One status reads by number, whatever its titles say.
			"snoozed",
			"work-b",
			"work-a1",
			"work-a2",
			"wait-2",
			"wait-10",
			"plan-b",
			"plan-a",
			// #41 closed last but stays behind the fold below #42.
			"done-new-a",
			"done-new-m",
			"done-old-a",
			"done-new-z",
			"done-old-b",
		]);
		expect(doc.querySelector("[data-inspector-needs] [data-inspector-needs-you]")).not.toBeNull();
		expect(doc.querySelector('[data-inspector-open-item="snoozed"]')?.textContent).toMatch(/Until .*\d:\d\d/);
		expect(doc.body.textContent).not.toContain("Abandoned");
	});

	it("lists the bot's questions first under Waiting one line each and opens one over the chat's composer", async () => {
		const marked = item("mark-4", 4, { title: "Check the logs", status: "needs_you" });
		useBotsStore.setState({ state: { bots: [bot], items: [asking, working, marked] } });
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		const rows = [...doc.querySelectorAll("[data-inspector-needs] [data-inspector-needs-you]")];
		// The number and the question's first line, nothing else.
		expect(rows.map(row => row.textContent)).toEqual(["#3 When should the release go out?", "#4 Check the logs"]);
		expect(doc.querySelector('[data-inspector-needs] [data-inspector-needs-you="work-2"]')).toBeNull();
		expect(doc.querySelector('[data-inspector-items] [data-inspector-open-item="work-2"]')).not.toBeNull();

		// A question opens its card over the composer of the chat the panel follows; the list stays.
		await click('[data-inspector-needs-you="ask-3"] button');
		expect(useBotQuestionsUi.getState().openByTab[botTab.id]).toBe("ask-3");
		expect(useItemsUi.getState().open[panelItemsOwner(bot)] ?? null).toBeNull();
		expect(command).not.toHaveBeenCalledWith(expect.objectContaining({ action: "item" }));

		// An item marked Needs you without a question opens in place.
		await click('[data-inspector-needs-you="mark-4"] button');
		expect(useItemsUi.getState().open[panelItemsOwner(bot)]).toBe(itemPlace(bot.id, undefined, "mark-4"));
		expect(doc.querySelector('[data-inspector-item="mark-4"]')).not.toBeNull();
		await click("[data-bot-item-back]");
		expect(doc.querySelector("[data-inspector-needs]")).not.toBeNull();
	});
});

function Shell() {
	useChatInspector(false);
	return <PanelToggle />;
}

describe("the bot Home's operations", () => {
	it("lists unlinked workers inside Items with no duplicate Workers section", async () => {
		const withWorkers: Bot = {
			...bot,
			workers: [
				{
					session: "/s/done.jsonl",
					title: "Save session cleanup",
					cwd: "/w/done",
					branch: "agent-done",
					since: AT,
					state: "idle",
				},
				{
					session: "/s/run.jsonl",
					title: "Bot drag order",
					cwd: "/w/run",
					branch: "agent-run",
					since: AT,
					state: "working",
					tabId: "t-worker",
				},
			],
		};
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={withWorkers} />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		// No duplicate Workers section: unlinked active workers sit inside Items, running first then finished.
		expect(doc.querySelector('[data-panel-section="workers"]')).toBeNull();
		const workers = [...doc.querySelectorAll('[data-panel-section="items"] [data-bot-worker]')];
		expect(workers.map(row => row.getAttribute("data-bot-worker"))).toEqual(["working", "idle"]);
		expect(workers[0]?.querySelector('button[aria-label="Stop"]')).not.toBeNull();
		expect(workers[0]?.textContent).not.toContain("Merge");
		expect(workers[1]?.textContent).not.toContain("Merge");
		expect(workers[1]?.textContent).toContain("agent-done");
	});

	it("shows a linked worker only once inside its item row and renders unlinked workers by their session title (#71, #158)", async () => {
		const withWorkers: Bot = {
			...bot,
			workers: [
				{
					session: "/s/run.jsonl",
					title: "Before starting, reset to dev",
					cwd: "/w/run",
					branch: "agent-run",
					since: AT,
					state: "working",
				},
				{
					session: "/s/other-match.jsonl",
					tabId: "linked-tab",
					title: "Another matching worker",
					cwd: "/w/other",
					branch: "review",
					since: AT,
					state: "idle",
				},
				{
					session: "/s/plain.jsonl",
					title: "Plain worker",
					cwd: "/w/plain",
					branch: null,
					since: AT,
					state: "idle",
				},
			],
		};
		const linkedItem = item("work-2", 2, {
			title: "Tidy the changelog",
			links: [
				{ kind: "session", ref: "/s/run.jsonl" },
				{ kind: "session", ref: "linked-tab" },
			],
		});
		useBotsStore.setState({ state: { bots: [withWorkers], items: [linkedItem] } });
		window.omp.bots.itemsV2 = async (_device, request) =>
			projectLegacyItemsV2(request, { version: "fixture.1", state: { bots: [withWorkers], items: [linkedItem] } });
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={withWorkers} />
				</I18nProvider>,
			),
		);
		await act(async () => {});
		// No separate Workers section; linked item renders once in Items, unlinked worker renders once as a worker row.
		expect(globalThis.document.querySelector('[data-panel-section="workers"]')).toBeNull();
		expect(globalThis.document.querySelectorAll('[data-inspector-open-item="work-2"]')).toHaveLength(1);
		const unlinkedTitles = [...globalThis.document.querySelectorAll("[data-bot-worker]")].map(
			row => row.querySelector("span.font-medium")?.textContent,
		);
		expect(unlinkedTitles).toEqual(["Plain worker"]);
		expect(
			globalThis.document
				.querySelector('[data-inspector-open-item="work-2"]')
				?.getAttribute("data-inspector-item-state"),
		).toBe("working");
		expect(globalThis.document.body.textContent).not.toContain("Before starting, reset to dev");
	});

	it("says a worker's state in a word and its branch by its own name, and never a raw key for a state it has no word for", async () => {
		const withWorkers: Bot = {
			...bot,
			workers: [
				{
					session: "/s/run.jsonl",
					title: "Bot drag order",
					cwd: "/w/run",
					branch: "momo/agent/agent-72210c11",
					since: AT,
					state: "working",
				},
				// A record another version wrote: no state this one knows.
				{ session: "/s/old.jsonl", title: "Old record", cwd: "/w/old", branch: null, since: AT } as never,
			],
		};
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={withWorkers} />
				</I18nProvider>,
			),
		);
		const subs = [...globalThis.document.querySelectorAll("[data-bot-worker-sub]")].map(sub => sub.textContent);
		expect(subs).toEqual(["Working · agent-72210c11", ""]);
		expect(globalThis.document.body.textContent).not.toContain("bots.workers.state");
		expect(globalThis.document.querySelector("[data-bot-worker-sub] [title]")?.getAttribute("title")).toBe(
			"momo/agent/agent-72210c11",
		);
	});

	it("excludes closed past workers from the unified Items list and never renders a Workers section", async () => {
		const withClosedWorkers: Bot = {
			...bot,
			workers: [
				{
					session: "/s/closed-1.jsonl",
					title: "Old merged task 1",
					cwd: "/w/c1",
					branch: "momo/agent/c1",
					since: AT,
					state: "closed",
				},
				{
					session: "/s/closed-2.jsonl",
					title: "Old merged task 2",
					cwd: "/w/c2",
					branch: "momo/agent/c2",
					since: AT,
					state: "closed",
				},
				{
					session: "/s/idle-1.jsonl",
					title: "Ready to merge",
					cwd: "/w/i1",
					branch: "momo/agent/i1",
					since: AT,
					state: "idle",
					tabId: "t-i1",
				},
				{
					session: "/s/run-1.jsonl",
					title: "Active worker",
					cwd: "/w/r1",
					branch: "momo/agent/r1",
					since: AT,
					state: "working",
					tabId: "t-r1",
				},
			],
		};
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={withClosedWorkers} />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		expect(doc.querySelector('[data-panel-section="workers"]')).toBeNull();
		const rows = [...doc.querySelectorAll('[data-panel-section="items"] [data-bot-worker]')];
		expect(rows.map(row => row.getAttribute("data-bot-worker"))).toEqual(["working", "idle"]);
		expect(doc.querySelector('[data-panel-section="items"]')?.textContent).not.toContain("Old merged task");

		const onlyClosed: Bot = {
			...bot,
			workers: [
				{
					session: "/s/closed-1.jsonl",
					title: "Old merged task 1",
					cwd: "/w/c1",
					branch: "momo/agent/c1",
					since: AT,
					state: "closed",
				},
			],
		};
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={onlyClosed} />
				</I18nProvider>,
			),
		);
		expect(doc.querySelector('[data-panel-section="workers"]')).toBeNull();
		expect(doc.querySelectorAll("[data-bot-worker]")).toHaveLength(0);
	});

	it("folds Items to one line in the phone's sheet, a tap opening its rows, and keeps Identity one line", async () => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} sheet />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		const fold = (name: string) => doc.querySelector(`[data-panel-section="${name}"]`);
		// Needs you stays whole; the lists wait behind their line.
		expect(doc.querySelector("[data-inspector-needs]")).not.toBeNull();
		expect(fold("items")?.getAttribute("data-sheet-fold")).toBe("closed");
		expect(doc.querySelector("[data-inspector-items]")).toBeNull();
		await click('[data-panel-section="items"] button[aria-expanded]');
		expect(fold("items")?.getAttribute("data-sheet-fold")).toBe("open");
		expect(doc.querySelector("[data-inspector-items]")).not.toBeNull();
		// Identity has nothing to fold: SOUL.md and MEMORY sit on its one line.
		expect(fold("identity")?.querySelector("button[aria-expanded]")).toBeNull();
		expect(doc.querySelector('[data-bot-identity="soul"] button')).not.toBeNull();
	});

	it("keeps the items at work in view under the sheet's closed Items line, in Home's order, at most four and one +N line (#242)", async () => {
		const items = [
			item("plan-a", 30, { title: "Plan A", status: "planned" }),
			item("work-10", 14, { title: "Work 10", status: "working" }),
			item("wait-a", 20, { title: "Wait A", status: "waiting" }),
			item("work-2", 12, { title: "Work 2", status: "working" }),
			item("snoozed", 60, { title: "Zebra", status: "needs_you", snoozedUntil: "2999-01-01T00:00:00Z" }),
			item("work-b", 13, { title: "banana", status: "working" }),
			item("work-a", 11, { title: "apple", status: "working" }),
			asking,
		];
		useBotsStore.setState({ state: { bots: [bot], items } });
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} sheet />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		const fold = doc.querySelector('[data-panel-section="items"]');
		expect(fold?.getAttribute("data-sheet-fold")).toBe("closed");
		const shown = () =>
			[...doc.querySelectorAll("[data-inspector-at-work] [data-inspector-open-item]")].map(row =>
				row.getAttribute("data-inspector-open-item"),
			);
		// Only the question and the reminder stay above the preview.
		expect(shown()).toEqual(["work-a", "work-2", "work-b", "work-10"]);
		expect(doc.querySelectorAll("[data-inspector-waiting] [data-inspector-open-item]")).toHaveLength(1);
		expect(doc.querySelector("[data-inspector-at-work-more]")?.textContent).toBe("+2 more");
		// A row opens its item as the full list's does.
		await click('[data-inspector-at-work] [data-inspector-open-item="work-a"] button');
		expect(useItemsUi.getState().open[panelItemsOwner(bot)]).toBe(itemPlace(bot.id, bot.device, "work-a"));
		await act(async () => useItemsUi.setState({ open: {} }));
		// +N opens the whole list in place of the preview.
		await click("[data-inspector-at-work-more]");
		expect(doc.querySelector('[data-panel-section="items"]')?.getAttribute("data-sheet-fold")).toBe("open");
		expect(doc.querySelector("[data-inspector-at-work]")).toBeNull();
		expect(doc.querySelectorAll("[data-inspector-open-item]")).toHaveLength(7);
		expect(doc.querySelectorAll("[data-inspector-items] [data-inspector-open-item]")).toHaveLength(6);
	});

	it("shows no +N line when every open item is at work, and the Items line alone while none is", async () => {
		useBotsStore.setState({ state: { bots: [bot], items: [working, asking] } });
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} sheet />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		expect(
			[...doc.querySelectorAll("[data-inspector-at-work] [data-inspector-open-item]")].map(row =>
				row.getAttribute("data-inspector-open-item"),
			),
		).toEqual(["work-2"]);
		expect(doc.querySelector("[data-inspector-at-work-more]")).toBeNull();

		const idle = [item("plan-a", 30, { status: "planned" }), item("wait-a", 20, { status: "waiting" })];
		await act(async () => useBotsStore.setState({ state: { bots: [bot], items: idle } }));
		const fold = doc.querySelector('[data-panel-section="items"]');
		expect(fold?.getAttribute("data-sheet-fold")).toBe("closed");
		expect(doc.querySelector("[data-inspector-at-work]")).toBeNull();
		expect(doc.querySelector("[data-inspector-at-work-more]")).toBeNull();
		// The line alone: its button and nothing under it.
		expect(fold?.children.length).toBe(1);
	});

	it("keeps the side panel's Items whole, with no preview of its own", async () => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} />
				</I18nProvider>,
			),
		);
		expect(globalThis.document.querySelector("[data-inspector-at-work]")).toBeNull();
		expect(globalThis.document.querySelector("[data-inspector-items]")).not.toBeNull();
	});

	it("leaves Routines out while the bot has none, and draws Identity as one line of SOUL.md and MEMORY (#164)", async () => {
		vi.mocked(window.omp.schedules.command).mockResolvedValue({
			paused: false,
			runs: [],
			nextRuns: {},
			schedules: [],
		});
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		expect(doc.querySelector('[data-panel-section="routines"]')).toBeNull();
		const identity = doc.querySelector('[data-panel-section="identity"]');
		// One line: the section's name and the two files, nothing under it.
		expect(identity?.children.length).toBe(1);
		expect([...(identity?.querySelectorAll("[data-bot-identity] button") ?? [])].map(b => b.textContent)).toEqual([
			"SOUL.md",
			"MEMORY",
		]);
		// The panel's own Settings tab takes the file: the chat stays in view.
		await click('[data-bot-identity="memory"] button');
		expect(useBotFileRequest.getState().filePage).toBe("memory");
		expect(useUiStore.getState()).toMatchObject({ panelTab: "bot-settings", destination: "session" });
		useBotFileRequest.setState({ filePage: null });
	});

	it("draws the sheet's own parts in place: the head over the sections, the chat's work over the folded lines (#121)", async () => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome
						bot={bot}
						sheet
						sheetHead={<div data-test-part="head" />}
						sheetWork={<div data-test-part="work" />}
					/>
				</I18nProvider>,
			),
		);
		const home = globalThis.document.querySelector("[data-inspector-sheet]");
		const order = [...(home?.children ?? [])].map(
			part => part.getAttribute("data-test-part") ?? part.getAttribute("data-panel-section"),
		);
		expect(order[0]).toBe("head");
		expect(order.indexOf("needs")).toBeLessThan(order.indexOf("work"));
		expect(order.indexOf("work")).toBeLessThan(order.indexOf("items"));
		expect(order.indexOf("items")).toBeLessThan(order.indexOf("identity"));
	});

	it("opens SOUL.md in the bot's Settings from Identity: the panel's tab, and from the phone's sheet the bot's page", async () => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} />
				</I18nProvider>,
			),
		);
		await click('[data-bot-identity="soul"] button');
		expect(useBotFileRequest.getState().filePage).toBe("soul");
		expect(useUiStore.getState()).toMatchObject({ panelTab: "bot-settings", destination: "session" });
		useBotFileRequest.setState({ filePage: null });
		useUiStore.setState({ panelTab: "bot-home" });

		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={bot} sheet />
				</I18nProvider>,
			),
		);
		await click('[data-bot-identity="soul"] button');
		expect(useBotFileRequest.getState()).toEqual({ filePage: "soul", forPage: bot.id });
		expect(usePageTabs.getState().tabs).toEqual([{ id: "bot:maple", kind: "bot", key: "maple", view: "settings" }]);
		expect(useUiStore.getState()).toMatchObject({
			panelTab: "bot-home",
			destination: "tab",
			pageTab: "bot:maple",
		});
		useBotFileRequest.setState({ filePage: null });
	});
});

describe("the bot Home's items in progress (#79)", () => {
	const openItemIds = () =>
		[...document.querySelectorAll("[data-inspector-open-item]")].map(row =>
			row.getAttribute("data-inspector-open-item"),
		);

	const runner = {
		session: "/s/run.jsonl",
		title: "Before starting, reset to dev",
		cwd: "/w/run",
		branch: "momo/agent/agent-run",
		since: AT,
		tabId: "t-worker",
	};
	const linked = item("work-2", 2, {
		title: "Tidy the changelog",
		links: [{ kind: "session", ref: "/s/run.jsonl" }],
	});
	const waiting = item("wait-4", 4, { title: "Hear from design", status: "waiting" });
	const done = item("done-1", 1, { title: "Draft the notes", status: "done", closedAt: AT });

	async function show(owner: Bot, items: Item[], sheet = false) {
		useBotsStore.setState({ state: { bots: [owner], items } });
		await act(async () =>
			root.render(
				<I18nProvider>
					<BotInspectorHome bot={owner} sheet={sheet} />
				</I18nProvider>,
			),
		);
		return (id: string) => globalThis.document.querySelector(`[data-inspector-open-item="${id}"]`);
	}

	afterEach(() => {
		vi.useRealTimers();
	});

	it.each([false, true])("marks only unlinked throwaway workers as Lookup (sheet=%s, #917)", async sheet => {
		useBotsStore.setState({ hostLive: () => true });
		const running = { ...runner, state: "working" as const, throwaway: true };
		const lookup = {
			...running,
			live: { model: "openai/gpt-5.4", speed: "ultrafast" },
			session: "/s/check.jsonl",
			tabId: "check",
			cwd: "/check",
			branch: null,
			title: "Check logs",
		};
		const plain = {
			...lookup,
			live: { model: "openai/gpt-5.4" },
			session: "/s/plain.jsonl",
			tabId: "plain",
			title: "Write notes",
			throwaway: false,
		};
		window.omp.bots.itemsV2 = async (_host, request) =>
			parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [running, lookup, plain],
				live: [],
				routines: [],
				identity: { soulExists: true, memoryExists: false },
			});
		const row = await show({ ...bot, workers: [running] }, [linked], sheet);
		const workers = [...document.querySelectorAll("[data-bot-worker]")];
		expect(workers).toHaveLength(2);
		expect(workers.find(worker => worker.textContent?.includes("Check logs"))?.textContent).toContain("Lookup");
		expect(document.querySelectorAll("[data-bot-worker] [data-model-speed]")).toHaveLength(1);
		expect(
			document
				.querySelector('[data-bot-worker] [aria-label="Ultrafast on"] [data-model-speed="ultrafast"]')
				?.getAttribute("fill"),
		).toBe("currentColor");
		expect(workers.find(worker => worker.textContent?.includes("Write notes"))?.textContent).not.toContain("Lookup");
		expect(row(linked.id)?.textContent).not.toContain("Lookup");
	});

	it.each([
		["starting", "In progress", "working"],
		["queued", "Waiting", "waiting"],
	] as const)("shows %s even with a pre-existing branch and no live turn", async (startup, label, glyph) => {
		const worker = { ...runner, state: "working" as const, startup };
		const row = await show({ ...bot, workers: [worker] }, [{ ...linked, startup }]);
		const line = row(linked.id);
		expect(line?.getAttribute("data-inspector-item-state")).toBe(startup);
		expect(line?.querySelector("[data-item-glyph]")?.getAttribute("data-item-glyph")).toBe(glyph);
		expect(line?.querySelector("[data-row-hit]")?.getAttribute("aria-description")).toBe(label);
		expect(line?.querySelector("[data-worker-badge]")?.textContent).toBe(label);
		expect(line?.querySelector("[data-inspector-item-activity]")?.getAttribute("title")).toBe(
			startup === "starting" ? "Preparing" : "Queued",
		);
		expect(
			line?.querySelector(
				'[data-bot-item-worker-done], [data-inspector-item-elapsed], [data-inspector-item-rate], button[aria-label="Stop"]',
			),
		).toBeNull();
	});

	it("pins every question above other waits on the phone, including a reminder with its wake time", async () => {
		const questions = Array.from({ length: 7 }, (_, index) =>
			item(`q-${index}`, 10 + index, { status: "needs_you", question: asking.question }),
		);
		const reminder = item("reminder", 1, { status: "needs_you", snoozedUntil: "2999-01-01T00:00:00Z" });
		const row = await show(bot, [waiting, reminder, working, ...questions], true);
		const section = document.querySelector('[data-panel-section="needs"]');
		expect(section?.textContent).toContain("Waiting");
		expect(section?.querySelectorAll("[data-inspector-needs-you]")).toHaveLength(7);
		expect(section?.querySelectorAll("[data-inspector-open-item]")).toHaveLength(1);
		expect(row("reminder")?.textContent).toMatch(/Until .*\d:\d\d/);
		expect(openItemIds()).toEqual(["reminder", working.id]);
		await click("[data-inspector-at-work-more]");
		expect(openItemIds()).toEqual(["reminder", working.id, waiting.id]);
	});

	it("keeps ordinary waits in Items even when a question is the only other row", async () => {
		await show(bot, [waiting, asking], true);
		expect(document.querySelector("[data-inspector-needs-you]")).not.toBeNull();
		expect(document.querySelector("[data-inspector-waiting]")).toBeNull();
		await click('[data-panel-section="items"] [data-row-hit]');
		expect(openItemIds()).toEqual([waiting.id]);
	});

	it("keeps a waiting-only phone sheet visible without suggesting that a question is open", async () => {
		const row = await show(bot, [waiting], true);
		expect(document.querySelector('[data-panel-section="needs"]')?.textContent).toContain("Waiting");
		expect(document.querySelector("[data-inspector-needs]")).toBeNull();
		expect(document.querySelector("[data-inspector-at-work-more]")).toBeNull();
		expect(row(waiting.id)?.textContent).toContain(waiting.title);
	});

	it.each([true, false])("keeps a linked worker's controls in Waiting (paused=%s)", async paused => {
		const owner: Bot = { ...bot, paused, workers: [{ ...runner, state: "working" }] };
		const row = await show(owner, [{ ...linked, snoozedUntil: paused ? undefined : "2999-01-01T00:00:00Z" }]);
		const line = row(linked.id);
		expect(line?.textContent).toContain("Waiting");
		expect(line?.querySelector("[data-inspector-item-elapsed], [data-particles]")).toBeNull();
		expect(line?.querySelector('[aria-label="Open"]')).not.toBeNull();
		expect(line?.querySelector('[aria-label="Stop"]')).not.toBeNull();
		await click(`[data-inspector-open-item="${linked.id}"] button[aria-label="Stop"]`);
		expect(command).toHaveBeenCalledWith({ action: "stopWorker", id: bot.id, session: runner.session });
	});

	it.each([false, true])("uses host observations on Home without changing the journal (sheet=%s)", async sheet => {
		const pending = { ...done, landing: "pending" as const };
		const merged = item("landed", 4, { stage: "merge", landing: "unpublished" });
		const idle = item("idle", 5, { workerPresence: "idle" });
		const missing = item("absent", 6, { workerPresence: "missing" });
		const asleep = item("asleep", 7, { workerPresence: "notStarted" });
		const row = await show(bot, [pending, merged, idle, missing, asleep, working], sheet);
		if (sheet) await click('[data-panel-section="items"] [data-row-hit]');
		expect(row(pending.id)?.textContent).toContain("Ready to merge");
		expect(row(merged.id)).toBeNull();
		expect(document.querySelector("[data-inspector-done-items]")?.textContent).toContain("Unpublished");
		expect(row(idle.id)?.textContent).toContain("Worker idle");
		expect(row(missing.id)?.textContent).toContain("No worker");
		expect(row(asleep.id)?.textContent).toContain("Worker not started");
		expect(row(working.id)?.textContent).not.toContain("No worker");
		expect(pending.status).toBe("done");
		expect(merged.status).toBe("working");
		expect(command).not.toHaveBeenCalled();
	});

	it("keeps the bot's choices on Home without a worker or a verdict", async () => {
		const merge = item("merge", 1, { stage: "merge" });
		const review = item("review", 3, { stage: "review" });
		const row = await show(bot, [merge, working, review]);
		expect(openItemIds()).toEqual([working.id, review.id, merge.id]);
		expect(row(review.id)?.textContent).toContain("In review");
		expect(row(merge.id)?.textContent).toContain("Ready to merge");
		expect(row(merge.id)?.querySelector("[data-inspector-item-actions]")).toBeNull();
	});

	it("keeps Stop on the live reviewer when the bot selects a different stage", async () => {
		const builder = { ...runner, state: "idle" as const };
		const reviewer = {
			...runner,
			session: "/s/look.jsonl",
			tabId: "t-look",
			branch: null,
			state: "working" as const,
		};
		const row = await show({ ...bot, workers: [builder, reviewer] }, [{ ...linked, stage: "merge" }]);
		expect(row(linked.id)?.textContent).toContain("Ready to merge");
		expect(command).not.toHaveBeenCalled();
		await click(`[data-inspector-open-item="${linked.id}"] button[aria-label="Stop"]`);
		expect(command).toHaveBeenCalledWith({ action: "stopWorker", id: bot.id, session: reviewer.session });
	});

	it("shows why work is paused, but keeps review and approval visible", async () => {
		const owner: Bot = { ...bot, paused: true, workers: [{ ...runner, state: "idle" }] };
		const paused = item("paused", 7, { wait: { text: "Check schedule" } });
		const row = await show(owner, [{ ...linked, stage: "review" }, paused, waiting]);
		expect(openItemIds()).toEqual([linked.id, waiting.id, paused.id]);
		expect(row(paused.id)?.textContent).toContain("Waiting");
		expect(row(paused.id)?.textContent).toContain("Paused · Check schedule");
		expect(row(paused.id)?.querySelector("[data-inspector-item-elapsed], [data-particles]")).toBeNull();
		expect(row(linked.id)?.textContent).toContain("In review");
		await show(owner, [{ ...linked, reviewPassed: true }, paused, waiting]);
		expect(row(linked.id)?.textContent).toContain("Ready to merge");
		await show(owner, [{ ...linked, status: "waiting", reviewPassed: true }]);
		expect(row(linked.id)?.textContent).toContain("Waiting");
		expect(row(linked.id)?.textContent).not.toContain("Ready to merge");
	});

	it("keeps a distinct mark and accessible state for each row, pausing the live cues when hidden", async () => {
		const plan = item("plan-5", 5, { status: "planned" });
		const running = { ...runner, state: "working" as const };
		const row = await show({ ...bot, workers: [running] }, [asking, linked, waiting, plan, done]);
		const needs = document.querySelector("[data-inspector-needs-you]");
		const closed = document.querySelector("[data-inspector-done-item]");
		for (const [entry, status, label] of [
			[needs, "needs_you", "Waiting"],
			[row(linked.id), "working", "In progress"],
			[row(waiting.id), "waiting", "Waiting"],
			[row(plan.id), "planned", "Planned"],
			[closed, "done", "Done"],
		] as const) {
			const icon = entry?.querySelector("[data-item-glyph]");
			expect(icon?.getAttribute("data-item-glyph")).toBe(status);
			expect(icon?.getAttribute("aria-hidden")).toBe("true");
			expect(entry?.querySelector("[data-row-hit]")?.getAttribute("aria-description")).toBe(label);
			expect(icon?.hasAttribute("data-live")).toBe(status !== "done" && status !== "planned");
		}
		expect(row(linked.id)?.querySelector("[data-working-arc]")).not.toBeNull();
		expect(closed?.querySelector("[data-item-tone], [data-bot-item-worker-done]")).toBeNull();
		Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
		await act(async () => {
			document.dispatchEvent(new Event("visibilitychange"));
		});
		expect(document.querySelector("[data-item-glyph][data-live]")).toBeNull();
	});

	it.each([undefined, "paired-host"])(
		"draws one in two lines from the host-authoritative botHome snapshot (%s): running clock, live activity, model then plan progress, while waiting and done rows keep one line",
		async device => {
			vi.useFakeTimers();
			const now = Date.parse("2026-12-01T09:00:00Z");
			vi.setSystemTime(now);
			useBotsStore.setState({ hostLive: () => true });
			const snapshots = [
				{
					tool: "Bash",
					detail: "bun test src/renderer",
					model: "anthropic/claude-opus-5-5",
					speed: "fast",
					elapsed: 194_000,
					usageTotal: 142_300,
					tokensPerSecond: 63.2,
				},
				{
					tool: "Bash",
					detail: "bun test src/renderer",
					model: "anthropic/claude-opus-5-5",
					progress: "1/2",
					elapsed: 196_000,
					usageTotal: 159_400,
				},
			];
			const hostWorker = {
				...runner,
				state: "working" as const,
				itemId: linked.id,
				itemNumber: linked.number,
				itemTitle: linked.title,
			};
			window.omp.bots.itemsV2 = async (host, request) => {
				expect(host).toBe(device ?? null);
				if (request.action !== "botHome") throw new Error(`unexpected read ${request.action}`);
				const live = snapshots.shift() ?? {
					tool: "Bash",
					detail: "bun test src/renderer",
					model: "anthropic/claude-opus-5-5",
					progress: "1/2",
					elapsed: 196_000,
				};
				return parseItemsV2Reply(request, {
					protocol: 2,
					bot: bot.id,
					workers: [{ ...hostWorker, live }],
					live: [{ item: linked.id, session: runner.session, ...live }],
					routines: [],
					identity: { specialty: "Ships releases", soulExists: true, memoryExists: true },
				});
			};
			const row = await show({ ...bot, device, workers: [hostWorker] }, [
				{ ...linked, device },
				{ ...waiting, device },
				{ ...done, device, usageTotal: 18_400 },
			]);
			const line = row("work-2");
			expect(line?.getAttribute("data-inspector-item-state")).toBe("working");
			expect(line?.querySelector("[data-inspector-item-tokens]")?.textContent).toBe("142.3k");
			expect(line?.querySelector("[data-inspector-item-rate]")?.textContent).toBe("63 tok/s");
			// The clock reads from the host's elapsed time and moves with the shared tick.
			expect(line?.querySelector("[data-inspector-item-elapsed]")?.textContent).toBe("3m 14s");
			// Under the title: the worker's open tool call in one line, and what it runs on.
			expect(line?.querySelector("[data-inspector-item-activity]")?.textContent).toBe(
				"Bash · bun test src/renderer",
			);
			expect(line?.querySelector("[data-inspector-item-side]")?.textContent).toBe("Opus 5.5");
			expect(line?.querySelector('[data-inspector-item-side] [data-provider-mark="anthropic"]')).not.toBeNull();
			expect(
				line?.querySelector('[data-inspector-item-side] [aria-label="Fast mode on"] [data-model-speed="fast"]'),
			).not.toBeNull();
			expect(line?.querySelector("[data-inspector-item-side] [title]")?.getAttribute("title")).toBe(
				"claude-opus-5-5",
			);
			// The mark and the clock say it runs: the status word is gone, and the worker is named by the item alone.
			expect(line?.textContent).not.toContain("In progress");
			expect(line?.textContent).not.toContain("Before starting");
			// The worker's Open and Stop take the clock's place under the pointer (local and remote alike).
			const actions = line?.querySelector("[data-inspector-item-actions]");
			expect(actions?.querySelector('button[aria-label="Open"]')).not.toBeNull();
			expect(actions?.querySelector('button[aria-label="Stop"]')).not.toBeNull();
			// The title is the row's click target: it opens the item in place.
			expect(line?.querySelector("[data-row-hit]")?.textContent).toBe("#2 Tidy the changelog");

			// Its plan progress, once the host reports it, takes the model's place and the clock ticks forward.
			await act(async () => vi.advanceTimersByTimeAsync(1000));
			expect(line?.querySelector("[data-inspector-item-elapsed]")?.textContent).toBe("3m 15s");
			expect(line?.querySelector("[data-model-speed]")).toBeNull();
			expect(line?.querySelector("[data-inspector-item-side]")?.textContent).toBe("1/2");

			expect(line?.querySelector("[data-inspector-item-tokens]")?.textContent).toBe("159.4k");
			expect(line?.querySelector("[data-inspector-item-rate]")).toBeNull();
			// Waiting and done stay one dense line each: the status word, no second line, no clock.
			const waits = row("wait-4");
			expect(waits?.classList.contains("omp-list-row")).toBe(true);
			expect(waits?.textContent).toContain("Waiting");
			const finished = globalThis.document.querySelector('[data-inspector-done-item="done-1"]');
			expect(finished?.classList.contains("omp-list-row")).toBe(true);
			expect(finished?.querySelector("[data-inspector-item-tokens]")?.textContent).toBe("18.4k");
			expect(finished?.querySelector("[data-inspector-item-rate]")).toBeNull();
			expect(waits?.querySelector("[data-inspector-item-tokens]")).toBeNull();
			for (const one of [waits, finished]) {
				expect(one?.querySelector("[data-inspector-item-activity]")).toBeNull();
				expect(one?.querySelector("[data-inspector-item-elapsed]")).toBeNull();
			}
		},
	);

	it.each([undefined, "paired-host"])(
		"falls back to itemsLive on an older host (%s) without botHome",
		async device => {
			vi.useFakeTimers();
			useBotsStore.setState({ hostLive: () => true });
			const snapshots = [
				{ tool: "Bash", detail: "cargo test", model: "anthropic/claude-opus-5-5" },
				{ tool: "Edit", detail: "main.rs", model: "openai/gpt-5.4" },
			];
			const asks: (string | null)[] = [];
			window.omp.bots.itemsV2 = async (host, request) => {
				if (request.action === "botHome") throw new Error("Invalid protocol 2 item query.");
				if (request.action !== "itemsLive") throw new Error("unrelated read");
				expect(request.bot).toBe(bot.id);
				asks.push(host);
				return parseItemsV2Reply(request, { protocol: 2, live: [{ item: linked.id, ...snapshots.shift() }] });
			};
			const row = await show({ ...bot, device }, [{ ...linked, device }]);
			const activity = () => row(linked.id)?.querySelector("[data-inspector-item-activity]")?.textContent;
			const side = () => row(linked.id)?.querySelector("[data-inspector-item-side]")?.textContent;
			expect(activity()).toBe("Bash · cargo test");
			expect(side()).toBe("Opus 5.5");
			await act(async () => vi.advanceTimersByTimeAsync(1000));
			expect(activity()).toBe("Edit · main.rs");
			expect(side()).toBe("5.4");
			expect(asks).toEqual([device ?? null, device ?? null]);
		},
	);

	it.each([undefined, "paired-host"])("shows the five lane readings and their particle speeds on %s", async device => {
		vi.useFakeTimers();
		useBotsStore.setState({ hostLive: () => true });
		const readings = Object.values(meters);
		let index = 0;
		window.omp.bots.itemsV2 = async (host, request) => {
			if (request.action !== "botHome" || host !== (device ?? null)) throw new Error("unexpected read");
			const line = readings[index++];
			// After the last reading the connection stalls without rejecting.
			if (!line) return new Promise<never>(() => {});
			return parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [{ ...runner, state: "idle", itemId: line.item }],
				live: [line],
				routines: [],
				identity: { specialty: null, soulExists: true, memoryExists: true },
			});
		};
		const row = await show({ ...bot, device }, [{ ...linked, device, id: meters.codex.item }], Boolean(device));
		const rate = () => row(meters.codex.item)?.querySelector("[data-inspector-item-rate]")?.textContent;
		const field = () => row(meters.codex.item)?.querySelector("[data-particles]");
		for (const reading of readings) {
			const speed = reading.tokensPerSecond;
			expect(rate()).toBe(`${"estimatedRate" in reading ? "~" : ""}${Math.round(speed)} tok/s`);
			expect(field()?.getAttribute("data-particles")).toBe("flowing");
			expect(Number(field()?.getAttribute("data-particles-period"))).toBe(
				itemParticleField(speed, reading.usageTotal).periodMs,
			);
			await act(async () => vi.advanceTimersByTimeAsync(1000));
		}
		await act(async () => vi.advanceTimersByTimeAsync(1000));
		expect(rate()).toBeUndefined();
		expect(field()?.getAttribute("data-particles")).toBe("idle");
	});

	it("clears the rate and particles when Bash ends without starting a review", async () => {
		vi.useFakeTimers();
		useBotsStore.setState({ hostLive: () => true });
		const readings = [
			{ tokensPerSecond: 47.6, estimatedRate: true },
			{ phase: "tool_running", tool: "Bash", tokensPerSecond: 0 },
			{ phase: "tool_running", tool: "Bash" },
			{ tokensPerSecond: 52.5 },
		];
		window.omp.bots.itemsV2 = async (_host, request) => {
			if (request.action !== "botHome") throw new Error("unexpected read");
			const live = readings.shift();
			return parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [{ ...runner, itemId: linked.id, state: live ? "working" : "idle", live }],
				live: live ? [{ item: linked.id, ...live }] : [],
				routines: [],
				identity: { specialty: null, soulExists: true, memoryExists: true },
			});
		};
		const row = await show(bot, [linked]);
		for (const expected of ["~48", "~48", "~48", "53"]) {
			expect(row(linked.id)?.querySelector("[data-inspector-item-rate]")?.textContent).toBe(`${expected} tok/s`);
			expect(row(linked.id)?.querySelector("[data-particles]")?.getAttribute("data-particles")).toBe("flowing");
			await act(async () => vi.advanceTimersByTimeAsync(1000));
		}
		expect(row(linked.id)?.getAttribute("data-inspector-item-state")).toBe("working");
		expect(row(linked.id)?.querySelector('[data-item-glyph="working"]')).not.toBeNull();
		expect(row(linked.id)?.querySelector('[data-working-arc], [data-item-glyph="done"]')).toBeNull();
		expect(row(linked.id)?.querySelector("[data-inspector-item-rate]")).toBeNull();
		expect(row(linked.id)?.querySelector("[data-particles]")).toBeNull();
	});

	it("keeps the rate visible in compact rows and replaces provisional usage on the next botHome read", async () => {
		vi.useFakeTimers();
		useBotsStore.setState({ hostLive: () => true });
		const readings = [
			{ usageTotal: 2180, tokensPerSecond: 36.7, estimatedRate: true },
			{ usageTotal: 2010, tokensPerSecond: 7.5 },
			{ usageTotal: 2010, tokensPerSecond: 0.49, estimatedRate: true },
		];
		window.omp.bots.itemsV2 = async (_host, request) => {
			if (request.action !== "botHome") throw new Error("unexpected read");
			const live = readings.shift();
			return parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [{ ...runner, state: "working", live }],
				// The second read only carries the rate on the working session.
				live: [{ item: linked.id, usageTotal: live?.usageTotal, ...(live?.estimatedRate ? live : {}) }],
				routines: [],
				identity: { specialty: null, soulExists: true, memoryExists: true },
			});
		};
		const row = await show(bot, [{ ...linked, usageTotal: 1900 }]);
		const rate = () => row(linked.id)?.querySelector("[data-inspector-item-rate]");
		const total = () => row(linked.id)?.querySelector("[data-inspector-item-tokens]")?.textContent;
		expect(rate()?.classList.contains("hidden")).toBe(false);
		expect(rate()?.textContent).toBe("~37 tok/s");
		expect(total()).toBe("2.2k");
		await act(async () => vi.advanceTimersByTimeAsync(1000));
		expect(rate()?.textContent).toBe("8 tok/s");
		await act(async () => vi.advanceTimersByTimeAsync(1000));
		expect(rate()).toBeNull();
		expect(total()).toBe("2.0k");
	});

	it("draws particles behind a row at work from its own tok/s and token total, and none behind any other row", async () => {
		vi.useFakeTimers();
		useBotsStore.setState({ hostLive: () => true });
		const heavy = item("work-7", 7, { title: "Port the importer" });
		const readings = [
			[
				{ item: linked.id, usageTotal: 21_000 },
				{ item: heavy.id, usageTotal: 7_800_000, tokensPerSecond: 63.2 },
			],
			[
				{ item: linked.id, usageTotal: 1_200_000, tokensPerSecond: 12 },
				{ item: heavy.id, usageTotal: 7_800_000 },
			],
		];
		window.omp.bots.itemsV2 = async (_host, request) => {
			if (request.action !== "botHome") throw new Error("unexpected read");
			return parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [],
				live: readings.shift() ?? [],
				routines: [],
				identity: { specialty: null, soulExists: true, memoryExists: true },
			});
		};
		const row = await show(bot, [linked, heavy, waiting, done]);
		const field = (id: string) => row(id)?.querySelector("[data-particles]");
		const dots = (id: string) => field(id)?.querySelectorAll("[data-particle]").length;
		const period = (id: string) => Number(field(id)?.getAttribute("data-particles-period"));
		// A light item with no output: a few dots on one depth, breathing in place.
		expect(field(linked.id)?.getAttribute("data-particles")).toBe("idle");
		expect(dots(linked.id)).toBe(itemParticleField(undefined, 21_000).count);
		expect(field(linked.id)?.getAttribute("data-particles-layers")).toBe("1");
		// A heavy one streaming: many dots over three depths, drifting at its rate's pace.
		expect(field(heavy.id)?.getAttribute("data-particles")).toBe("flowing");
		expect(dots(heavy.id)).toBeGreaterThan(dots(linked.id) ?? 0);
		expect(field(heavy.id)?.getAttribute("data-particles-layers")).toBe("3");
		expect(period(heavy.id)).toBe(itemParticleField(63.2, 7_800_000).periodMs);
		expect(period(heavy.id)).toBeLessThan(period(linked.id));
		// Decoration only: out of the accessibility tree, and the row's own figures are untouched.
		expect(field(heavy.id)?.getAttribute("aria-hidden")).toBe("true");
		expect(field(heavy.id)?.textContent).toBe("");
		expect(row(heavy.id)?.querySelector("[data-inspector-item-rate]")?.textContent).toBe("63 tok/s");
		expect(row(heavy.id)?.classList.contains("isolate")).toBe(true);
		// The next reading moves both fields: the first starts to flow and fills, the second falls back to breathing.
		const before = dots(linked.id) ?? 0;
		await act(async () => vi.advanceTimersByTimeAsync(1000));
		expect(field(linked.id)?.getAttribute("data-particles")).toBe("flowing");
		expect(dots(linked.id)).toBeGreaterThan(before);
		expect(period(linked.id)).toBe(itemParticleField(12, 1_200_000).periodMs);
		expect(field(heavy.id)?.getAttribute("data-particles")).toBe("idle");
		// Waiting and done rows stay plain.
		expect(row("wait-4")?.querySelector("[data-particles]")).toBeNull();
		expect(globalThis.document.querySelector('[data-inspector-done-item="done-1"] [data-particles]')).toBeNull();
		expect(globalThis.document.querySelectorAll("[data-particles]").length).toBe(2);
	});

	it("shows an idle branch waiting for CI in progress without particles", async () => {
		const owner: Bot = { ...bot, workers: [{ ...runner, state: "idle" }] };
		const row = await show(owner, [{ ...linked, workerPresence: "idle", usageTotal: 2_400_000 }]);
		expect(row(linked.id)?.getAttribute("data-inspector-item-state")).toBe("working");
		expect(row(linked.id)?.textContent).toContain("Worker idle");
		expect(row(linked.id)?.querySelector("[data-particles]")).toBeNull();
	});

	it.each(["its item", "only its folder", "a folder of its checkout"] as const)(
		"draws a cross review in the row of the item it reads, known by %s, and gives the row back when it ends (#762)",
		async by => {
			vi.useFakeTimers();
			const now = Date.parse("2026-12-01T09:00:00Z");
			vi.setSystemTime(now);
			useBotsStore.setState({ hostLive: () => true });
			const built = item("work-755", 755, {
				title: "Stream the journal",
				stage: "review",
				links: [
					{ kind: "session", ref: runner.session },
					...(by === "its item" ? [{ kind: "session" as const, ref: "/s/look.jsonl" }] : []),
				],
				usageTotal: 2_400_000,
			});
			const named = { itemId: built.id, itemNumber: built.number, itemTitle: built.title };
			const builder = { ...runner, worktree: runner.cwd, state: "idle" as const, ...named };
			const activity = {
				tool: "Bash",
				detail: "cargo test -p momo-agent",
				model: "openai/gpt-5.4",
				elapsed: 194_000,
				usageTotal: 142_300,
				tokensPerSecond: 63.2,
			};
			const reviewer = {
				session: "/s/look.jsonl",
				tabId: "t-look",
				title: "Streaming journal cross review",
				cwd: by === "a folder of its checkout" ? `${runner.cwd}/native/momo` : runner.cwd,
				branch: null,
				since: new Date(now - 194_000).toISOString(),
				...(by === "its item" && named),
			};
			let workers: BotWorker[] = [builder, { ...reviewer, state: "working", live: activity }];
			window.omp.bots.itemsV2 = async (_host, request) => {
				if (request.action !== "botHome") throw new Error(`unexpected read ${request.action}`);
				const working = workers.some(worker => worker.state === "working");
				return parseItemsV2Reply(request, {
					protocol: 2,
					bot: bot.id,
					workers,
					// The host reads an item's line only from the sessions it links; its total holds the builder's too.
					live:
						working && by === "its item"
							? [{ item: built.id, session: reviewer.session, ...activity, usageTotal: 2_542_300 }]
							: [],
					routines: [],
					identity: { specialty: null, soulExists: true, memoryExists: true },
				});
			};
			const planned = item("plan-760", 760, { title: "Next", status: "planned" });
			const merge = item("work-900", 900, {
				title: "Another branch",
				stage: "merge",
				links: [{ kind: "session", ref: "/s/other.jsonl" }],
			});
			const other = {
				...runner,
				session: "/s/other.jsonl",
				tabId: "t-other",
				cwd: "/w/other",
				state: "idle" as const,
			};
			workers.push(other);
			const show755 = () => show({ ...bot, workers }, [planned, merge, built]);
			const row = await show755();
			const line = row(built.id);
			const text = (part: string) => line?.querySelector(`[data-inspector-item-${part}]`)?.textContent;

			// One row says it all: no worker row of its own under the planned ones.
			expect(document.querySelector("[data-bot-worker]")).toBeNull();
			expect(line?.getAttribute("data-inspector-item-state")).toBe("reviewing");
			expect(line?.querySelector("[data-item-glyph]")?.getAttribute("data-item-glyph")).toBe("reviewing");
			expect(line?.querySelector("[data-row-hit]")?.getAttribute("aria-description")).toBe("In review");
			expect(line?.querySelector("[data-bot-item-worker-done]")?.textContent).toBe("In review");
			// Every figure is the reviewer's: what it does, runs on, has used, writes now and for how long.
			expect(text("activity")).toBe("Bash · cargo test -p momo-agent");
			expect(line?.querySelector("[data-inspector-item-side] [title]")?.getAttribute("title")).toContain("gpt-5.4");
			expect(text("tokens")).toBe("142.3k");
			expect(text("rate")).toBe("63 tok/s");
			expect(text("elapsed")).toBe("3m 14s");
			expect(line?.querySelector("[data-particles]")).not.toBeNull();
			// Reviewing is a step of the same stage: the row stays among the ones waiting for their merge.
			expect(openItemIds()).toEqual([built.id, merge.id, planned.id]);

			// Its actions reach the reviewer, not the worker that finished.
			await act(async () => {
				line
					?.querySelector('[data-inspector-item-actions] [aria-label="Stop"]')
					?.dispatchEvent(new globalThis.Event("click", { bubbles: true, cancelable: true }));
			});
			expect(command).toHaveBeenCalledWith({ action: "stopWorker", id: bot.id, session: reviewer.session });

			// It ends: the same row waits for its merge again, whether its tab is still open or gone.
			for (const state of ["idle", "closed"] as const) {
				workers = [builder, { ...reviewer, state }, other];
				await act(async () => vi.advanceTimersByTimeAsync(1_000));
				await show755();
				expect(row(built.id)?.getAttribute("data-inspector-item-state")).toBe("review");
				expect(row(built.id)?.querySelector("[data-bot-item-worker-done]")?.textContent).toBe("In review");
				expect(document.querySelector("[data-inspector-item-elapsed], [data-particles]")).toBeNull();
				expect(document.querySelector("[data-bot-worker]")).toBeNull();
				expect(openItemIds()).toEqual([built.id, merge.id, planned.id]);
			}
		},
	);

	it.each(["says whose line it is", "does not"] as const)(
		"shows and stops one session while the worker and its reviewer both work, when the host %s (#762)",
		async host => {
			vi.useFakeTimers();
			const now = Date.parse("2026-12-01T09:00:00Z");
			vi.setSystemTime(now);
			useBotsStore.setState({ hostLive: () => true });
			const built = item("work-755", 755, {
				title: "Stream the journal",
				links: [
					{ kind: "session", ref: runner.session },
					{ kind: "session", ref: "/s/look.jsonl" },
				],
				usageTotal: 2_400_000,
			});
			const reading = {
				tool: "Edit",
				detail: "journal.rs",
				model: "anthropic/claude-opus-5-5",
				elapsed: 65_000,
				usageTotal: 812_000,
				tokensPerSecond: 41,
			};
			const review = {
				tool: "Bash",
				detail: "review-only",
				model: "openai/gpt-5.4",
				elapsed: 194_000,
				usageTotal: 142_300,
				tokensPerSecond: 63.2,
			};
			const named = { itemId: built.id, itemNumber: built.number, itemTitle: built.title };
			const builder: BotWorker = { ...runner, ...named, holdsItem: true, state: "working", live: reading };
			const reviewer: BotWorker = {
				...named,
				session: "/s/look.jsonl",
				tabId: "t-look",
				title: "Cross review",
				cwd: runner.cwd,
				branch: null,
				since: new Date(now - 194_000).toISOString(),
				state: "working",
				live: review,
			};
			let workers = [builder, reviewer];
			window.omp.bots.itemsV2 = async (_host, request) => {
				if (request.action !== "botHome") throw new Error(`unexpected read ${request.action}`);
				return parseItemsV2Reply(request, {
					protocol: 2,
					bot: bot.id,
					workers,
					// The newest link's line, with the sums of both.
					live: [
						{
							item: built.id,
							...(host === "says whose line it is" && { session: reviewer.session }),
							...review,
							usageTotal: 3_354_300,
							tokensPerSecond: 104.2,
						},
					],
					routines: [],
					identity: { specialty: null, soulExists: true, memoryExists: true },
				});
			};
			const row = await show({ ...bot, workers }, [built]);
			const text = (part: string) => row(built.id)?.querySelector(`[data-inspector-item-${part}]`)?.textContent;
			const model = () =>
				row(built.id)?.querySelector("[data-inspector-item-side] [title]")?.getAttribute("title") ?? "";
			const stop = () =>
				act(async () => {
					row(built.id)
						?.querySelector('[data-inspector-item-actions] [aria-label="Stop"]')
						?.dispatchEvent(new globalThis.Event("click", { bubbles: true, cancelable: true }));
				});
			// The item is its worker's: everything the row says is what its Stop ends.
			expect(row(built.id)?.getAttribute("data-inspector-item-state")).toBe("working");
			expect(row(built.id)?.querySelector("[data-bot-item-worker-done]")).toBeNull();
			expect(text("activity")).toBe("Edit · journal.rs");
			expect(model()).toContain("claude-opus-5-5");
			expect(text("elapsed")).toBe("1m 5s");
			expect(text("tokens")).toBe("812.0k");
			expect(text("rate")).toBe("41 tok/s");
			await stop();
			expect(command).toHaveBeenLastCalledWith({ action: "stopWorker", id: bot.id, session: builder.session });

			// The worker rests and the review goes on: now all of it is the reviewer's.
			workers = [{ ...builder, state: "idle", live: undefined }, reviewer];
			await act(async () => vi.advanceTimersByTimeAsync(1_000));
			await show({ ...bot, workers }, [built]);
			expect(row(built.id)?.getAttribute("data-inspector-item-state")).toBe("reviewing");
			expect(text("activity")).toBe("Bash · review-only");
			expect(model()).toContain("gpt-5.4");
			expect(text("tokens")).toBe("142.3k");
			expect(text("rate")).toBe("63 tok/s");
			await stop();
			expect(command).toHaveBeenLastCalledWith({ action: "stopWorker", id: bot.id, session: reviewer.session });
		},
	);

	it("offers no action on a resting worker while another session of its item is the one at work (#762)", async () => {
		useBotsStore.setState({ hostLive: () => true });
		const builder: BotWorker = { ...runner, itemId: linked.id, holdsItem: true, state: "idle" };
		window.omp.bots.itemsV2 = async (_host, request) =>
			parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [builder],
				live: [{ item: linked.id, session: "/s/by-hand.jsonl", tool: "Bash", detail: "cargo test" }],
				routines: [],
				identity: { specialty: null, soulExists: true, memoryExists: true },
			});
		const row = await show({ ...bot, workers: [builder] }, [linked]);
		expect(row(linked.id)?.getAttribute("data-inspector-item-state")).toBe("working");
		expect(row(linked.id)?.querySelector("[data-inspector-item-activity]")?.textContent).toBe("Bash · cargo test");
		expect(row(linked.id)?.querySelector("[data-inspector-item-actions]")).toBeNull();
	});

	it("times a reviewer known by its folder from its own turn, and shows no total before it has one (#762)", async () => {
		vi.useFakeTimers();
		const now = Date.parse("2026-12-01T09:00:00Z");
		vi.setSystemTime(now);
		useBotsStore.setState({ hostLive: () => true });
		const built = { ...linked, usageTotal: 2_400_000 };
		const builder: BotWorker = { ...runner, itemId: built.id, holdsItem: true, state: "idle" };
		const reviewer: BotWorker = {
			session: "/s/look.jsonl",
			tabId: "t-look",
			title: "Cross review",
			cwd: runner.cwd,
			branch: null,
			// Opened an hour ago; its turn runs for three minutes.
			since: new Date(now - 3_600_000).toISOString(),
			state: "working",
			live: { tool: "Read", detail: "journal.rs", elapsed: 194_000 },
		};
		window.omp.bots.itemsV2 = async (_host, request) =>
			parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [builder, { ...reviewer, live: { ...reviewer.live, elapsed: 194_000 + Date.now() - now } }],
				live: [],
				routines: [],
				identity: { specialty: null, soulExists: true, memoryExists: true },
			});
		const row = await show({ ...bot, workers: [builder, reviewer] }, [built]);
		const text = (part: string) => row(built.id)?.querySelector(`[data-inspector-item-${part}]`)?.textContent;
		expect(row(built.id)?.getAttribute("data-inspector-item-state")).toBe("reviewing");
		expect(text("elapsed")).toBe("3m 14s");
		expect(text("tokens")).toBeUndefined();
		await act(async () => vi.advanceTimersByTimeAsync(3_000));
		expect(text("elapsed")).toBe("3m 17s");
	});

	it("draws a session of another computer in its own row, whatever path it shares with the item's worker (#762)", async () => {
		const builder: BotWorker = { ...runner, itemId: linked.id, holdsItem: true, state: "idle" };
		const twin: BotWorker = {
			...runner,
			device: "mini",
			tabId: "t-twin",
			title: "Unrelated",
			cwd: "/elsewhere",
			branch: null,
			state: "working",
		};
		const row = await show({ ...bot, workers: [builder, twin] }, [linked]);
		expect(row(linked.id)?.getAttribute("data-inspector-item-state")).toBe("working");
		expect([...document.querySelectorAll("[data-bot-worker] span.font-medium")].map(e => e.textContent)).toEqual([
			"Unrelated",
		]);
		// Its Stop names the tab: the path alone would be the worker's here.
		await act(async () => {
			document
				.querySelector('[data-bot-worker] [aria-label="Stop"]')
				?.dispatchEvent(new globalThis.Event("click", { bubbles: true, cancelable: true }));
		});
		expect(command).toHaveBeenCalledWith({ action: "stopWorker", id: bot.id, session: "t-twin" });
		const openTab = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("t-opened");
		await act(async () => {
			document
				.querySelector('[data-bot-worker] button[aria-label="Open"]')
				?.dispatchEvent(new globalThis.Event("click", { bubbles: true, cancelable: true }));
		});
		expect(openTab.mock.calls.map(([tab]) => tab)).toEqual([
			expect.objectContaining({ sessionPath: twin.session, device: "mini" }),
		]);
		openTab.mockRestore();
	});

	it("cuts a long title before its number, and keeps the row with the worker that holds the item (#762)", async () => {
		const built = item("work-755", 755, {
			title: "Stream the journal",
			links: [
				{ kind: "session", ref: runner.session },
				{ kind: "session", ref: "/s/look.jsonl" },
			],
		});
		const builder = { ...runner, state: "idle" as const, holdsItem: true as const, itemId: built.id };
		// A review somebody opened on a branch of its own, finished and still open.
		const branched = {
			...runner,
			session: "/s/look.jsonl",
			tabId: "t-look",
			cwd: "/w/look",
			branch: "momo/agent/agent-look",
			state: "idle" as const,
			itemId: built.id,
		};
		const workers: BotWorker[] = [builder, branched];
		window.omp.bots.itemsV2 = async (_host, request) =>
			parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers,
				live: [],
				routines: [],
				identity: { specialty: null, soulExists: true, memoryExists: true },
			});
		const planned = item("plan-760", 760, { title: "Next", status: "planned" });
		const row = await show({ ...bot, workers }, [built, planned]);
		for (const entry of [row(built.id), row(planned.id)]) {
			const [number, title] = [...(entry?.querySelectorAll("[data-inspector-item-name] > span") ?? [])];
			expect(number?.textContent).toMatch(/^#7(55|60)$/);
			expect(number?.className.split(" ")).toContain("shrink-0");
			expect(title?.className.split(" ")).toEqual(expect.arrayContaining(["min-w-0", "truncate"]));
		}
		// The reservation came through the host's reply: the row acts on the worker that holds the item.
		const openTab = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("t-opened");
		await act(async () => {
			row(built.id)
				?.querySelector('[data-inspector-item-actions] button[aria-label="Open"]')
				?.dispatchEvent(new globalThis.Event("click", { bubbles: true, cancelable: true }));
		});
		expect(openTab.mock.calls.map(([tab]) => tab?.sessionPath)).toEqual([builder.session]);
		openTab.mockRestore();
	});

	it("keeps the item's own worker first while it works, and lists a session in a checkout no open item names", async () => {
		const guest = (over: Partial<BotWorker>): BotWorker => ({
			session: "/s/look.jsonl",
			title: "Cross review",
			cwd: runner.cwd,
			branch: null,
			since: AT,
			state: "working",
			...over,
		});
		const row = await show({ ...bot, workers: [{ ...runner, state: "working" }, guest({})] }, [linked]);
		expect(row(linked.id)?.getAttribute("data-inspector-item-state")).toBe("working");
		expect(document.querySelector("[data-bot-worker]")).toBeNull();

		// A neighbour whose name only starts the same, and a checkout whose item closed, keep their own row.
		for (const [items, cwd] of [
			[[linked], `${runner.cwd}-2`],
			[[{ ...linked, status: "done" as const, closedAt: AT }], runner.cwd],
		] as const) {
			await show({ ...bot, workers: [{ ...runner, state: "idle" }, guest({ cwd })] }, [...items]);
			expect(
				[...document.querySelectorAll("[data-bot-worker] span.font-medium")].map(title => title.textContent),
			).toEqual(["Cross review"]);
		}
	});

	it("hides zero readings and drops a stale rate while keeping the total during a retry", async () => {
		vi.useFakeTimers();
		useBotsStore.setState({ hostLive: () => true });
		const readings = [
			{ usageTotal: 0, tokensPerSecond: 0 },
			{ usageTotal: 2180, tokensPerSecond: 36.7, estimatedRate: true },
		];
		window.omp.bots.itemsV2 = async (_host, request) => {
			if (request.action !== "itemsLive") throw new Error("botHome unavailable");
			const reading = readings.shift();
			if (!reading) throw new Error("link lost");
			return parseItemsV2Reply(request, { protocol: 2, live: [{ item: linked.id, ...reading }] });
		};
		const row = await show(bot, [linked]);
		const rate = () => row(linked.id)?.querySelector("[data-inspector-item-rate]")?.textContent;
		const total = () => row(linked.id)?.querySelector("[data-inspector-item-tokens]")?.textContent;
		expect(rate()).toBeUndefined();
		expect(total()).toBeUndefined();
		await act(async () => vi.advanceTimersByTimeAsync(1000));
		expect(rate()).toBe("~37 tok/s");
		expect(total()).toBe("2.2k");
		await act(async () => vi.advanceTimersByTimeAsync(1000));
		expect(rate()).toBeUndefined();
		expect(total()).toBe("2.2k");
	});

	it("renders the exact same unified Items, Routines and Identity on local and remote hosts and routes remote Open and Stop cleanly (#140, #158)", async () => {
		useBotsStore.setState({ hostLive: () => true });
		const hostWorkers = [
			{
				session: "/s/done.jsonl",
				title: "Raw prompt",
				cwd: "/w/done",
				branch: "momo/agent/agent-done",
				worktree: "/w/done",
				since: AT,
				state: "idle" as const,
				itemId: "done-work",
				itemNumber: 7,
				itemTitle: "Finish release notes",
			},
			{
				session: "/s/run.jsonl",
				title: "Raw running prompt",
				cwd: "/w/run",
				branch: "momo/agent/agent-run",
				worktree: "/w/run",
				since: AT,
				state: "working" as const,
				tabId: "host-tab-99",
				itemId: linked.id,
				itemNumber: linked.number,
				itemTitle: linked.title,
				live: {
					tool: "Bash",
					detail: "cargo test",
					model: "anthropic/claude-opus-5-5",
					progress: "2/3",
					elapsed: 90_000,
				},
			},
		];
		const homeReply = {
			protocol: 2 as const,
			bot: bot.id,
			workers: hostWorkers,
			live: [
				{
					item: linked.id,
					session: "/s/run.jsonl",
					tool: "Bash",
					detail: "cargo test",
					model: "anthropic/claude-opus-5-5",
					progress: "2/3",
					elapsed: 90_000,
				},
			],
			routines: [
				{
					id: "look-1",
					name: "Weekly report",
					state: "scheduled" as const,
					next: "2026-12-08T09:00:00Z",
				},
			],
			identity: { specialty: "Keeps builds green", soulExists: true, memoryExists: true },
		};
		window.omp.bots.itemsV2 = async (_host, request) => {
			if (request.action === "botHome") return parseItemsV2Reply(request, homeReply);
			throw new Error(`unexpected ${request.action}`);
		};

		const capture = async (device?: string) => {
			await show({ ...bot, device, workers: hostWorkers }, [{ ...linked, device }]);
			const doc = globalThis.document;
			return {
				sections: [...doc.querySelectorAll("[data-inspector-bot] > [data-panel-section]")].map(s =>
					s.getAttribute("data-panel-section"),
				),
				workerStates: [...doc.querySelectorAll("[data-bot-worker]")].map(r => r.getAttribute("data-bot-worker")),
				workerTitles: [...doc.querySelectorAll("[data-bot-worker]")].map(
					r => r.querySelector("span.font-medium")?.textContent,
				),
				workerSubs: [...doc.querySelectorAll("[data-bot-worker-sub]")].map(s => s.textContent),
				itemActivity: doc.querySelector(`[data-inspector-open-item="${linked.id}"] [data-inspector-item-activity]`)
					?.textContent,
				itemSide: doc.querySelector(`[data-inspector-open-item="${linked.id}"] [data-inspector-item-side]`)
					?.textContent,
				routines: [...doc.querySelectorAll("[data-bot-automation] [data-list-row-title]")].map(
					el => el.textContent,
				),
			};
		};

		const localView = await capture(undefined);
		await act(async () => root.unmount());
		root = createRoot(globalThis.document.body);
		const remoteView = await capture("paired-host");

		// Local and remote render the exact same unified sections (no duplicate Workers section), items, live activity and routines.
		expect(remoteView.sections).toEqual(["items", "routines", "identity"]);
		expect(remoteView).toEqual(localView);
		// Linked running worker lives solely in its item row; only the unlinked finished worker appears as a worker row.
		expect(remoteView.workerStates).toEqual(["idle"]);
		expect(remoteView.workerTitles).toEqual(["#7 Finish release notes"]);
		expect(remoteView.workerSubs).toEqual(["Idle · agent-done"]);
		expect(remoteView.itemActivity).toBe("Bash · cargo test");
		expect(remoteView.itemSide).toBe("2/3");
		expect(remoteView.routines).toEqual(["Weekly report"]);

		// Remote Open (↗) on the linked item row opens the worker session on the paired host instead of switching to a local tab id.
		const openSpy = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("remote-view-1");
		const switchSpy = vi.spyOn(useTabsStore.getState(), "switchTab").mockResolvedValue();
		try {
			await click(`[data-inspector-open-item="${linked.id}"] button[aria-label="Open"]`);
			expect(switchSpy).not.toHaveBeenCalled();
			expect(openSpy).toHaveBeenCalledWith({
				cwd: "/w/run",
				sessionPath: "/s/run.jsonl",
				kind: "agent",
				device: "paired-host",
			});
		} finally {
			openSpy.mockRestore();
			switchSpy.mockRestore();
		}

		// Remote Stop (■) on the linked item row routes through the single host-authoritative `stopWorker` command.
		await click(`[data-inspector-open-item="${linked.id}"] button[aria-label="Stop"]`);
		expect(command).toHaveBeenCalledWith({
			action: "stopWorker",
			id: bot.id,
			session: "/s/run.jsonl",
			device: "paired-host",
		});
	});

	it.each([undefined, "paired-host"])(
		"shows live thinking phase and model instead of In progress fallback when a running worker has no active tool yet (%s)",
		async device => {
			useBotsStore.setState({ hostLive: () => true });
			const thinkingWorker = {
				...runner,
				state: "working" as const,
				itemId: linked.id,
				itemNumber: linked.number,
				itemTitle: linked.title,
				live: {
					phase: "thinking",
					model: "anthropic/claude-opus-5-5",
					elapsed: 12_000,
				},
			};
			window.omp.bots.itemsV2 = async (_host, request) => {
				if (request.action !== "botHome") throw new Error(`unexpected ${request.action}`);
				return parseItemsV2Reply(request, {
					protocol: 2,
					bot: bot.id,
					workers: [thinkingWorker],
					live: [
						{
							item: linked.id,
							session: runner.session,
							phase: "thinking",
							model: "anthropic/claude-opus-5-5",
							elapsed: 12_000,
						},
					],
					routines: [],
					identity: { specialty: null, soulExists: true, memoryExists: false },
				});
			};
			const row = await show({ ...bot, device, workers: [thinkingWorker] }, [{ ...linked, device }]);
			const expectedModel = "Opus 5.5";
			expect(row(linked.id)?.querySelector("[data-inspector-item-activity]")?.textContent).toBe("Thinking…");
			expect(row(linked.id)?.querySelector("[data-inspector-item-side]")?.textContent).toBe(expectedModel);
			expect(globalThis.document.querySelector('[data-panel-section="workers"]')).toBeNull();
			expect(globalThis.document.querySelectorAll("[data-bot-worker]")).toHaveLength(0);
		},
	);

	it("shortens repeated ../ and home prefixes in tool activity and labels the section 할일목록 in Korean (#158)", async () => {
		useBotsStore.setState({ hostLive: () => true });
		const longPathWorker = {
			...runner,
			state: "working" as const,
			itemId: linked.id,
			itemNumber: linked.number,
			itemTitle: linked.title,
			live: {
				tool: "File ../../../../../../Users/devuser/momo/workspaces/momo/agent-7bd3cf64/src/renderer/components/bots/BotInspectorHome.tsx",
				model: "anthropic/claude-opus-5-5",
				elapsed: 45_000,
			},
		};
		window.omp.bots.itemsV2 = async (_host, request) => {
			if (request.action !== "botHome") throw new Error(`unexpected ${request.action}`);
			return parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [longPathWorker],
				live: [
					{
						item: linked.id,
						session: runner.session,
						tool: longPathWorker.live.tool,
						model: longPathWorker.live.model,
						elapsed: longPathWorker.live.elapsed,
					},
				],
				routines: [],
				identity: { specialty: null, soulExists: true, memoryExists: true },
			});
		};
		await loadLocale("ko");
		setLanguageOverride("ko");
		try {
			useBotsStore.setState({ state: { bots: [{ ...bot, workers: [longPathWorker] }], items: [linked] } });
			await act(async () =>
				root.render(
					<I18nProvider>
						<BotInspectorHome bot={{ ...bot, workers: [longPathWorker] }} />
					</I18nProvider>,
				),
			);
			const doc = globalThis.document;
			expect(doc.querySelector('[data-panel-section="items"]')?.getAttribute("aria-label")).toBe("할일목록");
			expect(doc.querySelector('[data-panel-section="workers"]')).toBeNull();
			expect(
				doc.querySelector(`[data-inspector-open-item="${linked.id}"] [data-inspector-item-activity]`)?.textContent,
			).toBe("File · bots/BotInspectorHome.tsx");
		} finally {
			await act(async () => setLanguageOverride(null));
		}
	});

	it("groups running workers, other work in progress, review, waiting, planned, then done items by descending number (#323, #899)", async () => {
		const stamp = (minute: number) => new Date(Date.parse(AT) + minute * 60_000).toISOString();
		const session = (id: string) => `/s/${id}.jsonl`;
		const work = (id: string, number: number, status: Item["status"] = "working") =>
			item(id, number, { title: id, status, links: [{ kind: "session", ref: session(id) }] });
		const worker = (id: string, state: "working" | "idle", branch: string | null = null) => ({
			...runner,
			session: session(id),
			tabId: `t-${id}`,
			branch,
			state,
		});
		const closed = (id: string, number: number, minute: number) =>
			item(id, number, { title: id, status: "done", closedAt: stamp(minute), updatedAt: stamp(minute) });
		// The owner's list (#323): #316 and #319 wait for their merge between #311, #318 and #320 at work.
		const items = [
			closed("done-309", 309, 1),
			work("run-320", 320),
			item("plan-322", 322, { status: "planned" }),
			{ ...work("review-319", 319), stage: "review" as const },
			closed("done-315", 315, 3),
			work("run-311", 311),
			item("lead-317", 317, { status: "working" }),
			item("wait-321", 321, { status: "waiting" }),
			{ ...work("review-316", 316), stage: "review" as const },
			closed("done-314", 314, 2),
			// Its worker stopped without a branch: nothing to merge, so it reads with the ones no worker is at.
			work("idle-312", 312),
			work("run-318", 318),
			// A linked worker does not change a planned item's status.
			work("run-313", 313, "planned"),
			closed("done-310", 310, 3),
		];
		const owner: Bot = {
			...bot,
			workers: [
				worker("run-320", "working", "momo/agent/agent-320"),
				worker("review-319", "idle", "momo/agent/agent-319"),
				worker("run-311", "working", "momo/agent/agent-311"),
				worker("review-316", "idle", "momo/agent/agent-316"),
				worker("idle-312", "idle"),
				worker("run-318", "working", "momo/agent/agent-318"),
				worker("run-313", "working"),
			],
		};
		await show(owner, items);
		const rows = [...globalThis.document.querySelectorAll("[data-inspector-open-item], [data-inspector-done-item]")];
		expect(
			rows.map(row => row.getAttribute("data-inspector-open-item") ?? row.getAttribute("data-inspector-done-item")),
		).toEqual([
			"run-311",
			"run-318",
			"run-320",
			"idle-312",
			"lead-317",
			"review-316",
			"review-319",
			"wait-321",
			"run-313",
			"plan-322",
			// #314 closed before #310 but has a higher number.
			"done-315",
			"done-314",
			"done-310",
		]);
		expect(rows.slice(5, 7).map(row => row.getAttribute("data-inspector-item-state"))).toEqual(["review", "review"]);
		// When review is requested, the row moves into the review group in number order.
		await show(
			{
				...owner,
				workers: owner.workers?.map(entry =>
					entry.session === session("run-318") ? { ...entry, state: "idle" as const } : entry,
				),
			},
			items.map(entry => (entry.id === "run-318" ? { ...entry, stage: "review" } : entry)),
		);
		expect(openItemIds()).toEqual([
			"run-311",
			"run-320",
			"idle-312",
			"lead-317",
			"review-316",
			"run-318",
			"review-319",
			"wait-321",
			"run-313",
			"plan-322",
		]);
	});

	it("does not use a session's age as its item's clock when the host omits elapsed time", async () => {
		const row = await show({ ...bot, workers: [{ ...runner, state: "working" }] }, [linked]);
		expect(row(linked.id)?.querySelector("[data-inspector-item-elapsed]")).toBeNull();
		expect(row(linked.id)?.querySelector("[data-inspector-item-actions]")).not.toBeNull();
	});

	it("says In progress without a clock or worker action while no worker is linked", async () => {
		const row = await show(bot, [working]);
		const line = row("work-2");
		expect(line?.querySelector("[data-inspector-item-elapsed]")).toBeNull();
		expect(line?.querySelector("[data-inspector-item-activity]")?.textContent).toBe("In progress");
		expect(line?.querySelector("[data-inspector-item-side]")).toBeNull();
		expect(line?.querySelector("[data-inspector-item-actions]")).toBeNull();
		expect(line?.textContent).toBe("#2 Tidy the changelogIn progress");
	});

	it.each([
		{ device: undefined, sheet: false },
		{ device: "paired-host", sheet: false },
		{ device: undefined, sheet: true },
	])(
		"keeps a branchless worker in progress after a done report until review is explicitly requested (%o)",
		async ({ device, sheet }) => {
			const owner: Bot = { ...bot, device, workers: [{ ...runner, branch: null, state: "idle" }] };
			const idle = { ...linked, links: [{ kind: "session", ref: runner.session, state: "done" }] } satisfies Item;
			const inProgress = item("in-progress", 9, {});
			const row = await show(
				owner,
				[idle, inProgress, waiting, asking].map(it => ({ ...it, device })),
				sheet,
			);
			if (sheet) await click('[data-panel-section="items"] [data-row-hit]');
			const activity = () => row(idle.id)?.querySelector("[data-inspector-item-activity]")?.textContent;
			expect(activity()).toBe("Idle");
			expect(openItemIds()).toEqual([idle.id, inProgress.id, waiting.id]);
			const reported: Item = {
				...idle,
				events: [{ id: 1, at: AT, actor: "bot", kind: "worker", state: "done", link: runner.session }],
			};
			const feed = projectLegacyItemsV2(
				{ protocol: 2, action: "itemsFeed" },
				{ version: "fixture.2", state: { bots: [bot], items: [reported, inProgress, waiting, asking] } },
			);
			if (feed.kind !== "seed") throw new Error("expected an item feed seed");
			await act(async () =>
				useBotsStore.setState({ state: { bots: [owner], items: feed.open.map(it => ({ ...it, device })) } }),
			);
			expect(openItemIds()).toEqual([idle.id, inProgress.id, waiting.id]);
			expect(row(idle.id)?.getAttribute("data-inspector-item-state")).toBe("working");
			expect(activity()).toBe("Idle");
			expect(row(idle.id)?.querySelector("[data-bot-item-worker-done]")).toBeNull();
			expect(row(idle.id)?.querySelector('[data-item-glyph="working"]')).not.toBeNull();
			expect(row(idle.id)?.querySelector("[data-inspector-item-elapsed], [data-particles]")).toBeNull();
			expect(row(waiting.id)?.textContent).toContain("Waiting");
			expect(document.querySelector(`[data-inspector-needs-you="${asking.id}"]`)).not.toBeNull();
		},
	);

	it.each([false, true])("keeps review status and tokens without a Merge button (sheet=%s)", async sheet => {
		const owner: Bot = { ...bot, workers: [{ ...runner, state: "idle" }] };
		const row = await show(owner, [{ ...linked, stage: "review", usageTotal: 18_400 }], sheet);
		if (sheet) await click('[data-panel-section="items"] [data-row-hit]');
		const line = row("work-2");
		expect(line?.getAttribute("data-inspector-item-state")).toBe("review");
		expect(line?.querySelector("[data-inspector-item-activity] [data-bot-item-worker-done]")?.textContent).toBe(
			"In review",
		);
		expect(line?.querySelector('[data-item-glyph="review"]')).not.toBeNull();
		expect(line?.querySelector("[data-row-hit]")?.getAttribute("aria-description")).toBe("In review");
		expect(line?.querySelector("[data-inspector-item-tokens]")?.textContent).toBe("18.4k");
		expect(line?.querySelector("[data-inspector-item-elapsed]")).toBeNull();
		const buttons = [...(line?.querySelectorAll("button") ?? [])].map(
			button => button.getAttribute("aria-label") ?? button.textContent,
		);
		expect(buttons).toEqual(sheet ? ["#2 Tidy the changelog"] : ["#2 Tidy the changelog", "Open"]);
	});

	it("keeps running worker actions out of the phone sheet", async () => {
		await show({ ...bot, workers: [{ ...runner, state: "working" }] }, [linked], true);
		await click('[data-panel-section="items"] [data-row-hit]');
		const folded = globalThis.document.querySelector('[data-inspector-open-item="work-2"]');
		expect(folded?.querySelector("[data-inspector-item-activity]")).not.toBeNull();
		expect(folded?.querySelector("[data-inspector-item-actions]")).toBeNull();
	});
});

describe("the panel beside a bot chat", () => {
	beforeAll(() => Promise.all([preloadPanelViews(), loadSidebar()]));

	async function mountPanel(touch?: "phone" | "tablet-portrait") {
		if (touch) {
			vi.stubGlobal("location", { search: `?shell=${touch}&input=touch` });
			vi.stubGlobal("history", { pushState: vi.fn(), back: vi.fn() });
			resetShellModeForTests();
		}
		useUiStore.setState({ panelVisible: true, panelTab: "bot-home" });
		await act(async () =>
			root.render(
				<I18nProvider>
					<PanelContainer />
				</I18nProvider>,
			),
		);
		const group = document.querySelector('[data-bot-workspace-views][role="group"]')!;
		expect(group.getAttribute("aria-label")).toBe("Session tools");
		const tools = [...group.querySelectorAll("[data-inspector-tab]")];
		expect(tools.map(tool => tool.getAttribute("data-inspector-tab"))).toEqual([
			"work",
			"files",
			"agents",
			"diff",
			"checks",
			"terminal",
			"preview",
		]);
	}

	function expectTouchBounds() {
		// Linkedom has no layout. Pin the reach of mobile.css ::after on both sides of the header.
		// Close has 30 px inside its border + 6 px = the 36 px header. Preview reaches 3 px into 8 px of padding.
		expect(document.querySelector("[data-panel-close]")?.className).toContain("[--hit-gap-y:6px]!");
		expect(document.querySelector("[data-bot-workspace-views]")?.className).toContain("pt-2");
		const preview = document.querySelector('[data-inspector-tab="preview"]');
		expect(preview?.className).toContain("[--hit-gap-y:8px]!");
		expect(preview?.className).toContain("[--hit-gap-x:2px]!");
	}

	it("shows only Items and Settings beside a bot chat, with the question count on Items (#1096)", async () => {
		await mountPanel();
		const doc = globalThis.document;
		const tabs = () => [...doc.querySelectorAll("[data-bot-views] [data-tab-id]")];
		const chosen = () => tabs().find(tab => tab.getAttribute("aria-selected") === "true");
		expect(tabs().map(tab => tab.getAttribute("data-tab-id"))).toEqual(["items", "settings"]);
		expect(tabs().map(tab => tab.textContent)).toEqual(["Items1", "Settings"]);
		expect(chosen()?.getAttribute("data-tab-id")).toBe("items");
		// The workspace tools have their own row, leaving both tabs and close together.
		expect(doc.querySelector("[data-panel-views]")).toBeNull();
		expect(doc.querySelectorAll(".omp-panel-topbar button")).toHaveLength(3);
		expect(doc.querySelector("[data-inspector-bot]")).not.toBeNull();

		await click('[data-bot-views] [data-tab-id="settings"]');
		expect(useUiStore.getState().panelTab).toBe("bot-settings");
		expect(chosen()?.getAttribute("data-tab-id")).toBe("settings");
		expect(
			doc.querySelector(`[data-inspector-bot-view="bot-settings"] [data-bot-settings="${bot.id}"]`),
		).not.toBeNull();
		// The page it would have left for stays closed.
		expect(useUiStore.getState().destination).toBe("session");

		await click('[data-inspector-tab="terminal"]');
		expect(chosen()).toBeUndefined();
		expect(doc.querySelector('[data-inspector-tab="terminal"]')?.getAttribute("aria-pressed")).toBe("true");
		await click('[data-bot-views] [data-tab-id="items"]');
		expect(chosen()?.getAttribute("data-tab-id")).toBe("items");
		expect(doc.querySelector('[data-bot-workspace-views] [aria-pressed="true"]')).toBeNull();
	});

	it("returns from the session tools to each bot tab in the phone sheet (#597)", async () => {
		await mountPanel("phone");
		expectTouchBounds();
		const bar = document.querySelector("[data-panel-tabbar]")!;
		expect(bar.getAttribute("aria-label")).toBe("Primary views");
		expect([...bar.querySelectorAll("button")].map(tab => tab.textContent)).toEqual(["Items", "Settings"]);
		for (const [view, target] of [
			["bot-settings", "[data-bot-settings]"],
			["bot-home", "[data-inspector-bot]"],
		]) {
			await click('[data-inspector-tab="terminal"]');
			expect(document.querySelector("[data-panel-title]")?.textContent).toBe("Terminal");
			expect(bar.querySelector("[aria-current]")).toBeNull();
			const tab = `[data-panel-tabbar] [data-inspector-tab="${view}"]`;
			await click(tab);
			expect(document.querySelector(tab)?.getAttribute("aria-current")).toBe("page");
			expect(document.querySelector(target)).not.toBeNull();
			expect(document.querySelector('[data-bot-workspace-views] [aria-pressed="true"]')).toBeNull();
			expect(useUiStore.getState()).toMatchObject({ panelTab: view, destination: "session" });
		}
	});

	it("keeps the paired tablet's bot when switching between tools and Items (#597)", async () => {
		// Both computers have the same chat path. The panel must follow the active tab's host.
		const paired = { ...bot, device: "paired-host", id: "remote-maple" };
		useBotsStore.setState({ state: { bots: [bot, paired], items: [] }, hostLive: () => true });
		useTabsStore.setState({ tabs: [{ ...botTab, device: paired.device }] });
		await mountPanel("tablet-portrait");
		expectTouchBounds();
		expect([...document.querySelectorAll("[data-bot-views] [data-tab-id]")].map(tab => tab.textContent)).toEqual([
			"Items",
			"Settings",
		]);
		const home = () => document.querySelector("[data-inspector-bot]")?.getAttribute("data-inspector-bot");
		expect(home()).toBe(paired.id);
		await click('[data-inspector-tab="terminal"]');
		expect(useUiStore.getState().panelTab).toBe("terminal");
		await click('[data-bot-views] [data-tab-id="items"]');
		expect(home()).toBe(paired.id);
	});

	it("opens Settings on the file an Identity row asked for", async () => {
		const file = vi.fn(async () => ({ exists: true, content: "# Maple", mtimeMs: 1, topics: [], history: [] }));
		Reflect.set(Reflect.get(globalThis.window, "omp").bots, "file", file);
		await mountPanel();
		await click('[data-bot-identity="soul"] button');
		expect(file).toHaveBeenCalledWith({ id: bot.id, device: null, file: "SOUL.md" });
		expect(useUiStore.getState().panelTab).toBe("bot-settings");
		expect(globalThis.document.querySelector("[data-inspector-bot-view] [data-bot-file]")).not.toBeNull();
	});
});

describe("the panel toggle and an item opened from the chat", () => {
	it("counts the bot chat's questions on the closed panel's toggle, and an item chip opens the panel on that item", async () => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<Shell />
				</I18nProvider>,
			),
		);
		const doc = globalThis.document;
		// The bot chat's choice starts on the bot's Home; a person closed the panel.
		expect(useUiStore.getState().panelTab).toBe("bot-home");
		await act(async () => useUiStore.setState({ panelVisible: false }));
		expect(doc.querySelector("[data-panel-needs-you]")?.textContent).toBe("1");
		expect(doc.querySelector('[data-tour="panel"]')?.getAttribute("aria-label")).toContain("1");

		await act(async () => showBotItemInPanel(bot, "ask-3"));
		expect(useUiStore.getState()).toMatchObject({ panelVisible: true, panelTab: "bot-home" });
		expect(useItemsUi.getState().open[panelItemsOwner(bot)]).toBe(itemPlace(bot.id, undefined, "ask-3"));
		expect(doc.querySelector("[data-panel-needs-you]")).toBeNull();
	});

	it("opens the panel on the item once its bot chat shows, leaving the chat it came from as it was", async () => {
		useTabsStore.setState({ activeTabId: plainTab.id });
		await act(async () =>
			root.render(
				<I18nProvider>
					<Shell />
				</I18nProvider>,
			),
		);
		await act(async () => useUiStore.setState({ panelVisible: false, panelTab: "files" }));
		expect(globalThis.document.querySelector("[data-panel-needs-you]")).toBeNull();

		// Asked for from another chat (the question inbox): nothing moves until the bot's chat is the one shown.
		await act(async () => showBotItemInPanel(bot, "ask-3"));
		expect(useUiStore.getState()).toMatchObject({ panelVisible: false, panelTab: "files" });

		await act(async () => useTabsStore.setState({ activeTabId: botTab.id }));
		expect(useUiStore.getState()).toMatchObject({ panelVisible: true, panelTab: "bot-home" });

		// Back in the plain chat its own closed Files panel is restored.
		await act(async () => useTabsStore.setState({ activeTabId: plainTab.id }));
		expect(useUiStore.getState()).toMatchObject({ panelVisible: false, panelTab: "files" });
	});
});

describe("the bot chat's item chip", () => {
	it("draws the bot's ask as one line naming the item, and its chip opens that item in the side panel", async () => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<Shell />
					<TabRuntimeProvider tabId={botTab.id}>
						<BotToolCard
							args={{ action: "set", item: "#3", ask: "When should the release go out?", options: ["Today"] }}
							failed={false}
							kind="itemNotes"
							result={{
								content: [
									{
										type: "text",
										text: "Item #3 [needs_you] Pick the release window — asks: When should the release go out? (Today) [question 31]",
									},
								],
							}}
							toolName="momo_item"
						/>
					</TabRuntimeProvider>
				</I18nProvider>,
			),
		);
		await act(async () => useUiStore.setState({ panelVisible: false }));
		const doc = globalThis.document;
		const row = doc.querySelector('[data-bot-card="itemNotes"]');
		expect(row?.textContent).toContain("Asked you on");
		expect(row?.textContent).toContain("#3 Pick the release window");
		expect(row?.textContent).not.toContain("asks:");
		await act(async () => vi.dynamicImportSettled());
		await click('[data-bot-card-item="3"] [data-a2ui-action]');
		expect(useUiStore.getState()).toMatchObject({ panelVisible: true, panelTab: "bot-home" });
		expect(useItemsUi.getState().open[panelItemsOwner(bot)]).toBe(itemPlace(bot.id, undefined, "ask-3"));
	});

	it.each([
		["local", undefined],
		["paired remote", "mac-studio"],
	] as const)(
		"shows running background tasks from botHome (%s) with spinner and elapsed time, and hides the section when empty",
		async (_where, device) => {
			vi.useFakeTimers();
			vi.setSystemTime(new Date("2026-12-08T06:00:00Z"));
			const now = Date.now();
			let tasks = [
				{ id: "job:bot1:push", title: "git push origin dev", kind: "terminal" as const, startedAtMs: now - 45_000 },
				{ id: "schedule:gh", title: "GitHub Actions 감시", kind: "schedule" as const, startedAtMs: now - 130_000 },
			];
			window.omp.bots.itemsV2 = async (host, request) => {
				expect(host).toBe(device ?? null);
				if (request.action !== "botHome") throw new Error(`unexpected ${request.action}`);
				return parseItemsV2Reply(request, {
					protocol: 2,
					bot: bot.id,
					workers: [],
					live: [],
					routines: [],
					backgroundTasks: tasks,
					identity: { specialty: "Ships releases", soulExists: true, memoryExists: true },
				});
			};
			await act(async () => {
				useItemsUi.setState({ open: {} });
				useBotsStore.setState({
					state: { bots: [{ ...bot, device }], items: [] },
					hostLive: () => true,
				});
				root.render(
					<I18nProvider>
						<BotInspectorHome bot={{ ...bot, device }} />
					</I18nProvider>,
				);
			});
			await act(async () => vi.advanceTimersByTimeAsync(0));
			const section = document.querySelector('[data-panel-section="background"]');
			expect(section).not.toBeNull();
			expect(section?.textContent).toContain("Background");
			expect(section?.textContent).toContain("2");
			const rows = [...document.querySelectorAll("[data-inspector-background-task]")];
			expect(rows).toHaveLength(2);
			expect(rows[0].textContent).toContain("git push origin dev");
			expect(rows[0].querySelector("[data-inspector-background-elapsed]")?.textContent).toBe("45s");
			expect(rows[0].getAttribute("data-inspector-background-kind")).toBe("terminal");
			expect(rows[1].textContent).toContain("GitHub Actions 감시");
			expect(rows[1].querySelector("[data-inspector-background-elapsed]")?.textContent).toBe("2m 10s");
			expect(rows[1].getAttribute("data-inspector-background-kind")).toBe("schedule");

			// Once background tasks finish, the next poll hides the entire section.
			tasks = [];
			await act(async () => vi.advanceTimersByTimeAsync(2_500));
			expect(document.querySelector('[data-panel-section="background"]')).toBeNull();
			vi.useRealTimers();
		},
	);
});

/** The page tab on screen, as the main area draws it. */
function ShownPageTab() {
	const id = useShownPageTab();
	const tab = usePageTabs(s => s.tabs.find(known => known.id === id));
	return tab ? <PageTabView tab={tab} /> : null;
}
const shownView = () => usePageTabs.getState().tabs.find(tab => tab.id === useUiStore.getState().pageTab)?.view;

it("reads live models once for both lists on the board and keeps idle, approved and starting workers distinct", async () => {
	const workers: BotWorker[] = ["fast", "standard", "starting", "approved"].map((title, i) => ({
		session: `/s/${title}`,
		title,
		cwd: `/w/${title}`,
		branch: title,
		since: AT,
		itemId: title,
		itemNumber: i + 1,
		itemTitle: title,
		state: i === 3 ? "idle" : "working",
		...(i === 2 && { startup: "starting" as const }),
	}));
	const owner = { ...bot, workers };
	const items = workers.map(({ session, title }, i) =>
		item(title, i + 1, {
			title,
			links: [{ kind: "session", ref: session }],
			...(i === 3 && { reviewPassed: true as const }),
		}),
	);
	useBotsStore.setState({ hostLive: () => true, state: { bots: [owner], items } });
	let reads = 0;
	window.omp.bots.itemsV2 = async (_host, request) => {
		if (request.action !== "botHome")
			return projectLegacyItemsV2(request, { version: "board.1", state: { bots: [owner], items } });
		reads++;
		return parseItemsV2Reply(request, {
			protocol: 2,
			bot: bot.id,
			workers: workers.map((worker, i) =>
				i < 2 ? { ...worker, live: { model: "openai/gpt-5.4", ...(i === 0 && { speed: "fast" }) } } : worker,
			),
			live: [],
			routines: [],
			identity: { soulExists: true, memoryExists: false },
		});
	};
	openBotPage(bot.id);
	const tab = usePageTabs.getState().tabs[0];
	// PageTabArea keeps bot tabs mounted behind the active session.
	useUiStore.setState({ destination: "session" });
	await act(async () =>
		root.render(
			<I18nProvider>
				<PageTabView tab={tab} />
			</I18nProvider>,
		),
	);
	expect(reads).toBe(0);
	await act(async () => useUiStore.setState({ destination: "tab", pageTab: tab.id }));
	expect(reads).toBe(1);
	for (const selector of ["[data-bot-item]", "[data-bot-worker]"]) {
		expect(document.querySelectorAll(`${selector} [data-model-name]`)).toHaveLength(2);
		expect(document.querySelectorAll(`${selector} [data-model-speed="fast"]`)).toHaveLength(1);
		const labels = [...document.querySelectorAll(selector)].map(row => row.textContent).join(" ");
		expect(labels).toContain("In progress");
		expect(labels).toContain("Ready to merge");
	}
});

it("opens a bot on Items with only Items and Settings (#1019, #1096)", async () => {
	expect(botPageTab("activity")).toBe("items");
	openBotPage(bot.id, "settings");
	openBotPage(bot.id);
	expect(shownView()).toBe("items");
	await act(async () =>
		root.render(
			<I18nProvider>
				<ShownPageTab />
			</I18nProvider>,
		),
	);
	const tabs = [...document.querySelectorAll("[data-bot-pane-tabs] [data-tab-id]")];
	expect(tabs.map(tab => tab.getAttribute("data-tab-id"))).toEqual(["items", "settings"]);
	expect(tabs[0].getAttribute("aria-selected")).toBe("true");
	expect(document.querySelector("[data-bot-items]")).not.toBeNull();
	await click('[data-bot-pane-tabs] [data-tab-id="settings"]');
	expect(document.querySelector("[data-bot-settings] [data-bot-automations]")).not.toBeNull();
	// The view is the tab's own: a look at the home chat and back finds it as it was; opening the bot again goes to Items.
	expect(shownView()).toBe("settings");
	await act(async () => openBotPage(bot.id));
	expect(document.querySelector("[data-bot-items]")).not.toBeNull();
	expect(usePageTabs.getState().tabs).toHaveLength(1);
	await click('[data-bot-pane-header] button[aria-haspopup="menu"]');
	expect([...document.querySelectorAll("[data-menu-item]")].map(item => item.textContent)).toEqual([
		"Pause bot",
		"Export to a file",
		"Copy path",
	]);
});

it("restores a legacy Chats tab as Items and keeps Home available even before the first message (#1096)", async () => {
	const fresh = { ...bot, home: null, sessions: [] };
	useBotsStore.setState({ state: { bots: [fresh], items: [] } });
	useTabsStore.setState({ activeTabId: plainTab.id, tabs: [plainTab] });
	const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue(botTab.id);
	onTestFinished(() => open.mockRestore());
	openPageTab("bot", bot.id, "chats");
	await act(async () =>
		root.render(
			<I18nProvider>
				<ShownPageTab />
			</I18nProvider>,
		),
	);
	const tabs = [...document.querySelectorAll("[data-bot-pane-tabs] [data-tab-id]")];
	expect(tabs.map(tab => tab.getAttribute("data-tab-id"))).toEqual(["items", "settings"]);
	expect(tabs[0].getAttribute("aria-selected")).toBe("true");
	expect(document.querySelector("[data-bot-items]")).not.toBeNull();
	expect(document.querySelector("[data-bot-chats-panel], [data-bot-new-chat]")).toBeNull();
	await click("[data-bot-open-home]");
	expect(open).toHaveBeenCalledExactlyOnceWith({
		cwd: bot.folder,
		localBot: bot.id,
		botHome: { id: bot.id, rotate: false },
	});
});

it("keeps an unsaved SOUL.md edit when the bot's page turns to Items or its tab is drawn anew (#1019)", async () => {
	const onDisk = { exists: true, content: "Kind.", mtimeMs: 1, topics: [], history: [] };
	const file = vi.fn(async (request: { content?: string }) =>
		request.content === undefined ? onDisk : { ...onDisk, content: request.content, mtimeMs: 2 },
	);
	Object.assign(window.omp.bots, { file });
	onTestFinished(() => useBotFileDrafts.setState(useBotFileDrafts.getInitialState()));
	const page = () => document.querySelector('[data-bot-file="SOUL.md"]');
	const draw = () =>
		act(async () =>
			root.render(
				<I18nProvider>
					<ShownPageTab />
				</I18nProvider>,
			),
		);
	openBotFile(bot.id, "soul");
	await draw();
	// The settings and their pages scroll inside the tab (they were cut at its foot).
	expect(page()?.closest("[data-bot-pane-scroll]")?.className).toContain("overflow-y-auto");
	await act(async () => setBotFileDraft(bot.id, "SOUL.md", { base: onDisk, content: "Kind and brief." }));
	expect(page()?.textContent).toContain("Unsaved");
	await click('[data-bot-pane-tabs] [data-tab-id="items"]');
	expect(page()).toBeNull();
	await click('[data-bot-pane-tabs] [data-tab-id="settings"]');
	expect(page()?.textContent).toContain("Unsaved");
	await act(async () => root.render(null));
	await draw();
	expect(page()?.textContent).toContain("Unsaved");
	expect(page()?.querySelector("pre")?.textContent).toBe("Kind and brief.");
	const save = [...(page()?.querySelectorAll("button") ?? [])].find(button => button.textContent === "Save");
	await act(async () => save?.dispatchEvent(new globalThis.Event("click", { bubbles: true })));
	expect(file).toHaveBeenLastCalledWith(
		expect.objectContaining({ content: "Kind and brief.", expectedMtimeMs: 1, file: "SOUL.md" }),
	);
	expect(unsavedBotFiles(bot.id)).toEqual([]);
	expect(page()?.textContent).toContain("Saved");
});

it("edits either axis of a legacy face in bot settings without overwriting the other", async () => {
	openBotPage(bot.id, "settings");
	await act(async () =>
		root.render(
			<I18nProvider>
				<ShownPageTab />
			</I18nProvider>,
		),
	);
	await click('[data-avatar-shape="cat"]');
	expect(command).toHaveBeenCalledWith({ action: "update", id: bot.id, device: null, avatarShape: "cat" });
	await click('[data-avatar-color="mint"]');
	expect(command).toHaveBeenCalledWith({ action: "update", id: bot.id, device: null, avatarColor: "mint" });
});

function HomeTitle() {
	return <h1>{useCurrentSessionTitle().title}</h1>;
}

it("names an unindexed Home in the title bar and opens it directly from the bot's own tab", async () => {
	const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue(botTab.id);
	try {
		await act(async () =>
			root.render(
				<I18nProvider>
					<HomeTitle />
					<PageTabView tab={{ id: "bot:maple", kind: "bot", key: "maple", view: "items" }} />
					<BotToolCard
						kind="botOffers"
						toolName="momo_bot"
						args={{ name: bot.name }}
						result={null}
						failed={false}
					/>
					<BotToolCard
						kind="botRequests"
						toolName="momo_session_send"
						args={{ session: "bot:Maple" }}
						result={null}
						failed={false}
					/>
				</I18nProvider>,
			),
		);
		expect(document.querySelector("h1")?.textContent).toBe("Maple Home chat");
		await act(async () => vi.dynamicImportSettled());
		const openFromEverySurface = async () => {
			await click("[data-bot-open-home]");
			for (const [group, text] of [
				["botOffers", "Maple"],
				["botRequests", "Maple"],
			]) {
				const button = [...document.querySelectorAll(`[data-bot-card="${group}"] button`)].find(b =>
					b.textContent?.includes(text),
				);
				expect(button).toBeDefined();
				await act(async () => (button as HTMLButtonElement).click());
			}
		};
		// The Home already open in a tab is focused at once, with no open round trip (#160).
		await openFromEverySurface();
		expect(open).not.toHaveBeenCalled();
		expect(useTabsStore.getState().activeTabId).toBe(botTab.id);
		// With no tab holding it, each surface opens the Home directly by the bot's id.
		await act(async () => useTabsStore.setState({ activeTabId: plainTab.id, tabs: [plainTab] }));
		await openFromEverySurface();
		expect(open).toHaveBeenCalledTimes(3);
		expect(open).toHaveBeenCalledWith({
			cwd: bot.folder,
			localBot: bot.id,
			botHome: { id: bot.id, rotate: false },
			expects: bot.home,
		});
	} finally {
		open.mockRestore();
	}
});

it("drops items already done in live itemsPage and reseeds when botHome/itemsPage contradicts a stale itemsFeed (#233)", async () => {
	const staleWorking = item("item-198", 198, { status: "working", title: "Old working task" });
	const stalePlanned = item("item-203", 203, { status: "planned", title: "Old planned task" });
	const freshWorking = item("item-232", 232, {
		status: "working",
		title: "Live active task",
		links: [{ kind: "session", ref: "/s/worker-232.jsonl" }],
	});
	const doneRecent = item("item-227", 227, { status: "done", closedAt: AT, title: "Recently done" });
	const doneOld198 = { ...staleWorking, status: "done" as const, closedAt: AT };
	const doneOld203 = { ...stalePlanned, status: "done" as const, closedAt: AT };

	const feedRequests: Array<{ since?: string }> = [];
	let feedCalls = 0;
	window.omp.bots.itemsV2 = async (_device, request) => {
		if (request.action === "itemsFeed") {
			feedRequests.push({ since: request.since });
			feedCalls++;
			// First two calls (initial boot + mount delta) return the 6-hour-stale open list;
			// the forced reseed triggered by live contradiction returns the authoritative host state.
			if (feedCalls <= 2 && request.since !== undefined) {
				return parseItemsV2Reply(request, {
					protocol: 2,
					kind: "delta",
					base: request.since,
					version: request.since,
					set: [],
					remove: [],
					counts: {},
				});
			}
			if (feedCalls === 1) {
				return parseItemsV2Reply(request, {
					protocol: 2,
					kind: "seed",
					version: "host.10",
					bots: [bot],
					open: [
						{
							id: staleWorking.id,
							bot: bot.id,
							number: staleWorking.number,
							session: staleWorking.session,
							title: staleWorking.title,
							status: "working",
							version: 1,
							createdAt: AT,
							updatedAt: AT,
							touched: 1,
							askedAt: null,
							sessionLinks: [],
							lastEvent: 1,
							othersLast: 1,
						},
						{
							id: stalePlanned.id,
							bot: bot.id,
							number: stalePlanned.number,
							session: stalePlanned.session,
							title: stalePlanned.title,
							status: "planned",
							version: 1,
							createdAt: AT,
							updatedAt: AT,
							touched: 1,
							askedAt: null,
							sessionLinks: [],
							lastEvent: 1,
							othersLast: 1,
						},
					],
					counts: { [bot.id]: { openCount: 2, closedTotal: 3, archiveRevision: 10 } },
				});
			}
			return parseItemsV2Reply(request, {
				protocol: 2,
				kind: "seed",
				version: "host.20",
				bots: [bot],
				open: [
					{
						id: freshWorking.id,
						bot: bot.id,
						number: freshWorking.number,
						session: freshWorking.session,
						title: freshWorking.title,
						status: "working",
						version: 2,
						createdAt: AT,
						updatedAt: AT,
						touched: 2,
						askedAt: null,
						sessionLinks: ["/s/worker-232.jsonl"],
						lastEvent: 2,
						othersLast: 2,
					},
				],
				counts: { [bot.id]: { openCount: 1, closedTotal: 3, archiveRevision: 20 } },
			});
		}
		if (request.action === "botHome") {
			return parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [
					{
						session: "/s/worker-232.jsonl",
						title: "Live worker",
						cwd: bot.folder,
						branch: "momo/agent/w-232",
						since: AT,
						state: "working",
						tabId: "t-232",
						itemId: freshWorking.id,
						itemNumber: freshWorking.number,
						itemTitle: freshWorking.title,
					},
				],
				live: [{ item: freshWorking.id, tool: "Bash", detail: "bun test", elapsed: 15_000 }],
				routines: [],
				backgroundTasks: [],
				identity: { specialty: null, soulExists: true, memoryExists: true },
			});
		}
		if (request.action === "itemsPage") {
			return projectLegacyItemsV2(request, {
				version: "host.20",
				state: { bots: [bot], items: [doneRecent, doneOld198, doneOld203] },
			});
		}
		throw new Error(`unexpected ${request.action}`);
	};

	ensureBots();
	await vi.waitFor(() => expect(useBotsStore.getState().live).toBe(true));

	await act(async () =>
		root.render(
			<I18nProvider>
				<BotInspectorHome bot={bot} />
			</I18nProvider>,
		),
	);

	await vi.waitFor(() => {
		expect(document.querySelector('[data-inspector-open-item="item-232"]')).not.toBeNull();
		expect(document.querySelector('[data-inspector-open-item="item-198"]')).toBeNull();
		expect(document.querySelector('[data-inspector-open-item="item-203"]')).toBeNull();
	});
	// The forced seed healed the store itself too, and #232 renders as its linked item row (no unlinked duplicate).
	expect(useBotsStore.getState().state.items.map(r => r.number)).toEqual([232]);
	expect(document.querySelector("[data-bot-worker]")).toBeNull();
	expect(feedRequests.at(-1)).toEqual({ since: undefined });
});

it("never renders the same item twice in open and done (and hides stale canceled items) while waiting for a forced reseed (#233)", async () => {
	const stale131 = item("item-131", 131, { status: "working", title: "Task 131" });
	const stale142 = item("item-142", 142, { status: "planned", title: "Task 142" });
	const stale143 = item("item-143", 143, { status: "planned", title: "Task 143" });
	const stale144 = item("item-144", 144, { status: "planned", title: "Canceled task 144" });
	const done143 = { ...stale143, status: "done" as const, closedAt: AT };
	const done142 = { ...stale142, status: "done" as const, closedAt: AT };
	const done131 = { ...stale131, status: "done" as const, closedAt: AT };
	const canceled144 = { ...stale144, status: "canceled" as const, closedAt: AT };

	const summaryOf = (it: Item) => ({
		id: it.id,
		bot: bot.id,
		number: it.number,
		session: it.session,
		title: it.title,
		status: it.status,
		version: 1,
		createdAt: AT,
		updatedAt: AT,
		touched: 1,
		askedAt: null,
		sessionLinks: [],
		lastEvent: 1,
		othersLast: 1,
	});

	let releaseReseed: (() => void) | null = null;
	const feedRequests: Array<{ since?: string }> = [];
	let feedCalls = 0;
	window.omp.bots.itemsV2 = async (_device, request) => {
		if (request.action === "itemsFeed") {
			feedRequests.push({ since: request.since });
			feedCalls++;
			if (feedCalls === 1) {
				return parseItemsV2Reply(request, {
					protocol: 2,
					kind: "seed",
					version: "host.10",
					bots: [bot],
					open: [stale131, stale142, stale143, stale144].map(summaryOf),
					counts: { [bot.id]: { openCount: 4, closedTotal: 4, archiveRevision: 10 } },
				});
			}
			if (request.since !== undefined) {
				return parseItemsV2Reply(request, {
					protocol: 2,
					kind: "delta",
					base: request.since,
					version: request.since,
					set: [],
					remove: [],
					counts: {},
				});
			}
			// Hold the forced reseed until we assert the pre-reseed DOM has zero duplicates.
			await new Promise<void>(resolve => {
				releaseReseed = resolve;
			});
			return parseItemsV2Reply(request, {
				protocol: 2,
				kind: "seed",
				version: "host.20",
				bots: [bot],
				open: [],
				counts: { [bot.id]: { openCount: 0, closedTotal: 4, archiveRevision: 20 } },
			});
		}
		if (request.action === "botHome") {
			return parseItemsV2Reply(request, {
				protocol: 2,
				bot: bot.id,
				workers: [],
				live: [],
				routines: [],
				backgroundTasks: [],
				identity: { specialty: null, soulExists: true, memoryExists: true },
			});
		}
		if (request.action === "itemsPage") {
			return projectLegacyItemsV2(request, {
				version: "host.20",
				state: { bots: [bot], items: [done143, done142, done131, canceled144] },
			});
		}
		throw new Error(`unexpected ${request.action}`);
	};

	ensureBots();
	await vi.waitFor(() => expect(useBotsStore.getState().live).toBe(true));

	await act(async () =>
		root.render(
			<I18nProvider>
				<BotInspectorHome bot={bot} />
			</I18nProvider>,
		),
	);

	// Even before the forced reseed completes, closed items from itemsPage never duplicate into the open list.
	await vi.waitFor(() => {
		expect(releaseReseed).not.toBeNull();
		expect(document.querySelectorAll("[data-inspector-done-item]")).toHaveLength(3);
	});
	expect(document.querySelectorAll("[data-inspector-open-item]")).toHaveLength(0);
	for (const id of ["item-131", "item-142", "item-143"]) {
		expect(document.querySelector(`[data-inspector-open-item="${id}"]`)).toBeNull();
		expect(document.querySelectorAll(`[data-inspector-done-item="${id}"]`)).toHaveLength(1);
	}
	// Canceled items are hidden from open too even though they are not rendered in the done list.
	expect(document.querySelector('[data-inspector-open-item="item-144"]')).toBeNull();
	expect(document.querySelector('[data-inspector-done-item="item-144"]')).toBeNull();

	await act(async () => releaseReseed?.());
	await vi.waitFor(() => expect(useBotsStore.getState().state.items).toHaveLength(0));
	expect(feedRequests.at(-1)).toEqual({ since: undefined });
});
