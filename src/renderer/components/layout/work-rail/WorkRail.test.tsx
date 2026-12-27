import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BotWorker } from "../../../../shared/bots";
import type { ItemsV2Request, RateWorker } from "../../../../shared/items-v2";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { PHONE_QUERY } from "../../../hooks/shell-queries";
import { useRailHoldsWorkers } from "../../../hooks/use-panel-holds-work";
import { resetShellModeForTests } from "../../../hooks/use-shell-mode";
import { I18nProvider } from "../../../lib/i18n";
import { useAgentReviewStore } from "../../../stores/agent-review";
import { useMessagesStore } from "../../../stores/messages";
import { useTabsStore } from "../../../stores/tabs";
import { useTodoStore } from "../../../stores/todo";
import { useToolsStore } from "../../../stores/tools";
import { useUiStore } from "../../../stores/ui";
import { botRailModel, workerRate } from "./bot-rail-model";
import { sessionRailActive, todoRail } from "./work-rail-model";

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
const itemsV2 = vi.fn(
	async (_device: string | null, _request: ItemsV2Request): Promise<unknown> => ({
		protocol: 2,
		bot: bots.bot?.id,
		workers: bots.bot?.workers ?? [],
		live: [],
	}),
);
Reflect.set(window, "omp", {
	bots: { itemsV2 },
	rpc: {
		getJobs: vi.fn(async () => ({ type: "response", command: "get_jobs", success: true, data: { rows: [] } })),
	},
	prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) },
});

// The board's disclosure is the board's own (WorkBoard tests); here only where the rail puts it, and on a phone
// what the board says while closed (`status`) and what the one sheet is handed.
const board = vi.hoisted(() => ({
	status: { label: null, spoken: null, state: "idle" } as {
		label: string | null;
		spoken: string | null;
		state: "waiting" | "working" | "idle";
	},
	sheets: [] as { open: boolean; bot: string | undefined; pane: boolean }[],
}));
vi.mock("../work-board/WorkBoard", () => ({ WorkBoardHost: () => <span data-board-host="" /> }));
vi.mock("../work-board/board-status", () => ({ useBoardStatus: () => board.status }));
vi.mock("./WorkRailSheet", () => ({
	default: (props: { open: boolean; bot?: { name: string }; pane: HTMLElement }) => {
		board.sheets.push({
			open: props.open,
			bot: props.bot?.name,
			pane: props.pane.classList.contains("omp-session-pane"),
		});
		return props.open ? <div data-sheet-stub="" /> : null;
	},
}));

// The rail's laid-out width (linkedom lays nothing out) and the observer that reports its changes.
const layout = vi.hoisted(() => ({ width: 0, observers: [] as ((width: number) => void)[] }));

// The checkout as git would answer it.
const repo = vi.hoisted(() => ({
	value: { changes: null, compare: null } as { changes: unknown; compare: unknown },
	renders: 0,
}));
vi.mock("../../panels/use-repository", async original => ({
	...(await original<typeof import("../../panels/use-repository")>()),
	useRepository: () => {
		repo.renders++;
		return repo.value;
	},
}));

// A bot chat: the pane's tab is the bot's, with its items and workers.
const bots = vi.hoisted(() => ({
	bot: null as null | { id: string; name: string; device?: string; workers: BotWorker[] },
	items: [] as unknown[],
}));
vi.mock("../../../lib/bots-source", () => ({ useBotsAvailable: () => bots.bot !== null }));
vi.mock("../../../stores/bots", () => ({
	useBotsStore: (select: (state: unknown) => unknown) => select({ state: { bots: [] }, hostLive: () => true }),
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
	handToTab: vi.fn(),
}));
vi.mock("../../../hooks/use-chat-inspector", () => ({ revealBotPanel: actions.revealBotPanel }));
vi.mock("../../bots/items/item-place", () => ({ showBotItemInPanel: actions.showBotItemInPanel }));
vi.mock("../../bots/items/item-store", () => ({ openItem: vi.fn() }));
vi.mock("../../../lib/composer-handoff", () => ({ handToTab: actions.handToTab }));

// The rail reads its width once before paint and then from a ResizeObserver: both answer `layout.width`.
Object.defineProperty(HTMLElement.prototype, "getBoundingClientRect", {
	configurable: true,
	value(this: HTMLElement) {
		const width = this.hasAttribute("data-work-rail-line") ? layout.width : 0;
		return { width, height: 0, top: 0, left: 0, right: width, bottom: 0, x: 0, y: 0 };
	},
});
class FakeResizeObserver {
	private report: ((width: number) => void) | null = null;
	constructor(private readonly callback: (entries: { contentRect: { width: number } }[]) => void) {}
	observe(): void {
		this.report = width => this.callback([{ contentRect: { width } }]);
		layout.observers.push(this.report);
	}
	disconnect(): void {
		layout.observers = layout.observers.filter(report => report !== this.report);
	}
}
Object.assign(globalThis as Record<string, unknown>, { ResizeObserver: FakeResizeObserver });

/** The window resized: the rail now lays out `width` px wide. */
async function resizeRail(width: number): Promise<void> {
	layout.width = width;
	await act(async () => {
		for (const report of [...layout.observers]) report(width);
	});
}

const { createRoot } = await import("react-dom/client");
const { WorkRail } = await import("./WorkRail");

let container: HTMLElement;
let pane: HTMLElement;
let root: Root;

async function mount(view = <WorkRail />): Promise<void> {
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
				{view}
				<Probe />
			</I18nProvider>,
		);
	});
	if (bots.bot) await act(() => vi.dynamicImportSettled());
}

/** Whether the transcript's lines per child step aside for this tab's rail (ChildrenAtWork reads the same). */
let railHoldsWorkers = false;
function Probe() {
	railHoldsWorkers = useRailHoldsWorkers("t1");
	return null;
}

/** A phone: the web shell's phone mode, and a rail as wide as a phone's composer, which alone makes the line. */
function asPhone(): void {
	layout.width = 370;
	document.documentElement.dataset.platform = "web";
	Object.assign(window, {
		matchMedia: (query: string) => ({
			matches: query === PHONE_QUERY,
			addEventListener: () => {},
			removeEventListener: () => {},
		}),
	});
	resetShellModeForTests();
}

const rail = () => pane.querySelector("[data-work-rail-line]");
const part = (name: string) => pane.querySelector<HTMLElement>(`[data-rail-part="${name}"]`);

beforeEach(() => {
	layout.width = 0;
	layout.observers = [];
	useUiStore.setState({ panelVisible: false, panelTab: "terminal" });
	repo.value = { changes: null, compare: null };
	bots.bot = null;
	bots.items = [];
	itemsV2.mockReset();
	board.status = { label: null, spoken: null, state: "idle" };
	board.sheets = [];
	for (const action of Object.values(actions)) action.mockClear();
});

afterEach(async () => {
	vi.useRealTimers();
	await act(async () => root?.unmount());
	container?.remove();
	useToolsStore.getState().reset();
	useMessagesStore.getState().reset();
	useTodoStore.getState().reset();
	useTabsStore.getState().reset();
	useUiStore.setState({ panelVisible: false });
	linked.titles = {};
	delete document.documentElement.dataset.platform;
	Object.assign(window, { matchMedia: undefined });
	resetShellModeForTests();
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
			{ id: "i1", number: 1, title: "CI cache", status: "needs_you" },
			{ id: "i2", number: 2, title: "Release notes", status: "working" },
			// Count questions while keeping their quick replies in BotQuestionsDock.
			{
				id: "i3",
				number: 3,
				title: "Cache scope",
				status: "needs_you",
				question: { id: 7, text: "Share the cache across branches?", options: ["Share", "Split"] },
			},
		];
		await mount();
		expect(part("needs")?.textContent).toBe("2");
		// A mark and a figure each; the words are the part's name.
		expect(part("running")?.textContent).toBe("1");
		expect(part("running")?.getAttribute("aria-label")).toBe("Running 1");
		expect(part("merge-ready")?.textContent).toBe("1");
		expect(part("merge-ready")?.getAttribute("aria-label")).toBe("To merge 1");
		expect(part("waiting")).toBeNull();
		expect(part("rate")).toBeNull();
		expect(part("routines")).toBeNull();
		await act(async () => part("merge")?.click());
		expect(actions.handToTab).toHaveBeenCalledWith("t1", expect.objectContaining({ mode: "append" }));
		expect(actions.handToTab.mock.calls[0]?.[1].text).toContain("agent-5a04");
		expect(actions.handToTab.mock.calls[0]?.[1].text).toContain("Session cleanup");
		// A worker a bot item names is asked for by that item's title (#71).
		linked.titles = { s2: "#2 Release notes" };
		await act(async () => root.unmount());
		await mount();
		await act(async () => part("merge")?.click());
		expect(actions.handToTab.mock.calls[1]?.[1].text).toContain("#2 Release notes");
		expect(actions.handToTab.mock.calls[1]?.[1].text).not.toContain("Session cleanup");
		await act(async () => part("reply")?.click());
		expect(actions.showBotItemInPanel).toHaveBeenCalledWith(expect.objectContaining({ id: "momo" }), "i1");
		await act(async () => part("running")?.click());
		expect(actions.revealBotPanel).toHaveBeenCalledOnce();
	});
});

it("uses the host item number in the rail's merge request", async () => {
	bots.bot = {
		id: "momo",
		name: "Momo",
		workers: [
			{
				session: "s2",
				title: "Session cleanup",
				cwd: "/w",
				branch: "agent-52",
				since: "",
				state: "idle",
				itemNumber: 52,
				itemTitle: "Release notes",
			},
		],
	};
	await mount();
	await act(async () => part("merge")?.click());
	expect(actions.handToTab.mock.calls[0]?.[1].text).toContain("#52 Release notes");
});

describe("WorkRail hides while idle (#73)", () => {
	const CLEAN_MAIN = {
		changes: { isRepo: true, head: { branch: "main" }, files: [] },
		compare: { baseRef: "origin/main", ahead: 0, behind: 0, files: [] },
	};
	const PLANNED = { id: "i3", number: 3, title: "Someday", status: "planned" };
	const IDLE_WORKER: BotWorker = { session: "s9", title: "Done", cwd: "/w", branch: null, since: "", state: "idle" };

	for (const phone of [false, true])
		describe(phone ? "on a phone" : "in a wide desktop rail", () => {
			beforeEach(() => {
				if (phone) asPhone();
			});

			it("draws nothing (0 px) for a bot with planned items alone, and shows once an item is in progress", async () => {
				bots.bot = { id: "momo", name: "Momo", workers: [IDLE_WORKER] };
				bots.items = [PLANNED];
				await mount();
				expect(rail()).toBeNull();
				expect(pane.hasAttribute("data-work-rail")).toBe(false);
				expect(pane.querySelector("[data-board-host]")).toBeNull();
				await act(async () => root.unmount());
				bots.items = [PLANNED, { id: "i4", number: 4, title: "Release notes", status: "working" }];
				await mount();
				expect(rail()).not.toBeNull();
				expect(part("waiting")?.textContent).toBe("1");
			});

			it("shows a bot's rail for a question, a worker at work or a branch to merge", async () => {
				bots.bot = { id: "momo", name: "Momo", workers: [] };
				bots.items = [{ id: "i1", number: 1, title: "CI cache", status: "needs_you" }];
				await mount();
				expect(part("needs")).not.toBeNull();
				await act(async () => root.unmount());
				bots.items = [PLANNED];
				bots.bot = { id: "momo", name: "Momo", workers: [{ ...IDLE_WORKER, state: "working" }] };
				await mount();
				expect(part("running")).not.toBeNull();
				await act(async () => root.unmount());
				bots.bot = { id: "momo", name: "Momo", workers: [{ ...IDLE_WORKER, branch: "agent-5a04" }] };
				await mount();
				expect(part("merge-ready")).not.toBeNull();
			});

			it("draws nothing (0 px) for a clean, idle main branch, and shows once it has changes", async () => {
				repo.value = CLEAN_MAIN;
				await mount();
				expect(rail()).toBeNull();
				expect(pane.hasAttribute("data-work-rail")).toBe(false);
				await act(async () => root.unmount());
				repo.value = {
					...CLEAN_MAIN,
					changes: { ...CLEAN_MAIN.changes, files: [{ path: "x", status: "M", added: 4, removed: 1 }] },
					compare: null,
				};
				await mount();
				expect(part("branch")?.textContent).toBe("main");
				expect(part("diff")?.textContent).toBe("+4 −1");
			});

			it("shows a clean branch that is ahead of its base, and one with a todo still open", async () => {
				repo.value = { ...CLEAN_MAIN, compare: { ...CLEAN_MAIN.compare, ahead: 2 } };
				await mount();
				expect(part("branch")?.textContent).toBe("main↑2");
				await act(async () => root.unmount());
				repo.value = CLEAN_MAIN;
				useTodoStore.getState().setPhases(PLAN);
				await mount();
				expect(part("todos")).not.toBeNull();
			});

			it("draws nothing for a todo list that is all done", async () => {
				repo.value = CLEAN_MAIN;
				useTodoStore
					.getState()
					.setPhases([{ name: "Rail", tasks: [{ content: "Drop the strip", status: "completed" }] }]);
				await mount();
				expect(rail()).toBeNull();
			});
		});
});

describe("WorkRail on a phone: one dense line that opens the sheet (#72)", () => {
	const WORKERS: BotWorker[] = [
		{ session: "s0", title: "Older run", cwd: "/w", branch: null, since: "", state: "working" },
		{ session: "s1", title: "Before starting, reset to dev", cwd: "/w", branch: null, since: "", state: "working" },
		{ session: "s2", title: "Session cleanup", cwd: "/w", branch: "agent-5a04", since: "", state: "idle" },
	];
	const ASK = {
		id: "i1",
		number: 1,
		title: "CI cache",
		status: "needs_you",
		question: { id: 7, text: "Share the cache across branches?", options: ["Share", "Split"] },
	};
	const OPEN = { id: "i2", number: 2, title: "Release notes", status: "working" };

	it("shows the same icon counts and live mean in the single sheet button and the desktop parts", async () => {
		asPhone();
		const workers = WORKERS.map((worker, i) => ({
			...worker,
			live: { tokensPerSecond: [40, 56, 900][i], estimatedRate: i === 1 },
		}));
		bots.bot = { id: "momo", name: "Momo", workers };
		bots.items = [ASK, OPEN, { ...OPEN, status: "waiting" }, { ...OPEN, status: "planned" }];
		await mount();
		expect(rail()?.hasAttribute("data-compact")).toBe(true);
		expect(rail()?.textContent).not.toMatch(/Workers|Items|CI cache|Before starting/);
		expect(part("running")?.textContent).toBe("2");
		expect(part("needs")?.textContent).toBe("1");
		expect(part("waiting")?.textContent).toBe("2");
		expect(part("merge-ready")?.textContent).toBe("1");
		expect(part("rate")?.textContent).toBe("~48 tok/s");
		expect(pane.querySelectorAll("button")).toHaveLength(1);
		expect(railHoldsWorkers).toBe(true);
		await resizeRail(800);
		expect(part("rate")?.textContent).toBe("~48 tok/s");
		expect(part("reply")).toBeNull();
		await act(async () => part("rate")?.click());
		expect(actions.revealBotPanel).toHaveBeenCalledOnce();
	});

	it("keeps working sessions in the mean through shell calls and drops idle sessions", async () => {
		vi.useFakeTimers();
		asPhone();
		const first = { ...WORKERS[0]!, live: { tokensPerSecond: 40.2 } };
		const second = { ...WORKERS[1]!, live: { tokensPerSecond: 55.6, estimatedRate: true } };
		bots.bot = { id: "momo", name: "Momo", workers: [first, second] };
		await mount();
		expect(part("rate")?.textContent).toBe("~48 tok/s");
		bots.bot.workers = [first, { ...second, live: { phase: "tool_running", tool: "shell" } }];
		await act(async () => vi.advanceTimersByTimeAsync(4000));
		expect(part("rate")?.textContent).toBe("~48 tok/s");
		expect(itemsV2.mock.calls.map(([, request]) => request.action)).toEqual(Array(5).fill("botRates"));
		bots.bot.workers = [first, { ...second, state: "idle" }];
		await act(async () => vi.advanceTimersByTimeAsync(1000));
		expect(part("rate")?.textContent).toBe("40 tok/s");
		bots.bot.workers = [{ ...first, state: "idle" }];
		await act(async () => vi.advanceTimersByTimeAsync(1000));
		expect(part("rate")).toBeNull();
	});

	it("drops a carried tool rate on a new turn, item or worker device", async () => {
		vi.useFakeTimers();
		asPhone();
		bots.bot = { id: "momo", name: "Momo", workers: WORKERS };
		const sample: RateWorker = {
			session: "s0",
			state: "working",
			itemId: "i1",
			live: { elapsed: 2000, tokensPerSecond: 42 },
		};
		const tool = { ...sample, live: { phase: "tool_running", elapsed: 3000 } };
		const read = (worker: RateWorker) =>
			itemsV2.mockResolvedValueOnce({ protocol: 2, bot: "momo", workers: [worker] });
		read(sample);
		read(tool);
		read({ ...tool, live: { ...tool.live, elapsed: 100 } });
		read(sample);
		read({ ...tool, itemId: "i2" });
		read(sample);
		read({ ...tool, device: "other" });
		await mount();
		for (const rate of [42, 0, 42, 0, 42, 0]) {
			await act(async () => vi.advanceTimersByTimeAsync(1000));
			expect(part("rate")?.textContent).toBe(rate ? "42 tok/s" : undefined);
		}
	});

	it("tries botRates once on an older paired link, then polls Home for the meter", async () => {
		vi.useFakeTimers();
		const worker = { ...WORKERS[0]!, live: { tokensPerSecond: 28 } };
		bots.bot = { id: "momo", device: "far", name: "Momo", workers: [worker] };
		itemsV2.mockRejectedValueOnce(new Error("[tool_error] Invalid protocol 2 item query."));
		await mount();
		expect(part("rate")?.textContent).toBe("28 tok/s");
		await act(async () => vi.advanceTimersByTimeAsync(1000));
		expect(itemsV2.mock.calls).toEqual(
			["botRates", "botHome", "botHome"].map(action => ["far", { protocol: 2, action, bot: "momo" }]),
		);
	});

	it("neither overlaps a slow read nor starts a fallback after the rail leaves", async () => {
		vi.useFakeTimers();
		bots.bot = { id: "momo", device: "far", name: "Momo", workers: WORKERS };
		const pending = Promise.withResolvers<unknown>();
		itemsV2.mockReturnValueOnce(pending.promise);
		await mount();
		await act(async () => {
			document.dispatchEvent(new Event("visibilitychange"));
			await vi.advanceTimersByTimeAsync(2000);
		});
		await act(async () => useUiStore.setState({ panelVisible: true }));
		expect(rail()).toBeNull();
		await act(async () => {
			pending.reject(new Error("Invalid protocol 2 item query."));
			await vi.advanceTimersByTimeAsync(30_000);
		});
		expect(itemsV2.mock.calls).toEqual([["far", { protocol: 2, action: "botRates", bot: "momo" }]]);
	});

	it("averages a group's local and paired meters, polling only members at work", async () => {
		vi.useFakeTimers();
		const { RoomRail } = await import("../../bots/rooms/RoomRail");
		const members = WORKERS.map((worker, index) => {
			const member = { id: worker.session, name: worker.title, device: index === 1 ? "far" : undefined };
			return {
				...member,
				bot: {
					...member,
					folder: "/work",
					home: null,
					sessions: [],
					paused: false,
					model: null,
					autoApprove: false,
					reach: [],
					staleDays: null,
					createdAt: "",
					workers: [worker],
				},
			};
		});
		itemsV2.mockImplementation(async (device, request) => {
			if (request.action !== "botRates") throw new Error("Unexpected read");
			const live = { tokensPerSecond: device ? 54 : 44, estimatedRate: !!device };
			return { protocol: 2, bot: request.bot, workers: [{ session: request.bot, state: "working", live }] };
		});
		await mount(
			<RoomRail
				members={members}
				room={{
					id: "group",
					name: "Group",
					members: members.map(m => m.id),
					replyMode: "all",
					createdAt: "",
					messages: [],
					lastSeq: 0,
					seen: {},
					threads: {},
				}}
			/>,
		);
		expect(part("rate")?.textContent).toBe("~49 tok/s");
		await act(async () => vi.advanceTimersByTimeAsync(1000));
		const round = [
			[null, { protocol: 2, action: "botRates", bot: "s0" }],
			["far", { protocol: 2, action: "botRates", bot: "s1" }],
		];
		expect(itemsV2.mock.calls).toEqual([...round, ...round]);
	});

	it("suspends the meter in a hidden window and never retries a transport error as Home", async () => {
		vi.useFakeTimers();
		const worker = { ...WORKERS[0]!, live: { tokensPerSecond: 28 } };
		bots.bot = { id: "momo", device: "far", name: "Momo", workers: [worker] };
		Reflect.set(document, "visibilityState", "hidden");
		itemsV2.mockRejectedValueOnce(new Error("[remote_timeout] No reply"));
		try {
			await mount();
			await act(async () => vi.advanceTimersByTimeAsync(2000));
			expect(itemsV2).not.toHaveBeenCalled();
			await act(async () => {
				Reflect.set(document, "visibilityState", "visible");
				document.dispatchEvent(new Event("visibilitychange"));
				await vi.advanceTimersByTimeAsync(1000);
			});
			expect(itemsV2.mock.calls).toEqual([["far", { protocol: 2, action: "botRates", bot: "momo" }]]);
			expect(part("rate")).toBeNull();
			await act(async () => vi.advanceTimersByTimeAsync(29_000));
			expect(itemsV2.mock.calls.map(([, request]) => request.action)).toEqual(["botRates", "botRates"]);
			expect(part("rate")?.textContent).toBe("28 tok/s");
		} finally {
			Reflect.set(document, "visibilityState", "visible");
		}
	});

	it("averages each generating session once and omits the rate when no worker streams", () => {
		const worker = (tokensPerSecond: number) => ({ ...WORKERS[0]!, live: { tokensPerSecond } });
		const silent = [
			...WORKERS,
			worker(0),
			worker(-1),
			worker(Number.NaN),
			worker(Infinity),
			{ ...WORKERS[2]!, live: { tokensPerSecond: 99 } },
		];
		expect(workerRate(silent)).toBeNull();
		expect(workerRate([])).toBeNull();
		expect(workerRate([worker(0.49)])).toBeNull();
		expect(workerRate([worker(7.5)])).toEqual({ rate: 8, estimated: false });
		expect(workerRate([worker(7.5), { ...worker(8.49), session: "second" }])).toEqual({ rate: 8, estimated: false });
		expect(workerRate([...silent, worker(42), worker(56)])).toEqual({ rate: 42, estimated: false });
	});

	it("keeps in-progress items visible without a worker", async () => {
		asPhone();
		bots.bot = { id: "momo", name: "Momo", workers: [] };
		bots.items = [OPEN];
		await mount();
		expect(part("running")?.textContent).toBe("1");
		expect(part("needs")).toBeNull();
		expect(part("waiting")).toBeNull();
		expect(railHoldsWorkers).toBe(false);
	});

	it("reads a session as branch, todos and changes", async () => {
		asPhone();
		repo.value = {
			changes: { isRepo: true, head: { branch: "feat/rail" }, files: [] },
			compare: {
				baseRef: "dev",
				ahead: 2,
				behind: 0,
				files: [{ path: "a.ts", status: "M", added: 12, removed: 3 }],
			},
		};
		useTodoStore.getState().setPhases(PLAN);
		await mount();
		expect(part("branch")?.textContent).toBe("feat/rail↑2");
		expect(part("todos")?.textContent).toBe("Todos 1/3");
		expect(part("diff")?.textContent).toBe("+12 −3");
		expect(pane.querySelectorAll("button[data-rail-part]")).toHaveLength(0);
		expect(railHoldsWorkers).toBe(false);
	});
});

describe("WorkRail on a phone: one way into one sheet (#121)", () => {
	const opener = () => pane.querySelector<HTMLElement>("[data-rail-open-sheet]");
	const lastSheet = () => board.sheets.at(-1);
	const asSession = () => {
		asPhone();
		useTodoStore.getState().setPhases(PLAN);
	};
	/** A finger down at `from` and up at `to` on the line (linkedom has no TouchEvent). */
	const drag = async (from: number, to: number) => {
		const touch = (type: string, key: "touches" | "changedTouches", clientY: number) => {
			const event = new Event(type, { bubbles: true });
			Object.assign(event, { [key]: [{ clientY }] });
			return event;
		};
		await act(async () => {
			opener()?.dispatchEvent(touch("touchstart", "touches", from) as never);
			opener()?.dispatchEvent(touch("touchend", "changedTouches", to) as never);
		});
	};

	it("ends the line in the chevron and mounts no sheet before the first tap", async () => {
		asSession();
		await mount();
		expect(opener()?.querySelector(".omp-work-rail-open svg")).not.toBeNull();
		expect(opener()?.getAttribute("aria-expanded")).toBe("false");
		expect(board.sheets).toEqual([]);
		expect(pane.querySelector("[data-rail-status]")).toBeNull();
	});

	it("opens the sheet on a tap, in its session pane, and closes with it", async () => {
		asSession();
		await mount();
		await act(async () => opener()?.click());
		expect(lastSheet()).toEqual({ open: true, bot: undefined, pane: true });
		expect(opener()?.getAttribute("aria-expanded")).toBe("true");
		expect(pane.querySelectorAll("[data-sheet-stub]")).toHaveLength(1);
	});

	it("hands a bot's chat to the sheet", async () => {
		asPhone();
		bots.bot = { id: "momo", name: "Momo", workers: [] };
		bots.items = [{ id: "i2", number: 2, title: "Release notes", status: "working" }];
		await mount();
		await act(async () => opener()?.click());
		expect(lastSheet()).toMatchObject({ open: true, bot: "Momo" });
	});

	it("opens on a swipe up, not on a short or downward drag", async () => {
		asSession();
		await mount();
		await drag(300, 290);
		await drag(300, 360);
		expect(board.sheets).toEqual([]);
		await drag(300, 260);
		expect(lastSheet()?.open).toBe(true);
	});

	it("says the board's state on the line: the attention tint and the words read aloud", async () => {
		asSession();
		board.status = { label: "2 need you", spoken: "2 need you", state: "waiting" };
		await mount();
		expect(opener()?.getAttribute("data-state")).toBe("waiting");
		expect(pane.querySelector("[data-rail-status]")?.textContent).toBe("2 need you");
		// The words are read beside the line, never part of what it shows.
		expect(opener()?.textContent).toBe("Todos 1/3");
	});
});

describe("WorkRail: its own width is the one switch, on a phone and a desktop alike (#415)", () => {
	const opener = () => pane.querySelector<HTMLElement>("[data-rail-open-sheet]");
	const SESSION = {
		changes: { isRepo: true, head: { branch: "feat/rail" }, files: [] },
		compare: { baseRef: "dev", ahead: 2, behind: 0, files: [{ path: "a.ts", status: "M", added: 12, removed: 3 }] },
	};

	it("draws a session's summary line under 600 px, with no shell mode, and opens the sheet in its pane", async () => {
		layout.width = 560;
		repo.value = SESSION;
		useTodoStore.getState().setPhases(PLAN);
		await mount();
		expect(rail()?.hasAttribute("data-compact")).toBe(true);
		expect(part("branch")?.textContent).toBe("feat/rail↑2");
		expect(part("todos")?.textContent).toBe("Todos 1/3");
		expect(part("diff")?.textContent).toBe("+12 −3");
		// One way in: the line is the one button, and the board's floating disclosure is not mounted.
		expect(pane.querySelectorAll("button[data-rail-part]")).toHaveLength(0);
		expect(pane.querySelector("[data-board-host]")).toBeNull();
		await act(async () => opener()?.click());
		expect(board.sheets.at(-1)).toEqual({ open: true, bot: undefined, pane: true });
	});

	it("turns into the line as the window narrows and back into the parts as it widens", async () => {
		layout.width = 900;
		repo.value = SESSION;
		useTodoStore.getState().setPhases(PLAN);
		await mount();
		expect(rail()?.hasAttribute("data-compact")).toBe(false);
		expect(pane.querySelector("[data-board-host]")).not.toBeNull();
		expect(opener()).toBeNull();
		await resizeRail(599);
		expect(rail()?.hasAttribute("data-compact")).toBe(true);
		expect(pane.querySelector("[data-board-host]")).toBeNull();
		expect(opener()).not.toBeNull();
		await resizeRail(600);
		expect(rail()?.hasAttribute("data-compact")).toBe(false);
		expect(pane.querySelector("[data-board-host]")).not.toBeNull();
		expect(part("diff")?.tagName).toBe("BUTTON");
	});

	it("names a bot's workers on the line, so the transcript's lines per child step aside", async () => {
		layout.width = 480;
		bots.bot = {
			id: "momo",
			name: "Momo",
			workers: [{ session: "s1", title: "Session cleanup", cwd: "/w", branch: null, since: "", state: "working" }],
		};
		bots.items = [{ id: "i2", number: 2, title: "Release notes", status: "working" }];
		await mount();
		expect(part("running")?.textContent).toBe("1");
		expect(railHoldsWorkers).toBe(true);
		// Wide, the rail still counts them and its panel lists them: the transcript's lines stay aside at every width.
		await resizeRail(800);
		expect(part("running")?.tagName).toBe("BUTTON");
		expect(railHoldsWorkers).toBe(true);
	});

	it("keeps the parts on a phone whose rail is 600 px or wider: no platform branch", async () => {
		asPhone();
		layout.width = 760;
		repo.value = SESSION;
		await mount();
		expect(rail()?.hasAttribute("data-compact")).toBe(false);
		expect(pane.querySelector("[data-board-host]")).not.toBeNull();
		expect(part("diff")?.tagName).toBe("BUTTON");
	});

	it("puts a session's child sessions at work in the rail alone, wide or narrow", async () => {
		layout.width = 900;
		repo.value = SESSION;
		await mount();
		expect(railHoldsWorkers).toBe(false);
		await act(async () => {
			useTabsStore.setState({
				tabs: [
					{ id: "t1", cwd: "/w", status: "ready", kind: "agent", unreadDone: false },
					{ id: "c1", cwd: "/w", status: "running", kind: "agent", unreadDone: false, openedBy: "t1" },
				],
			} as never);
		});
		expect(part("agents")?.textContent).toBe("1");
		expect(railHoldsWorkers).toBe(true);
		await resizeRail(480);
		expect(part("agents")?.textContent).toBe("Agents 1");
		expect(railHoldsWorkers).toBe(true);
	});

	it("asks for the sessions this one opened while it draws nothing, and shows once one is at work", async () => {
		// A phone viewing a desktop's session holds no tab of the sessions its agent opened: only this list names them,
		// and nothing else asks for it before the rail shows.
		asPhone();
		const commandForTab = vi.fn(async (_tabId: string, _command: { type: string }) => ({
			success: true,
			data: { items: [{ tabId: "c1", title: "Fix the upload", state: "running", answer: "" }] },
		}));
		Reflect.set(window.omp.rpc, "commandForTab", commandForTab);
		try {
			await mount();
			expect(commandForTab).toHaveBeenCalledWith("t1", { type: "agent_control_review" });
			expect(part("agents")?.textContent).toBe("Agents 1");
			expect(opener()).not.toBeNull();
		} finally {
			Reflect.deleteProperty(window.omp.rpc, "commandForTab");
			useAgentReviewStore.getState().reset();
		}
	});

	it("loads checks on the first tool, and drops a build cut off by a stop when its evidence arrives", async () => {
		layout.width = 560;
		await mount();
		expect(rail()).toBeNull();
		const messages: AgentMessage[] = [
			{ role: "user", content: "go", timestamp: 1_000 },
			{
				role: "assistant",
				content: [{ type: "toolCall", id: "test", name: "bash", arguments: { command: "bunx vitest run" } }],
				stopReason: "toolUse",
				timestamp: 2_000,
			},
			{
				role: "toolResult",
				toolCallId: "test",
				toolName: "bash",
				content: [],
				details: { exitCode: 0 },
				timestamp: 3_000,
			},
			{
				role: "assistant",
				content: [{ type: "toolCall", id: "build", name: "bash", arguments: { command: "bun run build" } }],
				stopReason: "toolUse",
				timestamp: 4_000,
			},
			{
				role: "toolResult",
				toolCallId: "build",
				toolName: "bash",
				content: [{ type: "text", text: "Command exited with code 130" }],
				details: { exitCode: 130 },
				isError: true,
				timestamp: 9_000,
			},
		];
		await act(async () => {
			useMessagesStore.setState({ messages });
			useToolsStore.getState().hydrateMessages(messages);
		});
		await act(() => vi.dynamicImportSettled());
		expect(part("checks")?.textContent).toBe("Checks 1/2");
		expect(opener()).not.toBeNull();
		await act(async () =>
			useMessagesStore.setState({
				messages: [
					...messages,
					{
						role: "assistant",
						content: [],
						stopReason: "aborted",
						errorMessage: "Request was aborted",
						timestamp: 9_200,
					},
				],
			}),
		);
		expect(rail()).toBeNull();
	});

	it("keeps the same open sheet when the rail starts reading tool receipts", async () => {
		layout.width = 560;
		useTodoStore.getState().setPhases(PLAN);
		await mount();
		const line = opener();
		await act(async () => line?.click());
		expect(line?.getAttribute("aria-expanded")).toBe("true");
		await act(async () => {
			useToolsStore.setState({
				liveTools: new Map([
					[
						"check",
						{
							toolName: "bash",
							args: { command: "bun run build" },
							status: "running",
							streamingArgs: "",
							result: null,
							isError: false,
							startTime: 1_000,
							endTime: null,
						},
					],
				]),
			});
		});
		await act(() => vi.dynamicImportSettled());
		expect(opener()).toBe(line);
		expect(line?.getAttribute("aria-expanded")).toBe("true");
		await resizeRail(800);
		expect(part("checks")?.textContent).toBe("0/1");
		const renders = repo.renders;
		const check = useToolsStore.getState().liveTools.get("check");
		if (!check) throw new Error("missing running check");
		for (let tick = 0; tick < 4; tick++) {
			await act(async () => {
				useToolsStore.setState({ liveTools: new Map([["check", { ...check, streamingArgs: String(tick) }]]) });
			});
		}
		expect(repo.renders - renders).toBe(0);
		await act(async () => useToolsStore.getState().reset());
		expect(part("checks")).toBeNull();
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
			waiting: 2,
			needs: ["q"],
			workers: [worker("working", null), worker("idle", "one"), worker("idle", null), worker("closed", "two")],
			routines: 2,
		});
		expect(model).toMatchObject({ running: 1, workers: 3, waiting: 2, routines: 2, empty: false });

		expect(model.mergeable.map(entry => entry.branch)).toEqual(["one"]);
		expect(botRailModel({ waiting: 0, needs: [], workers: [], routines: 0 }).empty).toBe(true);
	});

	it("holds a bot's rail empty without a question, a worker at work, a merge or an item in progress (#73)", () => {
		const idle: BotWorker = { session: "s", title: "", cwd: "/", branch: null, since: "", state: "idle" };
		const base = { waiting: 2, needs: [] as string[], workers: [idle], routines: 3 };
		expect(botRailModel(base).empty).toBe(true);
		expect(botRailModel({ ...base, working: 1 }).empty).toBe(false);
		expect(botRailModel({ ...base, needs: ["a"] }).empty).toBe(false);
		expect(botRailModel({ ...base, workers: [{ ...idle, state: "working" }] }).empty).toBe(false);
		expect(botRailModel({ ...base, workers: [{ ...idle, branch: "one" }] }).empty).toBe(false);
	});

	it("holds a session's rail for work alone: open todos, changes, live checks, a port, agents (#73)", () => {
		const idle = { todo: null, files: 0, ahead: 0, behind: 0, checks: [], port: false, agents: 0 };
		expect(sessionRailActive(idle)).toBe(false);
		expect(sessionRailActive({ ...idle, checks: [{ state: "passed" }] })).toBe(false);
		expect(sessionRailActive({ ...idle, todo: { done: 2, total: 2 } })).toBe(false);
		expect(sessionRailActive({ ...idle, todo: { done: 1, total: 2, next: "b" } })).toBe(true);
		expect(sessionRailActive({ ...idle, files: 1 })).toBe(true);
		expect(sessionRailActive({ ...idle, ahead: 1 })).toBe(true);
		expect(sessionRailActive({ ...idle, behind: 1 })).toBe(true);
		expect(sessionRailActive({ ...idle, checks: [{ state: "passed" }, { state: "failed" }] })).toBe(true);
		expect(sessionRailActive({ ...idle, checks: [{ state: "running" }] })).toBe(true);
		expect(sessionRailActive({ ...idle, port: true })).toBe(true);
		expect(sessionRailActive({ ...idle, agents: 1 })).toBe(true);
	});
});
