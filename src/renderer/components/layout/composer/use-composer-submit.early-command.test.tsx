/**
 * A `/` message sent before the command registry's chunk is here (it loads after the first screen): it waits for the
 * registry instead of reaching the agent as words, and stays in the field when the chunk will not load.
 */
import { parseHTML } from "linkedom";
import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type * as CommandMenu from "../../../lib/command-menu";
import { loadCommandMenu } from "../../../lib/command-menu";
import { I18nProvider, translate } from "../../../lib/i18n";
import { useRemoteStore } from "../../../stores/remote";
import { useSessionStore } from "../../../stores/session";
import { useTabsStore } from "../../../stores/tabs";
import { useToastStore } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { useComposerSubmit } from "./use-composer-submit";

const chunk = vi.hoisted(() => ({ loaded: false, arrive: () => {}, fail: (_error: Error) => {} }));
vi.mock("../../../lib/command-menu", async importOriginal => {
	const real = await importOriginal<typeof CommandMenu>();
	await real.loadCommandMenu();
	return {
		...real,
		commandMenuLoaded: () => chunk.loaded,
		loadCommandMenu: vi.fn(async () => {
			await new Promise<void>((resolve, reject) => {
				chunk.arrive = resolve;
				chunk.fail = reject;
			});
			chunk.loaded = true;
			return real.loadCommandMenu();
		}),
	};
});

const { document, window, HTMLElement, Element, Node, Event, CustomEvent } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, {
	document,
	window,
	HTMLElement,
	Element,
	Node,
	Event,
	CustomEvent,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const prompt = vi.fn(async () => ({ type: "response", command: "prompt", success: true, data: {} }));
Object.assign(window, {
	omp: {
		rpc: { prompt, steer: prompt, historyRecord: vi.fn(async () => ({ success: true, data: { skipped: false } })) },
		events: {},
		prefs: { set: vi.fn(async () => ({})), get: vi.fn(async () => []) },
	},
});

let root: Root;
let text = "";
let send: (override?: string) => void;
let edit: (next: string) => void;

function Probe() {
	const [draft, setDraft] = useState("/share");
	const [sending, setSending] = useState(false);
	text = draft;
	edit = setDraft;
	send = useComposerSubmit({
		text: draft,
		images: [],
		sending,
		attaching: false,
		attachFailures: 0,
		status: "ready",
		isStreaming: false,
		queuedMessageCount: 0,
		commands: [],
		emojiAutocomplete: false,
		routeReady: true,
		setText: setDraft,
		setImages: () => {},
		setMenu: () => {},
		setSending,
	});
	return null;
}

const openShareSession = vi.fn();

beforeEach(async () => {
	vi.clearAllMocks();
	chunk.loaded = false;
	useToastStore.setState({ toasts: [] });
	useUiStore.setState({ openShareSession });
	useSessionStore.setState({ sessionId: "s", status: "ready", isStreaming: false });
	useTabsStore.setState({
		activeTabId: "t0",
		tabs: [{ kind: "agent", id: "t0", cwd: "/tmp", status: "ready", unreadDone: false }],
	});
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as Element);
	await act(async () =>
		root.render(
			<I18nProvider>
				<Probe />
			</I18nProvider>,
		),
	);
});

afterEach(async () => {
	await act(async () => root.unmount());
	useRemoteStore.getState().reset();
});

describe("a command sent before the registry loaded", () => {
	it.each([
		{ draft: "/new", offline: true },
		{ draft: "/branch previous", offline: false },
		{ draft: "-> 1. Earlier text\n2. /fork", offline: false },
	])("keeps $draft in bot Home without queuing it or sending a partial list", async ({ draft, offline }) => {
		await act(async () => {
			useTabsStore.setState({
				tabs: [
					{
						kind: "agent",
						id: "t0",
						cwd: "/bot",
						botChatId: "maple",
						device: "paired",
						status: "ready",
						unreadDone: false,
					},
				],
			});
			if (offline) {
				useRemoteStore.setState({
					state: { hosts: [{ deviceId: "paired", state: "offline" }] } as ReturnType<
						typeof useRemoteStore.getState
					>["state"],
				});
			}
			edit(draft);
		});
		await act(async () => send());
		if (draft.startsWith("/")) await act(async () => chunk.arrive());
		expect(prompt).not.toHaveBeenCalled();
		expect(text).toBe(draft);
		expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.homeOnly"));
	});

	it("runs once the registry is here, as one send", async () => {
		await act(async () => send());
		await act(async () => send());
		expect(loadCommandMenu).toHaveBeenCalledTimes(1);
		expect(openShareSession).not.toHaveBeenCalled();
		expect(text).toBe("/share");
		await act(async () => chunk.arrive());
		expect(openShareSession).toHaveBeenCalledTimes(1);
		expect(prompt).not.toHaveBeenCalled();
		expect(text).toBe("");
	});

	it("does not run when the draft changed meanwhile", async () => {
		await act(async () => send());
		await act(async () => edit("/share now"));
		await act(async () => chunk.arrive());
		expect(openShareSession).not.toHaveBeenCalled();
		expect(text).toBe("/share now");
	});

	it("stays in the field when the registry will not load, and says so", async () => {
		await act(async () => send());
		await act(async () => chunk.fail(new Error("offline")));
		expect(text).toBe("/share");
		expect(prompt).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts).toHaveLength(1);
	});
});
