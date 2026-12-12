/**
 * The composer's run-state wiring: the Esc hint under the field (Esc again to stop), Stop busy while a stop is
 * in flight, the placeholder priority (blocked > editing queued > steer > idle), Edit queued, where the field holds a
 * queued message (out of stock's queue, held by the core) and Save / Cancel / Esc queue it back, and the queue the core
 * kept from an omp that went, which comes back into the restored tray and is never sent by itself.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { RpcCommand, RpcQueuedMessage, RpcResponse } from "../../../../shared/rpc-types";
import type * as ShellMode from "../../../hooks/use-shell-mode";
import { resetHardwareKeyboardForTests } from "../../../lib/hardware-keyboard";
import { I18nProvider, translate } from "../../../lib/i18n";
import { restoreAbortedQueue } from "../../../lib/messages";
import { useComposerStore } from "../../../stores/composer";
import { useExtensionUiStore } from "../../../stores/extension-ui";
import { useInputHistoryStore } from "../../../stores/input-history";
import { useMessagesStore } from "../../../stores/messages";
import { useModelStore } from "../../../stores/model";
import { useNextPromptStore } from "../../../stores/next-prompt";
import { useQueueStore } from "../../../stores/queue";
import { useSessionStore } from "../../../stores/session";
import { useTabsStore } from "../../../stores/tabs";
import { useToastStore } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { InputArea } from "./InputArea";

/** The input the shell reports: touch (a phone or tablet) or none (the desktop). */
const input = vi.hoisted(() => ({ current: null as "touch" | null }));
vi.mock("../../../hooks/use-shell-mode", async importOriginal => ({
	...(await importOriginal<typeof ShellMode>()),
	useShellInput: () => input.current,
}));

const { document, window, Event, CustomEvent, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.CustomEvent = CustomEvent;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
elementPrototype.focus = () => {};
if (typeof elementPrototype.scrollIntoView !== "function") elementPrototype.scrollIntoView = () => {};
if (typeof elementPrototype.setSelectionRange !== "function")
	elementPrototype.setSelectionRange = function (this: Record<string, unknown>, start: number, end: number) {
		this.selectionStart = start;
		this.selectionEnd = end;
	};
elementPrototype.getBoundingClientRect = () => ({
	bottom: 0,
	height: 0,
	left: 0,
	right: 0,
	top: 0,
	width: 0,
	x: 0,
	y: 0,
	toJSON: () => ({}),
});
Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
Object.defineProperty(window, "innerWidth", { configurable: true, value: 1200 });

interface TestElement {
	textContent: string | null;
	remove(): void;
	getAttribute(name: string): string | null;
	hasAttribute(name: string): boolean;
	querySelector(selector: string): TestElement | null;
}

type Handler = (event: Record<string, unknown>) => void;

const ok = (data?: unknown) => ({ type: "response" as const, command: "x", success: true as const, data });
const image = {
	content: { type: "image" as const, data: "AA==", mimeType: "image/png" },
	preview: "data:image/png;base64,AA==",
};

let container: TestElement;
let root: Root;
let rpcCommand: Mock<(command: RpcCommand) => Promise<RpcResponse>>;
/** What the core answers the tray's `queue_take_held`. */
let held: unknown;
let prompt: Mock<(...args: unknown[]) => Promise<unknown>>;

function propsOf(element: unknown): Record<string, Handler | undefined> {
	const record = element as Record<string, unknown>;
	const key = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$"));
	if (!key) throw new Error("element has no React props");
	return record[key] as Record<string, Handler | undefined>;
}

function findTextarea(): TestElement {
	const textarea = document.querySelector("textarea") as unknown as TestElement | null;
	if (!textarea) throw new Error("composer textarea not found");
	return textarea;
}

function fieldValue(): string {
	return (findTextarea() as unknown as { value: string }).value;
}

async function typeInto(value: string): Promise<void> {
	const element = findTextarea();
	const descriptor = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value");
	if (descriptor?.set) descriptor.set.call(element, value);
	else (element as unknown as { value: string }).value = value;
	await act(async () => propsOf(element).onChange?.({ target: element, currentTarget: element }));
}

/** A keydown on the field; says whether the composer kept the browser's default and the app-wide Escape away. */
async function press(
	key: string,
	init: Record<string, unknown> = {},
): Promise<{ prevented: boolean; stopped: boolean }> {
	const state = { prevented: false, stopped: false };
	await act(async () =>
		propsOf(findTextarea()).onKeyDown?.({
			key,
			shiftKey: false,
			ctrlKey: false,
			metaKey: false,
			altKey: false,
			repeat: false,
			nativeEvent: { isComposing: false },
			preventDefault: () => {
				state.prevented = true;
			},
			stopPropagation: () => {
				state.stopped = true;
			},
			...init,
		}),
	);
	return state;
}

async function flush(): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}

function button(label: string): TestElement | null {
	return document.querySelector(`button[aria-label="${label}"]`) as unknown as TestElement | null;
}

const placeholder = () => findTextarea().getAttribute("placeholder");

function queued(id: string, text: string): RpcQueuedMessage {
	return { id, text, editable: true, timestamp: 1 };
}

async function mount(opts: { streaming?: boolean; steering?: RpcQueuedMessage[]; followUp?: RpcQueuedMessage[] } = {}) {
	const steering = opts.steering ?? [];
	const followUp = opts.followUp ?? [];
	prompt = vi.fn(async () => ok());
	rpcCommand = vi.fn(async (command: RpcCommand): Promise<RpcResponse> => {
		if (command.type === "get_queue") return ok({ steering, followUp });
		if (command.type === "queue_take_held") {
			const answer = held ?? { steering: [], followUp: [] };
			held = undefined;
			return ok(answer);
		}
		return ok();
	});
	(window as unknown as Record<string, unknown>).omp = {
		fs: { list: vi.fn(async () => ({ entries: [] })) },
		events: { onTabCommandsUpdate: vi.fn(() => () => {}), onConfigUpdate: vi.fn(() => () => {}) },
		prefs: { set: vi.fn(async () => ({})), get: vi.fn(async () => []) },
		rpc: {
			historyRecent: vi.fn(async () => ok([])),
			historySearch: vi.fn(async () => ok([])),
			getAvailableCommands: vi.fn(async () => ok({ commands: [] })),
			command: rpcCommand,
			followUp: vi.fn(async () => ok()),
			steer: vi.fn(async () => ok()),
			prompt,
		},
	};
	useSessionStore.setState({
		status: "ready",
		isStreaming: opts.streaming ?? false,
		queuedMessageCount: steering.length + followUp.length,
		cwd: "/tmp",
		sessionId: "s1",
		sessionFile: null,
		sessionName: null,
	});
	useQueueStore.getState().setFromFrame({ steering, followUp });
	useTabsStore.setState({
		tabs: [{ kind: "agent", id: "t0", cwd: "/tmp", status: "ready", unreadDone: false }],
		activeTabId: "t0",
		bundles: new Map(),
	});
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<InputArea />
			</I18nProvider>,
		);
	});
	await flush();
}

beforeEach(() => {
	input.current = null;
	held = undefined;
	resetHardwareKeyboardForTests();
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	useSessionStore.getState().reset();
	useMessagesStore.getState().reset();
	useModelStore.getState().reset();
	useComposerStore.getState().reset();
	useQueueStore.getState().setFromFrame({ steering: [], followUp: [] });
	useExtensionUiStore.setState({ pendingRequests: [], loginRequestIds: {} });
	useInputHistoryStore.setState({ entries: [], navIndex: -1, navDraft: "", navContext: undefined });
	useNextPromptStore.getState().reset();
	useTabsStore.getState().reset();
	useToastStore.setState({ toasts: [] });
	useUiStore.setState({ displayPreferences: {} });
	vi.restoreAllMocks();
});

describe("Esc and Stop in the composer", () => {
	it("takes a withdrawn steer back out of chat when Stop restores it", async () => {
		await mount({ streaming: true });
		await typeInto("please pause");
		await press("Enter");
		await flush();
		expect(useMessagesStore.getState().liveMessages).toMatchObject([{ optimistic: true, steering: true }]);
		await act(async () =>
			restoreAbortedQueue(useComposerStore.getState(), { steering: [{ text: "please pause" }], followUp: [] }),
		);
		expect(useComposerStore.getState().restoredQueue).toMatchObject([{ text: "please pause" }]);
		expect(useMessagesStore.getState().liveMessages).toEqual([]);
	});

	it("shows Press Esc again to stop while the first Esc of a stop waits, and drops it with an edit", async () => {
		await mount({ streaming: true });
		await typeInto("my draft");
		expect(document.querySelector("[data-stop-hint]")).toBeNull();
		await act(async () => useComposerStore.getState().armStop());
		expect(document.querySelector("[data-stop-hint]")?.textContent).toBe(
			"Press Esc again to stop the turn. Your draft stays.",
		);
		await typeInto("my draft!");
		expect(document.querySelector("[data-stop-hint]")).toBeNull();
	});

	it("keeps Stop busy and inert until the turn ends", async () => {
		await mount({ streaming: true });
		const stop = button("Stop");
		expect(stop?.hasAttribute("disabled")).toBe(false);
		await act(async () => useComposerStore.getState().setStopping(true));
		const busy = button("Stop");
		expect(busy?.hasAttribute("disabled")).toBe(true);
		expect(busy?.getAttribute("aria-busy")).toBe("true");
		await act(async () => useComposerStore.getState().setStopping(false));
		expect(button("Stop")?.hasAttribute("disabled")).toBe(false);
	});
});

describe("⌘↵ on an empty field", () => {
	it("steers the first follow-up into the running turn, as its row's Steer now does", async () => {
		await mount({ streaming: true, followUp: [queued("f1", "first"), queued("f2", "second")] });
		const queueMove = vi.fn(async () => ({ type: "response", command: "queue_move", success: true }));
		Object.assign((window as unknown as { omp: { rpc: object } }).omp.rpc, { queueMove });
		const result = await press("Enter", { metaKey: true });
		expect(result.prevented).toBe(true);
		await flush();
		expect(queueMove.mock.calls).toEqual([["f1", Number.MAX_SAFE_INTEGER, "steering"]]);
		expect(useQueueStore.getState().steering.map(item => item.id)).toEqual(["f1"]);
		expect(prompt).not.toHaveBeenCalled();
	});

	it("resumes what a Stop held once no turn runs, and plain Enter still does nothing", async () => {
		await mount();
		await act(async () =>
			restoreAbortedQueue(useComposerStore.getState(), { steering: [{ text: "held one" }], followUp: [] }),
		);
		expect(useComposerStore.getState().restoredQueue).toHaveLength(1);
		await press("Enter");
		await flush();
		expect(prompt).not.toHaveBeenCalled();
		await press("Enter", { ctrlKey: true });
		await flush();
		expect(prompt).toHaveBeenCalledWith("held one", undefined, "followUp");
	});
});

describe("the field's placeholder, by priority", () => {
	it("invites a message during a run and restores the idle prompt afterwards", async () => {
		await mount({ streaming: true });
		expect(placeholder()).toBe(translate("input.placeholder.streaming"));
		await act(async () => useSessionStore.setState({ isStreaming: false }));
		expect(placeholder()).not.toBe(translate("input.placeholder.streaming"));
	});

	it("puts a pending question above everything, a queued edit above the lane", async () => {
		await mount({ streaming: true, steering: [queued("s1", "queued text")] });
		await act(async () =>
			useComposerStore
				.getState()
				.beginEditQueued({ id: "s1", lane: "steering", text: "", token: "k1", began: Promise.resolve(true) }),
		);
		expect(placeholder()).toBe("Edit the queued message…");
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "q1",
				method: "input",
				title: "Which file?",
			}),
		);
		expect(placeholder()).toBe("Answer above, or add an instruction…");
	});
});

describe("Edit queued", () => {
	/** The core's hold of the edited message: `queue_hold` with text holds it, without lets it go. */
	const holds = () =>
		rpcCommand.mock.calls.map(([command]) => command).filter(command => command.type === "queue_hold");

	async function mountEditing(streaming = true, began = Promise.resolve(true)): Promise<void> {
		await mount({ streaming, steering: [queued("s1", "queued text")] });
		await act(async () => {
			useComposerStore.getState().setDraft("my draft");
			useComposerStore.getState().setImages([image]);
			// The row's Edit held the message in the core and took it out of stock's queue (ComposerQueue.test.tsx).
			useQueueStore.getState().setFromFrame({ steering: [], followUp: [] });
			useComposerStore.getState().beginEditQueued({
				id: "s1",
				lane: "steering",
				text: "queued text",
				token: "k1",
				began,
			});
		});
	}

	it("puts the message in the field under a banner, with Send as a check", async () => {
		await mountEditing();
		expect(fieldValue()).toBe("queued text");
		const banner = document.querySelector("[data-queue-edit-banner]");
		expect(banner?.textContent).toContain("Edit queued");
		expect(banner?.textContent).toContain("Saves as last in “After next step”");
		expect(button("Save queued message")).not.toBeNull();
		expect(button("Send")).toBeNull();
		// The pill gives way to the editor.
		expect(document.querySelector("[data-queue-toggle]")).toBeNull();
	});

	it("stays open while stock's queue no longer lists the message: it is held, nothing delivered it", async () => {
		await mountEditing();
		await typeInto("better text");
		await act(async () => useQueueStore.getState().setFromFrame({ steering: [], followUp: [] }));
		expect(useComposerStore.getState().editingQueued).not.toBeNull();
		expect(prompt).not.toHaveBeenCalled();
	});

	it("on Esc restores the exact draft and pictures and queues the original back in its lane", async () => {
		await mountEditing();
		await typeInto("changed my mind");
		const result = await press("Escape");
		expect(result).toEqual({ prevented: true, stopped: true });
		expect(useComposerStore.getState().editingQueued).toBeNull();
		expect(useComposerStore.getState().draft).toBe("my draft");
		expect(useComposerStore.getState().images).toEqual([image]);
		await flush();
		expect(prompt).toHaveBeenCalledTimes(1);
		expect(prompt).toHaveBeenCalledWith("queued text", undefined, "steer");
		expect(holds()).toEqual([{ type: "queue_hold", token: "k1" }]);
		expect(document.querySelector("[data-queue-edit-banner]")).toBeNull();
		expect(fieldValue()).toBe("my draft");
	});

	it("after an Esc that came before the core answered, queues the original only once it is out of stock's queue, and keeps the pill away until then", async () => {
		const { promise: began, resolve } = Promise.withResolvers<boolean>();
		await mountEditing(true, began);
		// Another message still waits, so the pill could show; it waits until the original is queued again.
		await act(async () => useQueueStore.getState().setFromFrame({ steering: [queued("s2", "other")], followUp: [] }));
		await press("Escape");
		await flush();
		expect(fieldValue()).toBe("my draft");
		expect(prompt).not.toHaveBeenCalled();
		expect(document.querySelector("[data-queue-toggle]")).toBeNull();
		await act(async () => resolve(true));
		await flush();
		expect(prompt).toHaveBeenCalledWith("queued text", undefined, "steer");
		expect(document.querySelector("[data-queue-toggle]")).not.toBeNull();
	});

	it("holds a Save's new words in the restored tray when the edit never began (stock delivered the message meanwhile)", async () => {
		const { promise: began, resolve } = Promise.withResolvers<boolean>();
		await mountEditing(true, began);
		await typeInto("better text");
		await press("Enter");
		await act(async () => resolve(false));
		await flush();
		expect(prompt).not.toHaveBeenCalled();
		expect(useComposerStore.getState().restoredQueue.map(({ lane, text }) => ({ lane, text }))).toEqual([
			{ lane: "steering", text: "better text" },
		]);
	});

	it("queues nothing on a Cancel whose edit never began: the original never left stock's queue, or went", async () => {
		const { promise: began, resolve } = Promise.withResolvers<boolean>();
		await mountEditing(true, began);
		await press("Escape");
		await act(async () => resolve(false));
		await flush();
		expect(prompt).not.toHaveBeenCalled();
		expect(useComposerStore.getState().restoredQueue).toEqual([]);
	});

	it("on Cancel after the turn ended holds the original in the restored tray instead of starting a turn", async () => {
		await mountEditing(false);
		const cancel = document.querySelector("[data-queue-edit-cancel]");
		await act(async () => propsOf(cancel).onClick?.({}));
		await flush();
		expect(useComposerStore.getState().draft).toBe("my draft");
		expect(useComposerStore.getState().images).toEqual([image]);
		expect(prompt).not.toHaveBeenCalled();
		expect(useComposerStore.getState().restoredQueue.map(({ lane, text }) => ({ lane, text }))).toEqual([
			{ lane: "steering", text: "queued text" },
		]);
		expect(holds()).toEqual([{ type: "queue_hold", token: "k1" }]);
	});

	it("saves on Enter: the edited text is queued in the message's lane and the draft comes back", async () => {
		await mountEditing();
		await typeInto("better text");
		const result = await press("Enter");
		expect(result.prevented).toBe(true);
		await flush();
		expect(prompt).toHaveBeenCalledTimes(1);
		expect(prompt).toHaveBeenCalledWith("better text", undefined, "steer");
		expect(holds()).toEqual([{ type: "queue_hold", token: "k1" }]);
		expect(useComposerStore.getState().editingQueued).toBeNull();
		expect(useComposerStore.getState().draft).toBe("my draft");
		expect(useComposerStore.getState().images).toEqual([image]);
		// The send's answer came before stock's queue frame (separate channels): the chip still says where it landed.
		await act(async () =>
			useQueueStore
				.getState()
				.setFromFrame({ steering: [queued("s2", "other"), queued("s3", "better text")], followUp: [] }),
		);
		expect(useQueueStore.getState().moved).toEqual({
			id: "s3",
			lane: "steering",
			position: 2,
			count: 2,
			kind: "edit",
		});
	});

	it("queues the unchanged text back on Enter", async () => {
		await mountEditing();
		await press("Enter");
		await flush();
		expect(prompt).toHaveBeenCalledWith("queued text", undefined, "steer");
		expect(useComposerStore.getState().draft).toBe("my draft");
	});

	it("never saves an emptied message", async () => {
		await mountEditing();
		await typeInto("   ");
		await press("Enter");
		expect(prompt).not.toHaveBeenCalled();
		expect(useComposerStore.getState().editingQueued).not.toBeNull();
	});

	it("keeps ↑ for the caret instead of recalling history over the edit", async () => {
		await mountEditing();
		const result = await press("ArrowUp");
		expect(result.prevented).toBe(false);
		expect(fieldValue()).toBe("queued text");
	});

	it("on a touch keyboard Enter is a newline and the check button saves", async () => {
		input.current = "touch";
		await mountEditing();
		await typeInto("better text");
		const result = await press("Enter");
		expect(result.prevented).toBe(false);
		expect(prompt).not.toHaveBeenCalled();
		const save = button("Save queued message");
		await act(async () => propsOf(save).onClick?.({ preventDefault: () => {} }));
		await flush();
		expect(prompt).toHaveBeenCalledWith("better text", undefined, "steer");
		expect(useComposerStore.getState().draft).toBe("my draft");
	});
});

describe("the queue kept from an omp that went", () => {
	it("comes back into the restored tray once, and nothing is sent by itself", async () => {
		held = { steering: [{ text: "first" }], followUp: [{ text: "later" }] };
		await mount();
		await flush();
		const takes = rpcCommand.mock.calls.filter(([command]) => command.type === "queue_take_held");
		expect(takes).toHaveLength(1);
		expect(useComposerStore.getState().restoredQueue.map(({ lane, text, kept }) => ({ lane, text, kept }))).toEqual([
			{ lane: "steering", text: "first", kept: true },
			{ lane: "followUp", text: "later", kept: true },
		]);
		expect(document.querySelector("[data-restored-queue]")?.textContent).toContain(
			translate("composerQueue.pausedKept"),
		);
		expect(prompt).not.toHaveBeenCalled();
		const rpc = (window as unknown as { omp: { rpc: Record<string, Mock> } }).omp.rpc;
		expect(rpc.followUp).not.toHaveBeenCalled();
		expect(rpc.steer).not.toHaveBeenCalled();
		// The omp comes back after another loss: the core has nothing left to offer, the tray keeps what it holds.
		await act(async () => useSessionStore.setState({ status: "restarting" }));
		await act(async () => useSessionStore.setState({ status: "ready" }));
		await flush();
		expect(rpcCommand.mock.calls.filter(([command]) => command.type === "queue_take_held")).toHaveLength(2);
		expect(useComposerStore.getState().restoredQueue).toHaveLength(2);
		expect(prompt).not.toHaveBeenCalled();
	});
});
