/** Keep storage and shell mocks hoisted in each suite, before this module imports InputArea. */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { vi } from "vitest";
import type {
	RpcAbortAndRestoreQueueResult,
	RpcCommand,
	RpcGetQueueResult,
	RpcResponse,
} from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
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

const { document, window, Event, CustomEvent, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, {
	document,
	window,
	Event,
	CustomEvent,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
});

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

type Handler = (event: Record<string, unknown>) => void;

const ok = (data?: unknown) => ({ type: "response" as const, command: "x", success: true as const, data });

let mounted: { root: Root; container: HTMLElement } | undefined;

export function propsOf(element: unknown): Record<string, Handler | undefined> {
	const record = element as Record<string, unknown>;
	const key = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$"));
	if (!key) throw new Error("element has no React props");
	return record[key] as Record<string, Handler | undefined>;
}

export function findTextarea(): HTMLTextAreaElement {
	const textarea = document.querySelector("textarea");
	if (!textarea) throw new Error("composer textarea not found");
	return textarea;
}

export const placeholder = () => findTextarea().getAttribute("placeholder");

export async function typeInto(value: string): Promise<void> {
	const element = findTextarea();
	const descriptor = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value");
	if (descriptor?.set) descriptor.set.call(element, value);
	else element.value = value;
	await act(async () => propsOf(element).onChange?.({ target: element, currentTarget: element }));
}

/** A keydown on the field; says whether the composer kept the browser's default and the app-wide Escape away. */
export async function press(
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

export async function flush(): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}

export interface QueueOptions extends Partial<RpcGetQueueResult> {
	streaming?: boolean;
	held?: RpcAbortAndRestoreQueueResult;
}

interface MountOptions {
	queue?: QueueOptions;
	inlineCompletion?: string;
}

export async function mount({ queue, inlineCompletion }: MountOptions = {}) {
	const { steering = [], followUp = [], streaming = false } = queue ?? {};
	let held = queue?.held;
	const prompt = vi.fn(async () => ok());
	const rpcCommand = vi.fn(async (command: RpcCommand): Promise<RpcResponse> => {
		if (command.type === "get_queue") return ok({ steering, followUp });
		if (command.type === "queue_take_held" && queue) {
			const answer = held ?? { steering: [], followUp: [] };
			held = undefined;
			return ok(answer);
		}
		if (command.type === "complete_inline" && completeInline)
			return ok({ requestId: command.requestId, text: completeInline(command.draft) });
		return ok();
	});
	const completeInline = inlineCompletion === undefined ? undefined : vi.fn((_draft: string) => inlineCompletion);
	(window as unknown as Record<string, unknown>).omp = {
		fs: { list: vi.fn(async () => ({ entries: [] })) },
		events: { onTabCommandsUpdate: vi.fn(() => () => {}), onConfigUpdate: vi.fn(() => () => {}) },
		prefs: { set: vi.fn(async () => ({})), get: vi.fn(async () => []) },
		rpc: {
			historyRecent: vi.fn(async () => ok([])),
			historySearch: vi.fn(async () => ok([])),
			getAvailableCommands: vi.fn(async () => ok({ commands: [] })),
			command: rpcCommand,
			...(queue && { followUp: vi.fn(async () => ok()), steer: vi.fn(async () => ok()) }),
			prompt,
		},
	};
	useSessionStore.setState({
		status: "ready",
		isStreaming: streaming,
		queuedMessageCount: steering.length + followUp.length,
		cwd: "/tmp",
		sessionId: "s1",
		sessionFile: null,
		sessionName: null,
	});
	if (queue) useQueueStore.getState().setFromFrame({ steering, followUp });
	useTabsStore.setState({
		tabs: [{ kind: "agent", id: "t0", cwd: "/tmp", status: "ready", unreadDone: false }],
		activeTabId: "t0",
		bundles: new Map(),
	});
	const container = document.createElement("div");
	document.body.appendChild(container);
	const root = createRoot(container);
	mounted = { root, container };
	await act(async () => {
		root.render(
			<I18nProvider>
				<InputArea />
			</I18nProvider>,
		);
	});
	await flush();
	return { prompt, rpcCommand, completeInline };
}

export async function unmount(): Promise<void> {
	if (!mounted) return;
	const { root, container } = mounted;
	await act(async () => root.unmount());
	container.remove();
	mounted = undefined;
}

export async function cleanup(): Promise<void> {
	await unmount();
	useSessionStore.getState().reset();
	useMessagesStore.getState().reset();
	useModelStore.getState().reset();
	useComposerStore.getState().reset();
	useQueueStore.getState().setFromFrame({ steering: [], followUp: [] });
	useQueueStore.setState({ moved: null });
	useExtensionUiStore.getState().clearAll();
	useInputHistoryStore.setState({ entries: [], navIndex: -1, navDraft: "", navContext: undefined });
	useNextPromptStore.getState().reset();
	useTabsStore.getState().reset();
	useToastStore.setState({ toasts: [] });
	useUiStore.setState({ displayPreferences: {} });
	Reflect.deleteProperty(window, "omp");
	vi.restoreAllMocks();
}
