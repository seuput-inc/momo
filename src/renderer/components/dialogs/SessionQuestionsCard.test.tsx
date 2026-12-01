import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type Bot, type BotsRequest, type BotsState, ITEM_TEXT_MAX, type Item } from "../../../shared/bots";
import type { ItemsV2Request } from "../../../shared/items-v2";
import type { Schedule, SchedulesState } from "../../../shared/schedules";
import { I18nProvider, loadLocale, setLanguageOverride } from "../../lib/i18n";
import { TabRuntimeProvider } from "../../lib/tab-runtime-provider";
import { useBotsStore } from "../../stores/bots";
import type { useExtensionUiStore } from "../../stores/extension-ui";
import { useInlineQuestionsUi } from "../../stores/inline-questions";
import { deleteSessionRuntime, sessionRuntimeStore } from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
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
	lookAround: null,
	tidy: null,
	quiet: [],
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

async function flush(turns = 3): Promise<void> {
	for (let i = 0; i < turns; i++) {
		await act(async () => {
			await new Promise(resolve => setTimeout(resolve, 0));
		});
	}
}

async function click(element: Element | null): Promise<void> {
	if (!element) throw new Error("Expected element to click");
	await act(async () => {
		element.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
	});
	await flush();
}

async function typeText(textarea: HTMLTextAreaElement, value: string): Promise<void> {
	await act(async () => {
		const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
		if (setter) setter.call(textarea, value);
		else (textarea as unknown as { value: string }).value = value;
		textarea.dispatchEvent(new Event("input", { bubbles: true }));
		textarea.dispatchEvent(new Event("change", { bubbles: true }));
	});
	await flush();
}

async function pressKey(
	target: Element,
	key: string,
	mods: { metaKey?: boolean; ctrlKey?: boolean } = {},
): Promise<void> {
	await act(async () => {
		const event = Object.assign(new Event("keydown", { bubbles: true, cancelable: true }), {
			key,
			metaKey: mods.metaKey ?? false,
			ctrlKey: mods.ctrlKey ?? false,
			shiftKey: false,
			altKey: false,
			repeat: false,
			isComposing: false,
			keyCode: key === "Enter" ? 13 : key === "Escape" ? 27 : 0,
		});
		target.dispatchEvent(event);
	});
	await flush();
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
	return { answered, botsCommand, schedulesCommand };
}

async function mountTree(node: ReactNode): Promise<void> {
	// Ensure the lazy card body chunk is loaded before asserting on first mount.
	await import("./SessionQuestionsCardBody");
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root?.render(<I18nProvider>{node}</I18nProvider>);
	});
	await flush(6);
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

describe("SessionQuestionsCard (inline chat questions) & QuestionInbox sync", () => {
	it("renders a pending bot item question inline above the composer and answering it clears inbox and badge", async () => {
		await loadLocale("en");
		setLanguageOverride("en");
		const q1 = makeItem("q1", 1, {
			title: "Release window",
			question: { id: 21, text: "When should we deploy?", options: ["Morning", "Afternoon"], recommended: 0 },
		});
		const { answered } = setupHost({ bots: [bot], items: [q1] });
		useTabsStore.setState({
			activeTabId: TAB_ID,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
			],
		});
		// Seed a stale inbox draft for the same question to verify inline answering clears it too.
		useItemsUi.setState({
			inboxDrafts: [
				{
					key: JSON.stringify([undefined, "item", "q1"]),
					itemId: "q1",
					bot: bot.id,
					label: "momo · Maple · Release window",
					question: q1.question!,
					answers: [["Afternoon"]],
					requestId: "stale-draft",
				},
			],
		});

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

		const inlineCard = document.querySelector(".omp-ask-dock [data-session-question='q1']");
		expect(inlineCard).not.toBeNull();
		expect(inlineCard?.textContent).toContain("Release window");
		expect(inlineCard?.textContent).toContain("When should we deploy?");
		expect(document.querySelector("[data-badge]")?.textContent).toBe("1");
		expect(document.querySelectorAll("[data-question-inbox] [data-question-row='item']")).toHaveLength(1);

		// Click the quick-reply choice right inside the active chat.
		const morningChoice = inlineCard?.querySelector('[data-choice="Morning"]') ?? null;
		await click(morningChoice);

		expect(answered).toHaveLength(1);
		expect(answered[0]).toMatchObject({ id: "q1", text: "Morning", question: 21 });
		expect(document.querySelector(".omp-ask-dock [data-session-question]")).toBeNull();
		expect(document.querySelector("[data-badge]")?.textContent).toBe("");
		expect(document.querySelectorAll("[data-question-inbox] [data-question-row]")).toHaveLength(0);
		expect(useItemsUi.getState().inboxDrafts).toEqual([]);
	});

	it("supports custom free-text reply + Enter submit inline and clears inbox", async () => {
		await loadLocale("ko");
		setLanguageOverride("ko");
		const q1 = makeItem("q-free", 1, {
			title: "검토자 지정",
			question: { id: 31, text: "누구에게 검토를 부탁할까요?", options: [] },
		});
		const { answered } = setupHost({ bots: [bot], items: [q1] });
		useTabsStore.setState({
			activeTabId: TAB_ID,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
			],
		});

		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);

		const card = document.querySelector(".omp-ask-dock [data-session-question='q-free']");
		expect(card?.textContent).toContain("답변 보내기");
		const textarea = card?.querySelector("textarea") as HTMLTextAreaElement | null;
		expect(textarea).not.toBeNull();
		await typeText(textarea!, "접근성 팀에 부탁해 주세요");
		await pressKey(textarea!, "Enter");

		expect(answered).toHaveLength(1);
		expect(answered[0]).toMatchObject({ id: "q-free", text: "접근성 팀에 부탁해 주세요", question: 31 });
		expect(document.querySelector(".omp-ask-dock [data-session-question]")).toBeNull();
	});

	it("paginates multiple pending questions in one chat, supports multi-decision submit, and collapses/auto-expands cleanly", async () => {
		await loadLocale("ko");
		setLanguageOverride("ko");
		const q1 = makeItem("q1", 1, {
			title: "배포 일정",
			question: { id: 41, text: "어느 시간대에 배포할까요?", options: ["오전", "오후"], recommended: 0 },
		});
		const q2 = makeItem("q2", 2, {
			title: "접근성 범위",
			question: {
				id: 42,
				text: "점검 범위를 골라 주세요.",
				options: [],
				decisions: [
					{ question: "키보드", options: ["포함", "제외"], recommended: 0 },
					{ question: "스크린 리더", options: ["포함", "제외"], recommended: 0 },
				],
			},
		});
		const { answered } = setupHost({ bots: [bot], items: [q1, q2] });
		useTabsStore.setState({
			activeTabId: TAB_ID,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
			],
		});

		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);

		// Shows segmented tabs and 1 / 2 counter.
		expect(document.querySelector("[data-inline-question-pager]")?.textContent).toContain("1 / 2");
		expect(document.querySelectorAll("[data-inline-question-tab]")).toHaveLength(2);

		// Navigate to the 2nd question via Next button.
		await click(document.querySelector("[data-inline-question-next]"));
		expect(document.querySelector("[data-session-question='q2']")).not.toBeNull();
		expect(document.querySelector("[data-inline-question-pager]")?.textContent).toContain("2 / 2");

		// Collapse to the sleek 1-line bar without cancelling any question.
		await click(document.querySelector("[data-inline-question-collapse]"));
		const collapsedBar = document.querySelector("[data-session-question-collapsed]");
		expect(collapsedBar).not.toBeNull();
		expect(collapsedBar?.textContent).toContain("이 채팅에 답할 질문 2개");
		expect(answered).toHaveLength(0);

		// Expand back and answer the multi-decision question inline.
		await click(document.querySelector("[data-inline-question-expand]"));
		const choices = document.querySelectorAll("[data-session-question='q2'] [data-choice='포함']");
		expect(choices).toHaveLength(2);
		await click(choices[0] ?? null);
		await click(choices[1] ?? null);
		await click(document.querySelector("[data-inline-question-send]"));

		expect(answered).toHaveLength(1);
		expect(answered[0]).toMatchObject({
			id: "q2",
			text: "키보드 → 포함\n스크린 리더 → 포함",
			question: 42,
		});
		// Automatically advances to the remaining question (q1) with pager gone.
		expect(document.querySelector("[data-session-question='q1']")).not.toBeNull();
		expect(document.querySelector("[data-inline-question-pager]")).toBeNull();
	});

	it("clears the inline chat question card immediately when answered from QuestionInbox", async () => {
		await loadLocale("en");
		setLanguageOverride("en");
		const q1 = makeItem("q-sync", 1, {
			title: "Sync check",
			question: { id: 51, text: "Ship today?", options: ["Yes", "No"], recommended: 0 },
		});
		setupHost({ bots: [bot], items: [q1] });
		useTabsStore.setState({
			activeTabId: TAB_ID,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
			],
		});

		await mountTree(
			<>
				<TabRuntimeProvider tabId={TAB_ID}>
					<AskDockSlot />
					<SessionQuestionsCard tabId={TAB_ID} />
				</TabRuntimeProvider>
				<QuestionInbox />
			</>,
		);

		expect(document.querySelector(".omp-ask-dock [data-session-question='q-sync']")).not.toBeNull();
		// Answer inside QuestionInbox instead of inline.
		const inboxRadio = document.querySelector('[data-question-inbox] [data-item-id="q-sync"] [data-choice="Yes"]');
		await click(inboxRadio);
		await click(document.querySelector("[data-inbox-send]"));

		expect(document.querySelector(".omp-ask-dock [data-session-question]")).toBeNull();
		expect(document.querySelectorAll("[data-question-inbox] [data-question-row]")).toHaveLength(0);
	});

	it("jumps straight to the owning chat with the question pre-selected when clicking Open in chat in QuestionInbox", async () => {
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
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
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
		expect(useInlineQuestionsUi.getState().selectedByTab[TAB_ID]).toBe(
			JSON.stringify([undefined, "item", "q-jump-2"]),
		);
	});

	it("never floats over QuestionInbox when AskDockSlot is unmounted, and auto-expands a collapsed card when a new question arrives", async () => {
		await loadLocale("en");
		setLanguageOverride("en");
		const q1 = makeItem("q-only", 1, { title: "First ask" });
		setupHost({ bots: [bot], items: [q1] });
		useTabsStore.setState({
			activeTabId: TAB_ID,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
			],
		});

		// Without AskDockSlot mounted (e.g. while QuestionInbox is open), SessionQuestionsCard renders nothing.
		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);
		expect(document.querySelector("[data-session-question]")).toBeNull();
		expect(document.querySelector(".omp-prompt-dock")).toBeNull();

		// Unmount and remount with AskDockSlot to verify auto-expand on new question arrival.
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

		const q2 = makeItem("q-new", 2, { title: "Second ask" });
		await act(async () => {
			useBotsStore.setState({ state: { bots: [bot], items: [q1, q2] } });
		});
		await flush(4);
		expect(document.querySelector("[data-session-question-collapsed]")).toBeNull();
		expect(document.querySelector(".omp-ask-dock [data-session-question]")).not.toBeNull();
	});

	it("yields to a blocking ExtensionDialog request and reappears once it is answered, and supports inline access requests", async () => {
		await loadLocale("en");
		setLanguageOverride("en");
		const schedule: Schedule = {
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
		const { schedulesCommand } = setupHost(
			{ bots: [bot], items: [] },
			{
				...EMPTY_SCHEDULES,
				schedules: [schedule],
				asking: {
					"sched-slack": [{ name: "Ada", person: "u-ada", place: "Slack", at: AT }],
				},
			},
		);
		useTabsStore.setState({
			activeTabId: TAB_ID,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
			],
		});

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
		await flush();
		expect(document.querySelector(".omp-ask-dock [data-session-question]")).toBeNull();

		// Remove the blocking request: SessionQuestionsCard immediately returns, and Allow answers inline.
		await act(async () => {
			extUi?.getState().removeRequest("blocking-1");
		});
		await flush();
		await click(document.querySelector(".omp-ask-dock [data-inline-access-allow]"));
		expect(schedulesCommand).toHaveBeenCalledWith({
			action: "answerAsker",
			id: "sched-slack",
			person: "u-ada",
			allow: true,
		});
		expect(document.querySelector(".omp-ask-dock [data-session-question]")).toBeNull();
	});

	it("P1-1: scopes explicit item.session strictly to that chat and access requests strictly to botChatHome without duplicating across two homes", async () => {
		await loadLocale("en");
		setLanguageOverride("en");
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
		const schedule: Schedule = {
			id: "sched-dual",
			cwd: dualHomeBot.folder,
			name: "Slack",
			prompt: "triage",
			enabled: true,
			model: null,
			autoApprove: false,
			createdAt: AT,
			frequency: { kind: "event", event: { source: "slack", account: "acct", from: [] } },
		};
		setupHost(
			{ bots: [dualHomeBot], items: [explicitItem] },
			{
				...EMPTY_SCHEDULES,
				schedules: [schedule],
				asking: { "sched-dual": [{ name: "Ada", person: "u-ada", place: "Slack", at: AT }] },
			},
		);
		useTabsStore.setState({
			activeTabId: "tab-home",
			tabs: [
				{
					id: "tab-home",
					cwd: dualHomeBot.folder,
					kind: "agent",
					sessionPath: "/work/momo/old-home.jsonl",
					status: "ready",
					unreadDone: false,
				},
				{
					id: "tab-chat-home",
					cwd: dualHomeBot.folder,
					kind: "agent",
					sessionPath: "/work/momo/chat-home.jsonl",
					status: "ready",
					unreadDone: false,
				},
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

		// Explicit item.session matches ONLY old-home, NOT chat-home.
		expect(document.querySelector('[data-pane="old-home"] [data-session-question="q-explicit"]')).not.toBeNull();
		expect(document.querySelector('[data-pane="chat-home"] [data-session-question="q-explicit"]')).toBeNull();
		// Access request matches ONLY botChatHome (chat-home), NOT old-home.
		expect(document.querySelector('[data-pane="old-home"] [data-inline-access-allow]')).toBeNull();
		expect(document.querySelector('[data-pane="chat-home"] [data-inline-access-allow]')).not.toBeNull();
	});

	it("P1-2: blocking ChildAsks takes priority over expanded SessionQuestionsCard and inline card returns once answered", async () => {
		await loadLocale("en");
		setLanguageOverride("en");
		const q1 = makeItem("q-parent", 1, { title: "Parent question" });
		setupHost({ bots: [bot], items: [q1] });
		useTabsStore.setState({
			activeTabId: TAB_ID,
			split: null,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
				{
					id: "tab-child",
					cwd: bot.folder,
					kind: "agent",
					sessionPath: "/work/momo/child.jsonl",
					status: "ready",
					unreadDone: false,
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

		// Blocking child approval takes priority immediately — never hidden behind an expanded item question.
		expect(document.querySelector("[data-prompt-from-child]")).not.toBeNull();
		expect(document.querySelector(".omp-ask-dock [data-prompt-card]")?.textContent).toContain(
			"Approve child deploy?",
		);
		expect(document.querySelector(".omp-ask-dock [data-session-question='q-parent']")).toBeNull();

		// Once the child's blocking approval is answered/removed, the parent's inline item question reappears.
		await act(async () => {
			childUi.getState().removeRequest("child-approval");
		});
		await flush(4);
		expect(document.querySelector("[data-prompt-from-child]")).toBeNull();
		expect(document.querySelector(".omp-ask-dock [data-session-question='q-parent']")).not.toBeNull();
	});

	it("P1-3: validates combined multi-decision answer length against ITEM_TEXT_MAX before submitting", async () => {
		await loadLocale("en");
		setLanguageOverride("en");
		const qMulti = makeItem("q-long", 1, {
			title: "Detailed decisions",
			question: {
				id: 61,
				text: "Provide details for both steps.",
				options: [],
				decisions: [
					{ question: "First step", options: [] },
					{ question: "Second step", options: [] },
				],
			},
		});
		const { answered } = setupHost({ bots: [bot], items: [qMulti] });
		useTabsStore.setState({
			activeTabId: TAB_ID,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
			],
		});

		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);

		const textareas = [
			...document.querySelectorAll<HTMLTextAreaElement>("[data-session-question='q-long'] textarea"),
		];
		expect(textareas).toHaveLength(2);
		await typeText(textareas[0]!, "a".repeat(4500));
		await typeText(textareas[1]!, "b".repeat(4500));

		// Combined serialized answer exceeds ITEM_TEXT_MAX (8000): shows inline warning and blocks submission.
		expect(document.querySelector("[data-inline-question-too-long]")?.textContent).toContain(String(ITEM_TEXT_MAX));
		const sendButton = document.querySelector<HTMLButtonElement>("[data-inline-question-send]");
		expect(sendButton?.disabled).toBe(true);
		await pressKey(textareas[1]!, "Enter", { metaKey: true });
		expect(answered).toHaveLength(0);

		// Shortening below the limit clears the warning and allows submission.
		await typeText(textareas[1]!, "short");
		expect(document.querySelector("[data-inline-question-too-long]")).toBeNull();
		expect(sendButton?.disabled).toBe(false);
		await click(sendButton);
		expect(answered).toHaveLength(1);
	});

	it("P2-4: preserves inbox draft on failed inline submit and clears it after confirmed delivery or cross-window answer", async () => {
		await loadLocale("en");
		setLanguageOverride("en");
		const q1 = makeItem("q-fail", 1, {
			title: "Fail then succeed",
			question: { id: 71, text: "Choose target", options: ["Staging", "Prod"], recommended: 0 },
		});
		const { botsCommand } = setupHost({ bots: [bot], items: [q1] });
		useTabsStore.setState({
			activeTabId: TAB_ID,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
			],
		});
		useItemsUi.setState({
			inboxDrafts: [
				{
					key: JSON.stringify([undefined, "item", "q-fail"]),
					itemId: "q-fail",
					bot: bot.id,
					label: "momo · Maple · Fail then succeed",
					question: q1.question!,
					answers: [["Prod"]],
					requestId: "draft-keep",
				},
			],
		});

		// First attempt fails: inboxDraft must be preserved!
		botsCommand.mockRejectedValueOnce(new Error("Host offline"));
		await mountTree(
			<TabRuntimeProvider tabId={TAB_ID}>
				<AskDockSlot />
				<SessionQuestionsCard tabId={TAB_ID} />
			</TabRuntimeProvider>,
		);

		await click(document.querySelector('[data-session-question="q-fail"] [data-choice="Staging"]'));
		expect(useItemsUi.getState().inboxDrafts).toHaveLength(1);
		expect(useItemsUi.getState().inboxDrafts[0]?.requestId).toBe("draft-keep");

		// Cross-window V2 summary snapshot (no `events` array!) where the item is no longer pending prunes the draft.
		const { events: _events, links: _links, ...summaryFields } = q1;
		await act(async () => {
			useBotsStore.setState({
				state: {
					bots: [bot],
					items: [
						{
							...summaryFields,
							status: "working",
							question: undefined,
							touched: Date.now(),
							sessionLinks: [],
							lastEvent: 100,
							othersLast: 71,
							askedAt: null,
						},
					],
				},
			});
		});
		await flush();
		expect(useItemsUi.getState().inboxDrafts).toEqual([]);
	});

	it("P2-2, P2-4 & P2-5: Open in chat skips disabled Prev button when focusing; tab switch keeps collapsed state while revision & 0->1 refill auto-expand", async () => {
		await loadLocale("en");
		setLanguageOverride("en");
		const q1 = makeItem("q-rev", 1, {
			title: "Revision target",
			question: { id: 81, text: "Original wording?", options: ["A", "B"] },
		});
		const q2 = makeItem("q-rev-2", 2, {
			title: "Second target",
			question: { id: 82, text: "Second question?", options: ["X", "Y"] },
		});
		setupHost({ bots: [bot], items: [q1, q2] });
		const switchTab = vi.fn(async (id: string) => {
			useTabsStore.setState({ activeTabId: id });
		});
		useTabsStore.setState({
			activeTabId: TAB_ID,
			switchTab,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
			],
		});
		useUiStore.setState({ destination: "questions" });

		await mountTree(
			<>
				<TabRuntimeProvider tabId={TAB_ID}>
					<AskDockSlot />
					<SessionQuestionsCard tabId={TAB_ID} />
				</TabRuntimeProvider>
				<QuestionInbox />
			</>,
		);

		// Collapse on question 1 of 2 (where Prev button is disabled), then click Open in chat for q1.
		await click(document.querySelector("[data-inline-question-collapse]"));
		expect(document.querySelector("[data-session-question-collapsed]")).not.toBeNull();
		const focusedElements: Element[] = [];
		const focusSpy = vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			focusedElements.push(this as unknown as Element);
		});
		await click(document.querySelector('[data-question-inbox] [data-item-id="q-rev"] [data-inbox-open-chat]'));
		await flush(4);
		expect(document.querySelector("[data-session-question-collapsed]")).toBeNull();
		expect(document.querySelector("[data-session-question='q-rev']")).not.toBeNull();
		// Focus must land on an enabled choice button, NEVER the disabled Prev button!
		const lastFocused = focusedElements.at(-1) as HTMLButtonElement | undefined;
		expect(lastFocused).toBeDefined();
		expect(lastFocused?.disabled).toBeFalsy();
		expect(lastFocused?.getAttribute("data-choice")).toBe("A");
		focusSpy.mockRestore();

		// P2-4: Collapse, unmount (simulate switching tabs away and back) with the same unchanged question: must STAY collapsed!
		await click(document.querySelector("[data-inline-question-collapse]"));
		expect(document.querySelector("[data-session-question-collapsed]")).not.toBeNull();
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
		expect(document.querySelector("[data-session-question-collapsed]")).not.toBeNull();
		expect(document.querySelector("[data-session-question='q-rev']")).toBeNull();

		// Same item gets a revised question (id 81 -> 85): must auto-expand!
		await act(async () => {
			useBotsStore.setState({
				state: {
					bots: [bot],
					items: [{ ...q1, question: { id: 85, text: "Updated wording?", options: ["C", "D"] } }, q2],
				},
			});
		});
		await flush(4);
		expect(document.querySelector("[data-session-question-collapsed]")).toBeNull();
		expect(document.querySelector("[data-session-question='q-rev']")?.textContent).toContain("Updated wording?");

		// Collapse, empty queue (2 -> 0), then refill (0 -> 1): must start expanded!
		await click(document.querySelector("[data-inline-question-collapse]"));
		expect(document.querySelector("[data-session-question-collapsed]")).not.toBeNull();
		await act(async () => {
			useBotsStore.setState({ state: { bots: [bot], items: [] } });
		});
		await flush(3);
		await act(async () => {
			useBotsStore.setState({
				state: { bots: [bot], items: [makeItem("q-after-empty", 3, { title: "Fresh question" })] },
			});
		});
		await flush(4);
		expect(document.querySelector("[data-session-question-collapsed]")).toBeNull();
		expect(document.querySelector("[data-session-question='q-after-empty']")).not.toBeNull();
	});

	it("P2-7: surfaces Retry when the lazy inline card chunk fails to load and recovers cleanly", async () => {
		await loadLocale("en");
		setLanguageOverride("en");
		const q1 = makeItem("q-chunk", 1, { title: "Chunk test" });
		setupHost({ bots: [bot], items: [q1] });
		useTabsStore.setState({
			activeTabId: TAB_ID,
			tabs: [
				{
					id: TAB_ID,
					cwd: bot.folder,
					kind: "agent",
					sessionPath: SESSION_PATH,
					status: "ready",
					unreadDone: false,
				},
			],
		});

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
		await flush(4);
		expect(useInlineQuestionsUi.getState().loadFailedByTab[TAB_ID]).toBe(false);
		expect(document.querySelector("[data-session-question-load-error]")).toBeNull();
		expect(document.querySelector("[data-session-question='q-chunk']")).not.toBeNull();
	});
});
