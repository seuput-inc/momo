import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BotWorker } from "../../../../shared/bots";
import { I18nProvider } from "../../../lib/i18n";
import { useTabsStore } from "../../../stores/tabs";
import { useTodoStore } from "../../../stores/todo";
import { useUiStore } from "../../../stores/ui";
import { botRailModel, todoRail } from "./work-rail-model";

const { document, window, Element, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Element,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
Object.assign(window, {
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
	cancelAnimationFrame: (handle: ReturnType<typeof setTimeout>) => clearTimeout(handle),
});
Reflect.set(window, "omp", {
	rpc: {
		getJobs: vi.fn(async () => ({ type: "response", command: "get_jobs", success: true, data: { rows: [] } })),
	},
	prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) },
});

// The board's disclosure is the board's own (WorkBoard tests); here only where the rail puts it.
vi.mock("../work-board/WorkBoard", () => ({ WorkBoardHost: () => <span data-board-host="" /> }));

// The checkout as git would answer it.
const repo = vi.hoisted(() => ({
	value: { changes: null, compare: null } as { changes: unknown; compare: unknown },
}));
vi.mock("../../panels/use-repository", async original => ({
	...(await original<typeof import("../../panels/use-repository")>()),
	useRepository: () => repo.value,
}));

// A bot chat: the pane's tab is the bot's, with its items and workers.
const bots = vi.hoisted(() => ({
	bot: null as null | { id: string; name: string; workers: BotWorker[] },
	items: [] as unknown[],
}));
vi.mock("../../../lib/bots-source", () => ({ useBotsAvailable: () => bots.bot !== null }));
vi.mock("../../../stores/bots", () => ({
	useBotsStore: (select: (state: unknown) => unknown) => select({ state: { bots: [] } }),
	botOfSession: () => bots.bot ?? undefined,
	botOfFolder: () => undefined,
	listedBotItems: () => bots.items,
}));
// The items' session links are the host's (use-item-links tests); here the worker one of them names.
const linked = vi.hoisted(() => ({ titles: {} as Record<string, string> }));
vi.mock("../../../hooks/use-item-links", () => ({
	useWorkerItemTitles: () => (worker: BotWorker) => linked.titles[worker.session],
}));
vi.mock("../../bots/bot-automations", () => ({ botAutomations: () => [], useSchedulesOf: () => ({}) }));
const actions = vi.hoisted(() => ({
	revealBotPanel: vi.fn(),
	showBotItemInPanel: vi.fn(),
	sendComment: vi.fn(),
	handToTab: vi.fn(),
}));
vi.mock("../../../hooks/use-chat-inspector", () => ({ revealBotPanel: actions.revealBotPanel }));
vi.mock("../../bots/items/item-place", () => ({ showBotItemInPanel: actions.showBotItemInPanel }));
vi.mock("../../bots/items/item-store", () => ({ sendComment: actions.sendComment }));
vi.mock("../../../lib/composer-handoff", () => ({ handToTab: actions.handToTab }));

const { createRoot } = await import("react-dom/client");
const { WorkRail } = await import("./WorkRail");

let container: HTMLElement;
let pane: HTMLElement;
let root: Root;

async function mount(): Promise<void> {
	useTabsStore.setState({
		tabs: [{ id: "t1", cwd: "/w", status: "ready", kind: "agent", unreadDone: false }],
		activeTabId: "t1",
		bundles: new Map(),
	});
	container = document.createElement("div") as unknown as HTMLElement;
	pane = document.createElement("section") as unknown as HTMLElement;
	pane.className = "omp-session-pane";
	container.appendChild(pane as never);
	document.body.appendChild(container as never);
	root = createRoot(pane as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<WorkRail />
			</I18nProvider>,
		);
	});
}

const rail = () => pane.querySelector("[data-work-rail-line]");
const part = (name: string) => pane.querySelector<HTMLElement>(`[data-rail-part="${name}"]`);

beforeEach(() => {
	useUiStore.setState({ panelVisible: false, panelTab: "terminal" });
	repo.value = { changes: null, compare: null };
	bots.bot = null;
	bots.items = [];
	for (const action of Object.values(actions)) action.mockClear();
});

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	useTodoStore.getState().reset();
	useTabsStore.getState().reset();
	useUiStore.setState({ panelVisible: false });
});

const PLAN = [
	{
		name: "Rail",
		tasks: [
			{ content: "Drop the strip", status: "completed" as const },
			{ content: "Fold into the composer", status: "in_progress" as const },
			{ content: "Phone sheet", status: "pending" as const },
		],
	},
];

describe("WorkRail: one fact, one place", () => {
	it("draws nothing (0 px) beside an open side panel, and marks nothing on the pane", async () => {
		useTodoStore.getState().setPhases(PLAN);
		useUiStore.setState({ panelVisible: true });
		await mount();
		expect(rail()).toBeNull();
		expect(pane.querySelector("[data-board-host]")).toBeNull();
		expect(pane.hasAttribute("data-work-rail")).toBe(false);
	});

	it("folds a session's work into the composer's first line while the panel is closed, the board at its end", async () => {
		useTodoStore.getState().setPhases(PLAN);
		repo.value = {
			changes: { isRepo: true, head: { branch: "momo/work-rail" }, files: [] },
			compare: {
				baseRef: "dev",
				ahead: 3,
				behind: 0,
				files: [
					{ path: "a.tsx", status: "M", added: 120, removed: 40 },
					{ path: "b.tsx", status: "A", added: 62, removed: 200 },
				],
			},
		};
		await mount();
		expect(rail()).not.toBeNull();
		expect(pane.hasAttribute("data-work-rail")).toBe(true);
		expect(part("branch")?.textContent).toBe("momo/work-rail↑3");
		expect(part("todos")?.textContent).toBe("1/3Fold into the composer");
		expect(part("diff")?.textContent).toBe("+182 −240");
		// Type alone: every part a hairline-parted button, no pill.
		expect(part("todos")?.tagName).toBe("BUTTON");
		expect(part("todos")?.className).toContain("omp-work-rail-part--flex");
		expect(rail()?.lastElementChild?.querySelector("[data-board-host]")).not.toBeNull();
		// The panel opening takes the rail away: one place at a time.
		await act(async () => useUiStore.setState({ panelVisible: true }));
		expect(rail()).toBeNull();
		expect(pane.hasAttribute("data-work-rail")).toBe(false);
	});

	it("opens the panel's view that holds what a part says", async () => {
		useTodoStore.getState().setPhases(PLAN);
		repo.value = {
			changes: { isRepo: true, head: { branch: "main" }, files: [{ path: "x", status: "M", added: 1, removed: 0 }] },
			compare: null,
		};
		await mount();
		await act(async () => part("todos")?.click());
		expect(useUiStore.getState()).toMatchObject({ panelVisible: true, panelTab: "work" });
		await act(async () => useUiStore.setState({ panelVisible: false }));
		await act(async () => part("diff")?.click());
		expect(useUiStore.getState()).toMatchObject({ panelVisible: true, panelTab: "diff" });
	});

	it("says nothing for a session with nothing to say", async () => {
		await mount();
		expect(rail()).toBeNull();
		expect(pane.hasAttribute("data-work-rail")).toBe(false);
	});

	it("gives a bot's chat its operations, Reply and Merge acting from the rail", async () => {
		bots.bot = {
			id: "momo",
			name: "Momo",
			workers: [
				{ session: "s1", title: "Drag sort", cwd: "/w", branch: null, since: "", state: "working" },
				{ session: "s2", title: "Session cleanup", cwd: "/w", branch: "agent-5a04", since: "", state: "idle" },
			],
		};
		bots.items = [
			{
				id: "i1",
				number: 1,
				title: "CI cache",
				status: "needs_you",
				question: { id: 7, text: "Share the cache across branches?", options: ["Share", "Split"] },
			},
			{ id: "i2", number: 2, title: "Release notes", status: "in_progress" },
		];
		await mount();
		expect(part("needs")?.textContent).toBe("Needs you 1Share the cache across branches?");
		// A mark and a figure each; the words are the part's name.
		expect(part("running")?.textContent).toBe("1");
		expect(part("running")?.getAttribute("aria-label")).toBe("Running 1");
		expect(part("merge-ready")?.textContent).toBe("1");
		expect(part("merge-ready")?.getAttribute("aria-label")).toBe("To merge 1");
		expect(part("items")?.textContent).toBe("1");
		expect(part("items")?.getAttribute("aria-label")).toBe("Items 1");
		expect(part("routines")).toBeNull();
		await act(async () => part("merge")?.click());
		expect(actions.handToTab).toHaveBeenCalledWith("t1", expect.objectContaining({ mode: "append" }));
		expect(actions.handToTab.mock.calls[0]?.[1].text).toContain("agent-5a04");
		expect(actions.handToTab.mock.calls[0]?.[1].text).toContain("Session cleanup");
		// A worker a bot item names is asked for by that item's title (#71).
		linked.titles = { s2: "#2 Release notes" };
		await mount();
		await act(async () => part("merge")?.click());
		expect(actions.handToTab.mock.calls[1]?.[1].text).toContain("#2 Release notes");
		expect(actions.handToTab.mock.calls[1]?.[1].text).not.toContain("Session cleanup");
		await act(async () => part("reply")?.click());
		const options = [...document.querySelectorAll("[data-menu-item]")].map(item => item.textContent);
		expect(options).toEqual(["Share", "Split", "Reply yourself"]);
		await act(async () => (document.querySelectorAll("[data-menu-item]")[0] as unknown as HTMLElement).click());
		expect(actions.sendComment).toHaveBeenCalledWith(expect.objectContaining({ id: "i1" }), "Share", 7);
		await act(async () => part("items")?.click());
		expect(actions.revealBotPanel).toHaveBeenCalledOnce();
	});
});

describe("work-rail-model", () => {
	it("reads a todo list as done of total and the task at work, else the next one", () => {
		expect(todoRail([])).toBeNull();
		expect(todoRail(PLAN)).toEqual({ done: 1, total: 3, active: "Fold into the composer" });
		expect(
			todoRail([
				{
					name: "x",
					tasks: [
						{ content: "a", status: "completed" },
						{ content: "b", status: "pending" },
						{ content: "c", status: "abandoned" },
					],
				},
			]),
		).toEqual({ done: 1, total: 2, next: "b" });
	});

	it("counts a bot's running, mergeable and other open work, and is empty with none", () => {
		const worker = (state: BotWorker["state"], branch: string | null): BotWorker => ({
			session: `${state}${branch}`,
			title: "",
			cwd: "/",
			branch,
			since: "",
			state,
		});
		const model = botRailModel({
			open: ["q", "a", "b"],
			needs: ["q"],
			workers: [worker("working", null), worker("idle", "one"), worker("idle", null), worker("closed", "two")],
			routines: 2,
		});
		expect(model).toMatchObject({ running: 1, workers: 3, items: 2, routines: 2, empty: false });
		expect(model.mergeable.map(entry => entry.branch)).toEqual(["one"]);
		expect(botRailModel({ open: [], needs: [], workers: [], routines: 0 }).empty).toBe(true);
	});
});
