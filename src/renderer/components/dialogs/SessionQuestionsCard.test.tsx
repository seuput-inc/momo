import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, BotsRequest, BotsState, Item } from "../../../shared/bots";
import type { ItemsV2Request } from "../../../shared/items-v2";
import type { Schedule, SchedulesState } from "../../../shared/schedules";
import { I18nProvider, loadLocale, setLanguageOverride } from "../../lib/i18n";
import { TabRuntimeProvider } from "../../lib/tab-runtime-provider";
import { useBotQuestionsUi } from "../../stores/bot-questions";
import { useBotsStore } from "../../stores/bots";
import type { useExtensionUiStore } from "../../stores/extension-ui";
import { useInlineQuestionsUi } from "../../stores/inline-questions";
import { deleteSessionRuntime, sessionRuntimeStore } from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { itemPlace, panelItemsOwner } from "../bots/items/item-place";
import { useItemsUi } from "../bots/items/item-store";
import { QuestionInbox } from "../bots/QuestionInbox";
import { InboxCount } from "../layout/sidebar/InboxCount";
import { ChildAsks } from "./ChildAsks";
import { AskDockSlot } from "./prompt/ask-dock";
import { SessionQuestionsCard } from "./SessionQuestionsCard";

const { document, window, Event, CustomEvent, HTMLElement, HTMLTextAreaElement, HTMLButtonElement, Node } =
	parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.CustomEvent = CustomEvent;
globals.HTMLElement = HTMLElement;
globals.HTMLTextAreaElement = HTMLTextAreaElement;
globals.HTMLButtonElement = HTMLButtonElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);
globals.cancelAnimationFrame = (id: ReturnType<typeof setTimeout>) => clearTimeout(id);
globals.CSS ??= { escape: (value: string) => value };
const storage = new Map<string, string>();
globals.localStorage = {
	get length() {
		return storage.size;
	},
	key: (index: number) => [...storage.keys()][index] ?? null,
	getItem: (key: string) => storage.get(key) ?? null,
	setItem: (key: string, value: string) => storage.set(key, value),
	removeItem: (key: string) => storage.delete(key),
	clear: () => storage.clear(),
};

const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};
if (typeof elementPrototype.scrollIntoView !== "function") elementPrototype.scrollIntoView = () => {};
if (!("defaultValue" in HTMLTextAreaElement.prototype)) {
	Object.defineProperty(HTMLTextAreaElement.prototype, "defaultValue", {
		configurable: true,
		get(this: { textContent: string }) {
			return this.textContent;
		},
		set(this: { textContent: string }, value: string) {
			this.textContent = value;
		},
	});
}
Object.defineProperty(document, "oninput", { value: null, writable: true, configurable: true });

const { createRoot } = await import("react-dom/client");

const AT = "2026-11-30T00:00:00.000Z";
const TAB_ID = "tab-chat";
const SESSION_PATH = "/work/momo/home.jsonl";

const bot: Bot = {
	id: "bot-maple",
	name: "Maple",
	folder: "/work/momo",
	home: SESSION_PATH,
	sessions: [SESSION_PATH],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: AT,
};

function makeItem(id: string, number: number, overrides: Partial<Item> = {}): Item {
	return {
		id,
		number,
		bot: bot.id,
		session: SESSION_PATH,
		title: `Item ${number}`,
		status: "needs_you",
		question: {
			id: 10 + number,
			text: `Question ${number}?`,
			options: ["Option A", "Option B"],
			recommended: 0,
		},
		links: [],
		createdAt: AT,
		updatedAt: AT,
		events: [{ id: 10 + number, at: AT, actor: "bot", kind: "asked", text: `Question ${number}?` }],
		version: 1,
		...overrides,
	};
}

let container: HTMLElement | null = null;
let root: Root | null = null;
const initialBots = useBotsStore.getState();
const initialTabs = useTabsStore.getState();
const initialUi = useUiStore.getState();

async function type(box: HTMLTextAreaElement | null, value: string): Promise<void> {
	if (!box) throw new Error("Expected a box to type in");
	await act(async () => {
		Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(box, value);
		box.dispatchEvent(new Event("input", { bubbles: true }));
	});
}

async function press(element: Element | null, key: string, init: Partial<KeyboardEventInit> = {}): Promise<void> {
	if (!element) throw new Error("Expected element to press a key in");
	await act(async () => {
		element.dispatchEvent(Object.assign(new Event("keydown", { bubbles: true, cancelable: true }), { key, ...init }));
	});
}

/** The page's clock runs this far ahead: a send button that just appeared ignores a press for a moment. */
let ahead = 0;
const pageNow = performance.now.bind(performance);
vi.spyOn(performance, "now").mockImplementation(() => pageNow() + ahead);
const settle = () => {
	ahead += 1_000;
};

async function click(element: Element | null): Promise<void> {
	if (!element) throw new Error("Expected element to click");
	await act(async () => {
		element.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
	});
}

const EMPTY_SCHEDULES: SchedulesState = { schedules: [], paused: false, runs: [], nextRuns: {} };

function setupHost(initialState: BotsState, initialSchedules: SchedulesState = EMPTY_SCHEDULES) {
	const state: BotsState = structuredClone(initialState);
	let schedulesState: SchedulesState = structuredClone(initialSchedules);
	const scheduleListeners = new Set<(next: SchedulesState) => void>();
	const answered: Array<{ id: string; text: string; question: number; requestId?: string }> = [];
	const schedulesCommand = vi.fn(async (req: Record<string, unknown>) => {
		if (req.action === "answerAsker") {
			const id = String(req.id);
			const person = String(req.person);
			const nextAsking = { ...(schedulesState.asking ?? {}) };
			nextAsking[id] = (nextAsking[id] ?? []).filter(entry => entry.person !== person);
			schedulesState = { ...schedulesState, asking: nextAsking };
			for (const listener of scheduleListeners) listener(schedulesState);
		}
		return schedulesState;
	});
	const botsCommand = vi.fn(async (req: BotsRequest): Promise<BotsState> => {
		if (req.action === "item" && req.answer) {
			const target = state.items.find(item => item.id === req.id);
			const answerText = req.answer.text ?? "";
			const answerQuestion = req.answer.question;
			if (target?.question && answerQuestion !== undefined && target.question.id === answerQuestion) {
				answered.push({
					id: target.id,
					text: answerText,
					question: answerQuestion,
					requestId: req.requestId,
				});
				target.status = "working";
				target.events.push({
					id: 100 + answered.length,
					at: AT,
					actor: "owner",
					kind: "answered",
					text: answerText,
					question: answerQuestion,
					request: req.requestId,
				});
				delete target.question;
				const next = structuredClone(state);
				useBotsStore.setState({ state: next });
				return next;
			}
		}
		return structuredClone(state);
	});
	const itemsV2 = vi.fn(async (_device: string | null, req: ItemsV2Request) => {
		if (req.action === "itemReceipt") {
			const found = answered.find(entry => entry.requestId === req.requestId);
			return { protocol: 2, outcome: found ? "answered" : "unknown" };
		}
		throw new Error(`Unexpected itemsV2 action: ${req.action}`);
	});
	const ompWindow = window as unknown as { omp: Record<string, unknown> };
	ompWindow.omp = {
		bots: {
			command: botsCommand,
			itemsV2,
			onChanged: () => () => {},
			onItemsV2Changed: () => () => {},
		},
		schedules: {
			command: schedulesCommand,
			onState: (listener: (next: SchedulesState) => void) => {
				scheduleListeners.add(listener);
				return () => scheduleListeners.delete(listener);
			},
			onHostState: () => () => {},
		},
		system: { openExternal: vi.fn(async () => {}) },
		events: {},
	};
	useBotsStore.setState({
		state: structuredClone(state),
		command: botsCommand,
	});
	const pushSchedules = (next: SchedulesState) => {
		schedulesState = structuredClone(next);
		for (const listener of scheduleListeners) listener(schedulesState);
	};
	return { answered, botsCommand, schedulesCommand, pushSchedules };
}

async function mountTree(node: ReactNode): Promise<void> {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root?.render(<I18nProvider>{node}</I18nProvider>);
	});
	// The access card and extension dialog bodies load on demand.
	await act(() => vi.dynamicImportSettled());
}

afterEach(async () => {
	if (root) {
		await act(async () => {
			root?.unmount();
		});
		root = null;
	}
	container?.remove();
	container = null;
	deleteSessionRuntime(TAB_ID);
	deleteSessionRuntime("tab-home");
	deleteSessionRuntime("tab-chat-home");
	deleteSessionRuntime("tab-child");
	useBotsStore.setState(initialBots);
	useTabsStore.setState(initialTabs);
	useUiStore.setState(initialUi);
	useItemsUi.setState({
		open: {},
		drafts: {},
		pending: {},
		order: {},
		inboxDrafts: [],
		inboxReceipts: [],
		inboxSending: false,
	});
	useBotQuestionsUi.setState({ openByTab: {}, focusByTab: {} });
	useInlineQuestionsUi.setState({
		selectedByTab: {},
		collapsedByTab: {},
		focusNonceByTab: {},
		loadFailedByTab: {},
		seenRevisionsByTab: {},
		chunkFailed: false,
	});
	storage.clear();
	await loadLocale("en");
	setLanguageOverride("en");
});

const SLACK: Schedule = {
	id: "sched-slack",
	cwd: bot.folder,
	name: "Slack inbox",
	prompt: "triage",
	enabled: true,
	model: null,
	autoApprove: false,
	createdAt: AT,
	frequency: { kind: "event", event: { source: "slack", account: "acct", from: [] } },
};

function asking(...people: Array<[name: string, person: string]>): SchedulesState {
	return {
		...EMPTY_SCHEDULES,
		schedules: [SLACK],
		asking: { [SLACK.id]: people.map(([name, person]) => ({ name, person, place: "Slack", at: AT })) },
	};
}

function chatTab(id = TAB_ID, sessionPath = SESSION_PATH) {
	return { id, cwd: bot.folder, kind: "agent" as const, sessionPath, status: "ready" as const, unreadDone: false };
}

describe("SessionQuestionsCard: connector access requests and a bot chat's questions above the composer", () => {
	it("folds a bot chat's questions into one line above the composer while the question inbox and its badge still list them", async () => {
		const q1 = makeItem("q1", 1, {
			title: "Release window",
			question: { id: 21, text: "When should we deploy?\n\nThe freeze starts Friday.", options: ["Morning"] },
		});
		const q2 = makeItem("q2", 2);
		setupHost({ bots: [bot], items: [q1, q2] });
		useTabsStore.setState({ activeTabId: TAB_ID, tabs: [chatTab()] });

		await mountTree(
			<>
				<span data-badge>
					<InboxCount />
				</span>
				<TabRuntimeProvider tabId={TAB_ID}>
					<AskDockSlot />
					<SessionQuestionsCard tabId={TAB_ID} />
				</TabRuntimeProvider>
				<QuestionInbox />
			</>,
		);

		const bar = document.querySelector(".omp-ask-dock [data-bot-questions-bar]");
		expect(bar?.textContent).toBe("Needs you 2When should we deploy?");
		expect(document.querySelector("[data-bot-question-card]")).toBeNull();
		expect(document.querySelector("[data-session-question]")).toBeNull();
		expect(document.querySelector("[data-badge]")?.textContent).toBe("2");
		expect(document.querySelectorAll("[data-question-inbox] [data-question-row='item']")).toHaveLength(2);
	});

	it("opens one question at a time in a card, its quick replies in full, and moves to the next after each answer", async () => {
		const long =
			"Ship the release on Friday morning after the staging soak finishes, and hold the changelog until the owner reads it";
		const q1 = makeItem("q1", 1, {
			title: "Release window",
			question: { id: 21, text: "When should we deploy?", options: [long, "Wait for Monday"], recommended: 0 },
		});
		const q2 = makeItem("q2", 2, {
			title: "Cache scope",
			question: { id: 22, text: "Share the cache across branches?", options: ["Share", "Split"] },
		});
		const host = setupHost({ bots: [bot], items: [q1, q2] });
		useTabsStore.setState({ activeTabId: TAB_ID, tabs: [chatTab()] });
		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);

		await click(document.querySelector("[data-bot-questions-bar]"));
		const card = () => document.querySelector("[data-bot-question-card]");
		expect(card()?.getAttribute("data-bot-question-card")).toBe("q1");
		expect(document.querySelector("[data-bot-questions-bar]")).toBeNull();
		expect(card()?.querySelector("[data-bot-question-item]")?.textContent).toBe("#1 Release window");
		expect(card()?.querySelector("[data-question-text]")?.textContent).toBe("When should we deploy?");
		expect(card()?.querySelector("[data-bot-question-pager]")?.textContent).toBe("1 / 2");
		// Every quick reply says its whole words: no cut, no ellipsis; the recommended one is marked.
		const choice = card()?.querySelector(`[data-choice="${long}"]`);
		expect(choice?.textContent).toBe(`1${long}Recommended`);
		expect(card()?.querySelector("[data-choice-list] .truncate")).toBeNull();
		expect(choice?.querySelector("[data-question-recommended]")).not.toBeNull();

		// The stepper moves between the questions, Close folds the card back to its line.
		await click(document.querySelector("[data-bot-question-next]"));
		expect(card()?.getAttribute("data-bot-question-card")).toBe("q2");
		await click(document.querySelector("[data-bot-question-prev]"));
		expect(card()?.getAttribute("data-bot-question-card")).toBe("q1");
		await click(document.querySelector("[data-bot-question-close]"));
		expect(card()).toBeNull();
		expect(document.querySelector("[data-bot-questions-bar]")).not.toBeNull();

		// A quick reply answers through the core and the card moves on to the next question.
		await click(document.querySelector("[data-bot-questions-bar]"));
		await click(card()?.querySelector('[data-choice="Wait for Monday"]') ?? null);
		expect(host.answered).toEqual([expect.objectContaining({ id: "q1", text: "Wait for Monday", question: 21 })]);
		expect(card()?.getAttribute("data-bot-question-card")).toBe("q2");
		expect(document.querySelector("[data-bot-question-pager]")).toBeNull();

		// Reply yourself opens a box in place; its answer is the last, and the dock empties.
		await click(card()?.querySelector("[data-bot-question-reply]") ?? null);
		const box = card()?.querySelector("[data-bot-question-write] textarea") as HTMLTextAreaElement | null;
		expect(box).not.toBeNull();
		await type(box, "Split, per release branch");
		await click(card()?.querySelector("[data-bot-question-send-text]") ?? null);
		expect(host.answered.at(-1)).toEqual(
			expect.objectContaining({ id: "q2", text: "Split, per release branch", question: 22 }),
		);
		expect(document.querySelector("[data-bot-questions]")).toBeNull();
	});

	const SEVERAL = {
		id: 31,
		text: "Before the release",
		options: [],
		decisions: [
			{ question: "Which region?", options: ["eu", "us"], recommended: 0 },
			{ question: "Which checks?", options: ["smoke", "full"], multi: true },
			{ question: "Anything else?", options: [] },
		],
	};
	const card = () => document.querySelector("[data-bot-question-card]");
	const box = () => card()?.querySelector<HTMLTextAreaElement>("textarea") ?? null;
	const next = () => click(card()?.querySelector("[data-answer-next]") ?? null);
	const back = () => click(card()?.querySelector("[data-answer-back]") ?? null);
	const sendButton = () => card()?.querySelector<HTMLButtonElement>("[data-answers-send]") ?? null;
	const mountDock = async (...items: Item[]) => {
		const host = setupHost({ bots: [bot], items });
		useTabsStore.setState({ activeTabId: TAB_ID, tabs: [chatTab()] });
		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);
		await click(document.querySelector("[data-bot-questions-bar]"));
		return host;
	};

	it("shows a question's pictures small, opens them in the viewer and keeps the viewer's keys from its answers", async () => {
		const shots = "C:\\Users\\me\\새 폴더\\";
		const kept = `momo-image:${"a".repeat(64)}`;
		const asked = makeItem("q1", 1, {
			question: {
				id: 21,
				text: `Ship this look? ${shots}one.png, two.png, three.png and ${shots}gone.png`,
				options: ["Ship", "Wait"],
				images: [{ name: "before.png", url: kept }],
			},
		});
		const there: Record<string, string> = { [kept]: "0", [`${shots}one.png`]: "1", [`${shots}two.png`]: "2" };
		const reads: string[][] = [];
		const host = setupHost({ bots: [bot], items: [asked] });
		(window as unknown as { omp: Record<string, unknown> }).omp.fs = {
			readImage: async (path: string, tab: string) => {
				reads.push([path, tab]);
				const found = there[path];
				return found ? { ok: true, dataUrl: `data:image/png;base64,${found}` } : { ok: false };
			},
		};
		useTabsStore.setState({ activeTabId: TAB_ID, tabs: [chatTab()] });
		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);
		await click(document.querySelector("[data-bot-questions-bar]"));
		await act(() => vi.dynamicImportSettled());

		// Each file is read as the asking bot's own, on its computer; the words keep names, never the long paths.
		expect(new Set(reads.map(([, tab]) => tab))).toEqual(new Set([`~bots::${bot.id}`]));
		expect(card()?.querySelector("[data-question-text]")?.textContent).toBe(
			"Ship this look? one.png, two.png, three.png and gone.png",
		);
		const thumbs = () => [...(card()?.querySelectorAll("[data-question-images] [data-zoomable-image] img") ?? [])];
		expect(thumbs().map(thumb => thumb.getAttribute("alt"))).toEqual(["before.png", "one.png", "two.png"]);
		// A path that is gone says so; a bare name with no such file stays a word. Answers wait for neither.
		expect(card()?.querySelector("[data-question-image-missing]")?.textContent).toBe("gone.pngUnavailable");
		expect(card()?.querySelectorAll("[data-question-image-missing]")).toHaveLength(1);

		await click(thumbs()[0]?.closest("button") ?? null);
		await act(() => vi.dynamicImportSettled());
		const dialog = () => document.querySelector('[role="dialog"]');
		// The kept copy goes by its file's name, and no other app is offered its address.
		expect(dialog()?.querySelector("[data-image-viewer-head]")?.textContent).toContain("before.png1 / 3");
		expect(dialog()?.querySelector('[aria-label="Open in default app"]')).toBeNull();
		await press(dialog()?.querySelector("[data-image-viewer]") ?? null, "ArrowRight");
		expect(dialog()?.querySelector("[data-image-viewer-head]")?.textContent).toContain("one.png2 / 3");
		await press(dialog()?.querySelector("[data-image-viewer]") ?? null, "1");
		expect(host.answered).toEqual([]);
		await press(dialog()?.querySelector("[data-image-viewer]") ?? null, "Escape");
		expect(card()).not.toBeNull();
		await click(card()?.querySelector('[data-choice="Ship"]') ?? null);
		expect(host.answered).toEqual([expect.objectContaining({ id: "q1", text: "Ship" })]);
	});

	it("steps through an item's several questions, each with its own box, and sends every answer together", async () => {
		const host = await mountDock(makeItem("q1", 1, { question: SEVERAL }));

		// One question at a time, from the first on, each with a box of its own.
		expect(card()?.querySelectorAll("[data-answer-step]")).toHaveLength(1);
		expect(card()?.querySelectorAll("[data-ask-step]")).toHaveLength(3);
		expect(card()?.textContent).toContain("Which region?");
		expect(card()?.textContent).not.toContain("Which checks?");
		expect(card()?.querySelector("[data-answer-back]")).toBeNull();
		expect(card()?.querySelector("[data-answers-send]")).toBeNull();
		expect(card()?.querySelector("[data-bot-question-reply]")).toBeNull();
		await click(card()?.querySelector('[data-choice="us"]') ?? null);
		await type(box(), "ap, near the users");
		expect(card()?.querySelector('[data-choice="us"]')?.getAttribute("aria-checked")).toBe("false");

		await next();
		expect(card()?.textContent).toContain("Which checks?");
		expect(card()?.textContent).not.toContain("Before the release");
		expect(box()?.value).toBe("");
		await click(card()?.querySelector('[data-choice="smoke"]') ?? null);
		await type(box(), "and the pairing test");

		// Going back and forth keeps the words and the picks; a question that allows several keeps both.
		await back();
		expect(box()?.value).toBe("ap, near the users");
		await click(card()?.querySelector('[data-ask-step="1"]') ?? null);
		expect(box()?.value).toBe("and the pairing test");
		expect(card()?.querySelector('[data-choice="smoke"]')?.getAttribute("aria-checked")).toBe("true");

		// Closing the card keeps them too.
		await click(card()?.querySelector("[data-bot-question-close]") ?? null);
		await click(document.querySelector("[data-bot-questions-bar]"));
		expect(box()?.value).toBe("ap, near the users");

		// Enter in a box goes on to the next question and never sends before the last.
		await press(box(), "Enter");
		await press(box(), "Enter");
		expect(host.answered).toEqual([]);
		expect(card()?.querySelector("[data-answer-next]")).toBeNull();
		expect(card()?.querySelector("[data-answers-send]")?.textContent).toBe("Send 2 of 3");
		await type(box(), "Ship it on Friday");
		expect(sendButton()?.textContent).toBe("Send answers");
		settle();
		await click(sendButton());
		expect(host.answered).toEqual([
			expect.objectContaining({
				id: "q1",
				question: 31,
				text: "Which region? → ap, near the users\nWhich checks? → smoke, and the pairing test\nAnything else? → Ship it on Friday",
			}),
		]);
		expect(document.querySelector("[data-bot-questions]")).toBeNull();
	});

	it("never sends from the second press of a quick double press on Next, by mouse or by Enter", async () => {
		const host = await mountDock(makeItem("q1", 1, { question: SEVERAL }));
		await click(card()?.querySelector('[data-choice="eu"]') ?? null);
		await next();
		settle();
		// Two separate presses: the second lands on Send, which took Next's place.
		await next();
		await click(sendButton());
		await press(box(), "Enter");
		expect(host.answered).toEqual([]);
		expect(sendButton()?.textContent).toBe("Send 1 of 3");
		settle();
		await press(box(), "Enter");
		expect(host.answered.map(entry => entry.text)).toEqual(["Which region? → eu"]);
	});

	it("leaves Enter to an IME that is composing, on a step and on the last", async () => {
		const host = await mountDock(makeItem("q1", 1, { question: SEVERAL }));
		await type(box(), "서울");
		await press(box(), "Enter", { isComposing: true } as KeyboardEventInit);
		expect(card()?.querySelector("[data-answer-step]")?.getAttribute("data-answer-step")).toBe("0");
		await click(card()?.querySelector('[data-ask-step="2"]') ?? null);
		settle();
		await press(box(), "Enter", { isComposing: true } as KeyboardEventInit);
		expect(host.answered).toEqual([]);
	});

	it("answers once for a held number key, never the next question with it", async () => {
		const host = await mountDock(makeItem("q1", 1), makeItem("q2", 2));
		await press(card()?.querySelector("[data-choice]") ?? null, "1");
		expect(card()?.getAttribute("data-bot-question-card")).toBe("q2");
		await press(card()?.querySelector("[data-choice]") ?? null, "1", { repeat: true });
		expect(host.answered.map(entry => entry.id)).toEqual(["q1"]);
	});

	it("sends answers of exactly the limit together and holds back one character more", async () => {
		const host = await mountDock(makeItem("q1", 1, { question: SEVERAL }));
		const spent = "Which region? → ".length + "\nAnything else? → ".length;
		await type(box(), "a".repeat(5_000));
		await click(card()?.querySelector('[data-ask-step="2"]') ?? null);
		await type(box(), "b".repeat(3_001 - spent));
		settle();
		expect(sendButton()?.disabled).toBe(true);
		expect(card()?.querySelector('[role="alert"]')?.textContent).toContain("8000");
		await press(box(), "Enter");
		expect(host.answered).toEqual([]);
		await type(box(), "b".repeat(3_000 - spent));
		expect(card()?.querySelector('[role="alert"]')).toBeNull();
		await click(sendButton());
		expect(host.answered.map(entry => entry.text.length)).toEqual([8_000]);
	});

	it("brings written words back as words even when they read like an option", async () => {
		await mountDock(makeItem("q1", 1, { question: SEVERAL }));
		await type(box(), "eu");
		await click(card()?.querySelector("[data-bot-question-close]") ?? null);
		await click(document.querySelector("[data-bot-questions-bar]"));
		expect(box()?.value).toBe("eu");
		expect(card()?.querySelector('[data-choice="eu"]')?.getAttribute("aria-checked")).toBe("false");
	});

	it("keeps each item's answers to itself while the card moves between items", async () => {
		await mountDock(
			makeItem("q1", 1, { question: SEVERAL }),
			makeItem("q2", 2, { question: { ...SEVERAL, id: 32 } }),
		);
		await type(box(), "first item");
		await next();
		await click(card()?.querySelector('[data-choice="full"]') ?? null);
		await click(document.querySelector("[data-bot-question-next]"));
		expect(card()?.getAttribute("data-bot-question-card")).toBe("q2");
		expect(box()?.value).toBe("");
		expect(card()?.querySelector("[data-ask-step] svg")).toBeNull();
		await type(box(), "second item");
		await click(document.querySelector("[data-bot-question-prev]"));
		expect(box()?.value).toBe("first item");
		await next();
		expect(card()?.querySelector('[data-choice="full"]')?.getAttribute("aria-checked")).toBe("true");
		await click(document.querySelector("[data-bot-question-next]"));
		expect(box()?.value).toBe("second item");
	});

	it("takes no answer to a question an older host did not name", async () => {
		const host = await mountDock(makeItem("q1", 1, { question: { text: "Question 1?", options: ["A", "B"] } }));
		expect(card()?.textContent).toContain("Question 1?");
		expect(card()?.querySelector("[data-bot-question-reply], [data-choice]:not([disabled])")).toBeNull();
		await click(card()?.querySelector('[data-choice="A"]') ?? null);
		expect(host.answered).toEqual([]);
	});

	it("draws no steps for one question that allows several picks, and sends its picks with the words", async () => {
		const [, checks] = SEVERAL.decisions;
		const host = await mountDock(makeItem("q1", 1, { question: { ...SEVERAL, decisions: checks ? [checks] : [] } }));
		expect(card()?.querySelector("[data-ask-steps], [data-answer-next], [data-answer-back]")).toBeNull();
		await press(card()?.querySelector("[data-choice]") ?? null, "2");
		await type(box(), "pairing");
		settle();
		await click(sendButton());
		expect(host.answered.map(entry => entry.text)).toEqual(["full, pairing"]);
	});

	it("steps through an item's several questions in the question inbox too, keeping each answer in the draft", async () => {
		setupHost({ bots: [bot], items: [makeItem("q1", 1, { question: SEVERAL }), makeItem("q2", 2)] });
		await mountTree(<QuestionInbox />);
		const row = () => document.querySelector('[data-item-id="q1"]');
		const field = () => row()?.querySelector<HTMLTextAreaElement>("textarea") ?? null;
		expect(row()?.querySelectorAll("textarea")).toHaveLength(1);
		expect(document.querySelector('[data-item-id="q2"] :is([data-ask-steps], [data-answer-next])')).toBeNull();
		await type(field(), "first");
		await click(row()?.querySelector("[data-answer-next]") ?? null);
		await type(field(), "second");
		await click(row()?.querySelector("[data-answer-back]") ?? null);
		expect(field()?.value).toBe("first");
		expect(useItemsUi.getState().inboxDrafts.map(draft => draft.answers)).toEqual([["first", "second", null]]);
	});

	it("shows an inbox ask's open questions before it sends the rest, and sends on a second press", async () => {
		const host = setupHost({ bots: [bot], items: [makeItem("q1", 1, { question: SEVERAL }), makeItem("q2", 2)] });
		await mountTree(<QuestionInbox />);
		const row = () => document.querySelector('[data-item-id="q1"]');
		const field = () => row()?.querySelector<HTMLTextAreaElement>("textarea") ?? null;
		const send = () => document.querySelector("[data-inbox-send]");
		const progress = () => row()?.querySelector("[data-answer-progress] [aria-hidden]")?.textContent;
		expect(progress()).toBe("0/3");
		expect(document.querySelector('[data-item-id="q2"] [data-answer-progress]')).toBeNull();
		await type(field(), "ap");
		expect(progress()).toBe("1/3");

		settle();
		await click(send());
		expect(host.answered).toEqual([]);
		expect(row()?.querySelector("[data-answer-step]")?.getAttribute("data-answer-step")).toBe("1");
		expect(send()?.textContent).toBe("2 unanswered · Send anyway");
		// The rest of a double press never confirms it, and an edit asks again.
		await click(send());
		expect(host.answered).toEqual([]);
		await type(field(), "pairing");
		expect(send()?.textContent).toBe("Send (1)");
		settle();
		await click(send());
		expect(send()?.textContent).toBe("1 unanswered · Send anyway");
		expect(row()?.querySelector("[data-answer-step]")?.getAttribute("data-answer-step")).toBe("2");
		settle();
		await click(send());
		expect(host.answered.map(entry => entry.text)).toEqual(["Which region? → ap\nWhich checks? → pairing"]);
	});

	it("leaves the answers to a replaced inbox question out of the open ones and reports the change", async () => {
		const q1 = makeItem("q1", 1, { question: SEVERAL });
		const q2 = makeItem("q2", 2, { question: { ...SEVERAL, id: 32 } });
		const host = setupHost({ bots: [bot], items: [q1, q2] });
		await mountTree(<QuestionInbox />);
		const row = (id: string) => document.querySelector(`[data-item-id="${id}"]`);
		const send = () => document.querySelector("[data-inbox-send]");
		await type(row("q1")?.querySelector<HTMLTextAreaElement>("textarea") ?? null, "old answer");
		await type(row("q2")?.querySelector<HTMLTextAreaElement>("textarea") ?? null, "ap");
		await act(async () => {
			const replaced = { ...q1, question: { ...SEVERAL, id: 41 } };
			useBotsStore.setState({ state: { bots: [bot], items: [replaced, q2] } });
		});
		expect(row("q1")?.textContent).toContain("The question changed.");

		// Only q2's own two are open, and Send leads there, not to the question q1 asks now.
		await click(send());
		expect(send()?.textContent).toBe("2 unanswered · Send anyway");
		expect(row("q1")?.querySelector("[data-answer-step]")?.getAttribute("data-answer-step")).toBe("0");
		expect(row("q2")?.querySelector("[data-answer-step]")?.getAttribute("data-answer-step")).toBe("1");
		settle();
		await click(send());
		expect(host.answered.map(entry => entry.id)).toEqual(["q2"]);
		expect(document.querySelectorAll('[data-inbox-outcome="changed"]')).toHaveLength(1);
		expect(document.querySelectorAll('[data-inbox-outcome="sent"]')).toHaveLength(1);
	});

	it("sends without a second press when only a replaced inbox question was left open", async () => {
		const q1 = makeItem("q1", 1, { question: SEVERAL });
		const host = setupHost({ bots: [bot], items: [q1] });
		await mountTree(<QuestionInbox />);
		await type(document.querySelector<HTMLTextAreaElement>('[data-item-id="q1"] textarea'), "old answer");
		await act(async () => {
			const replaced = { ...q1, question: { ...SEVERAL, id: 41 } };
			useBotsStore.setState({ state: { bots: [bot], items: [replaced] } });
		});
		await click(document.querySelector("[data-inbox-send]"));
		expect(host.answered).toEqual([]);
		expect(document.querySelectorAll('[data-inbox-outcome="changed"]')).toHaveLength(1);
	});

	it("sends a fully answered inbox ask at the first press", async () => {
		const host = setupHost({ bots: [bot], items: [makeItem("q2", 2)] });
		await mountTree(<QuestionInbox />);
		await click(document.querySelector('[data-item-id="q2"] [data-choice]'));
		settle();
		await click(document.querySelector("[data-inbox-send]"));
		expect(host.answered.map(entry => entry.text)).toEqual(["Option A"]);
	});

	it("opens a bot item question from the inbox's Open in chat in the side panel on that item, not the dock", async () => {
		await loadLocale("ko");
		setLanguageOverride("ko");
		const q1 = makeItem("q-jump-1", 1, { title: "첫 번째 질문" });
		const q2 = makeItem("q-jump-2", 2, { title: "두 번째 질문" });
		setupHost({ bots: [bot], items: [q1, q2] });
		const switchTab = vi.fn(async (id: string) => {
			useTabsStore.setState({ activeTabId: id });
		});
		useTabsStore.setState({
			activeTabId: "other-tab",
			switchTab,
			tabs: [
				{
					id: "other-tab",
					cwd: "/work/other",
					kind: "agent",
					sessionPath: "/work/other/chat.jsonl",
					status: "ready",
					unreadDone: false,
				},
				chatTab(),
			],
		});
		useUiStore.setState({ destination: "questions" });

		await mountTree(<QuestionInbox />);

		const openButtons = document.querySelectorAll("[data-question-inbox] [data-inbox-open-chat]");
		expect(openButtons).toHaveLength(2);
		expect(openButtons[1]?.textContent).toContain("채팅에서 보기");
		await click(openButtons[1] ?? null);

		expect(useUiStore.getState().destination).toBe("session");
		expect(switchTab).toHaveBeenCalledWith(TAB_ID);
		expect(useItemsUi.getState().open[panelItemsOwner(bot)]).toBe(itemPlace(bot.id, undefined, "q-jump-2"));
		expect(useInlineQuestionsUi.getState().selectedByTab[TAB_ID]).toBeUndefined();
	});

	it("yields to a blocking ExtensionDialog request and reappears once it is answered; Allow answers inline", async () => {
		const { schedulesCommand } = setupHost({ bots: [bot], items: [] }, asking(["Ada", "u-ada"]));
		useTabsStore.setState({ activeTabId: TAB_ID, tabs: [chatTab()] });

		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);

		expect(document.querySelector(".omp-ask-dock [data-session-question]")).not.toBeNull();
		expect(document.querySelector(".omp-ask-dock [data-inline-access-allow]")).not.toBeNull();

		// Push a blocking extension_ui_request: SessionQuestionsCard yields immediately.
		const extUi = sessionRuntimeStore<typeof useExtensionUiStore extends { getState(): infer S } ? S : never>(
			TAB_ID,
			"extensionUi",
		);
		await act(async () => {
			extUi?.getState().pushRequest({
				type: "extension_ui_request",
				id: "blocking-1",
				method: "confirm",
				title: "Run migration?",
				message: "",
			});
		});
		expect(document.querySelector(".omp-ask-dock [data-session-question]")).toBeNull();

		// Remove the blocking request: SessionQuestionsCard immediately returns, and Allow answers inline.
		await act(async () => {
			extUi?.getState().removeRequest("blocking-1");
		});
		await click(document.querySelector(".omp-ask-dock [data-inline-access-allow]"));
		expect(schedulesCommand).toHaveBeenCalledWith(
			{ action: "answerAsker", id: "sched-slack", person: "u-ada", allow: true },
			undefined,
		);
		expect(document.querySelector(".omp-ask-dock [data-session-question]")).toBeNull();
	});

	it("shows the access request once in the bot's authoritative home and keeps item questions out of both docks", async () => {
		const dualHomeBot: Bot = {
			...bot,
			home: "/work/momo/old-home.jsonl",
			chatHome: "/work/momo/chat-home.jsonl",
			sessions: ["/work/momo/old-home.jsonl", "/work/momo/chat-home.jsonl"],
		};
		const explicitItem = makeItem("q-explicit", 1, {
			session: "/work/momo/old-home.jsonl",
			title: "Explicit session question",
		});
		setupHost({ bots: [dualHomeBot], items: [explicitItem] }, asking(["Ada", "u-ada"]));
		useTabsStore.setState({
			activeTabId: "tab-chat-home",
			tabs: [
				chatTab("tab-home", "/work/momo/old-home.jsonl"),
				chatTab("tab-chat-home", "/work/momo/chat-home.jsonl"),
			],
		});

		await mountTree(
			<>
				<div data-pane="old-home">
					<TabRuntimeProvider tabId="tab-home">
						<AskDockSlot />
						<SessionQuestionsCard tabId="tab-home" />
					</TabRuntimeProvider>
				</div>
				<div data-pane="chat-home">
					<TabRuntimeProvider tabId="tab-chat-home">
						<AskDockSlot />
						<SessionQuestionsCard tabId="tab-chat-home" />
					</TabRuntimeProvider>
				</div>
			</>,
		);

		expect(document.querySelector('[data-session-question="q-explicit"]')).toBeNull();
		expect(document.querySelectorAll('[data-pane="old-home"] [data-inline-access-allow]')).toHaveLength(1);
		expect(document.querySelector('[data-pane="chat-home"] [data-inline-access-allow]')).toBeNull();
	});

	it("blocking ChildAsks takes priority over the access card, which returns once the child is answered", async () => {
		setupHost({ bots: [bot], items: [] }, asking(["Ada", "u-ada"]));
		useTabsStore.setState({
			activeTabId: TAB_ID,
			split: null,
			tabs: [
				chatTab(),
				{
					...chatTab("tab-child", "/work/momo/child.jsonl"),
					openedBy: TAB_ID,
					title: "Worker child",
				},
			],
		});
		const childRuntime = ensureTabRuntime("tab-child");
		const childUi = childRuntime.stores.get("extensionUi") as unknown as typeof useExtensionUiStore;
		await act(async () => {
			childUi.getState().pushRequest({
				type: "extension_ui_request",
				id: "child-approval",
				method: "confirm",
				title: "Approve child deploy?",
				message: "",
			});
		});

		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard tabId={TAB_ID} />
				<ChildAsks openerTabId={TAB_ID} />
			</TabRuntimeProvider>,
		);
		// Only after React renders ExtensionDialogContent does it request the confirmation controls.
		await act(() => vi.dynamicImportSettled());

		expect(document.querySelector(".omp-ask-dock [data-prompt-from-child]")?.textContent).toContain("Worker child");
		expect(document.querySelector(".omp-ask-dock [data-prompt-card]")?.textContent).toContain(
			"Approve child deploy?",
		);
		expect(document.querySelector(".omp-ask-dock [data-inline-access-allow]")).toBeNull();

		await act(async () => {
			childUi.getState().removeRequest("child-approval");
		});
		await act(() => vi.dynamicImportSettled());
		expect(document.querySelector("[data-prompt-from-child]")).toBeNull();
		expect(document.querySelector(".omp-ask-dock [data-inline-access-allow]")).not.toBeNull();
	});

	it("never floats without a dock, and a collapsed card opens again when a new access request arrives", async () => {
		const { pushSchedules } = setupHost({ bots: [bot], items: [] }, asking(["Ada", "u-ada"]));
		useTabsStore.setState({ activeTabId: TAB_ID, tabs: [chatTab()] });

		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);
		expect(document.querySelector("[data-session-question]")).toBeNull();

		await act(async () => {
			root?.unmount();
		});
		container?.remove();
		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);

		await click(document.querySelector("[data-inline-question-collapse]"));
		expect(document.querySelector("[data-session-question-collapsed]")).not.toBeNull();

		await act(async () => pushSchedules(asking(["Ada", "u-ada"], ["Grace", "u-grace"])));
		expect(document.querySelector("[data-session-question-collapsed]")).toBeNull();
		expect(document.querySelectorAll(".omp-ask-dock [data-inline-question-tab]")).toHaveLength(2);
	});

	it("surfaces Retry when the lazy card chunk fails to load and recovers cleanly", async () => {
		setupHost({ bots: [bot], items: [] }, asking(["Ada", "u-ada"]));
		useTabsStore.setState({ activeTabId: TAB_ID, tabs: [chatTab()] });

		let shouldFail = true;
		const loadBody = vi.fn(async () => {
			if (shouldFail) throw new Error("Failed to fetch dynamically imported module");
			const mod = await import("./SessionQuestionsCardBody");
			return mod.SessionQuestionsCardBody;
		});

		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard loadBody={loadBody} tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);

		expect(useInlineQuestionsUi.getState().loadFailedByTab[TAB_ID]).toBe(true);
		expect(document.querySelector("[data-session-question-load-error]")).not.toBeNull();
		const retryBtn = document.querySelector("[data-inline-question-retry]");
		expect(retryBtn).not.toBeNull();

		shouldFail = false;
		await click(retryBtn);
		await act(() => vi.dynamicImportSettled());
		expect(useInlineQuestionsUi.getState().loadFailedByTab[TAB_ID]).toBe(false);
		expect(document.querySelector("[data-session-question-load-error]")).toBeNull();
		expect(document.querySelector(".omp-ask-dock [data-inline-access-allow]")).not.toBeNull();
	});
});
