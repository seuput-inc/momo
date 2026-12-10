/**
 * A session's mail and the run it woke share one row (#294): the coordinator handles each worker report with tools and
 * often a bare `NO_REPLY`, and each of those runs drew a "Worked for 0s · 1 tool" line of its own under its mail, two
 * rows a report. The run's card now draws inside its mail's row: the folded line says the run works or how many tools
 * it used, the opened mail shows the report and the card under it. Words the run says stay their own row.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { Bot } from "../../../shared/bots";
import type { AgentMessage, AgentSessionEvent, RpcCommand, RpcResponse } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { type SessionTab, useTabsStore } from "../../stores/tabs";
import { useTodoStore } from "../../stores/todo";
import { useToolsStore } from "../../stores/tools";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const browser = {
	matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
	requestAnimationFrame: (callback: FrameRequestCallback) => setTimeout(() => callback(0), 0),
	cancelAnimationFrame: (handle: number) => clearTimeout(handle),
	ResizeObserver: class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
};
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	...browser,
});
Object.assign(window, browser);

const { createRoot } = await import("react-dom/client");
const { ChatStream } = await import("./ChatStream");
const { useRpcEvents } = await import("../../hooks/use-rpc-events");
const { hydrateSession } = await import("../../hooks/session-hydration");
// A bot chat draws each mail row through `lazyChunk(() => import("./BotCards"))`: loaded here, before anything renders,
// so the live screen and the reloaded one both draw it. Left to the first render, how soon the import lands is the
// machine's: the live text was read before it did and the reload after it (CI, Run 48214403867).
await import("./bots/BotCards");

type Batch = (events: AgentSessionEvent[], tabId: string) => void;
let deliver: Batch = () => {};
/** The host's transcript a reload reads (`get_transcript_page`). */
let served: AgentMessage[] = [];
let root: Root | undefined;
let host: HTMLElement;

function respond(command: RpcCommand): RpcResponse {
	const data =
		command.type === "get_state"
			? { sessionId: "s1", cwd: "/bot", isStreaming: false, isCompacting: false, messageCount: 0, todoPhases: [] }
			: command.type === "get_transcript_page"
				? { messages: served, totalMessages: served.length, startIndex: 0, version: `v${served.length}` }
				: {};
	return { type: "response", command: command.type, success: true, data };
}

function installOmp(): void {
	const events = new Proxy(
		{},
		{
			get: (_target, key) =>
				key === "onTabBatch"
					? (callback: Batch) => {
							deliver = callback;
							return () => {};
						}
					: () => () => {},
		},
	);
	Object.assign(window, {
		omp: {
			events,
			rpc: { command: async (command: RpcCommand) => respond(command) },
			sidecar: { getStatus: async () => ({ status: "ready", cwd: "/bot" }) },
			sessions: { consumePendingOpen: async () => null },
			system: { notify: () => {} },
			prefs: { get: async () => null, set: async () => {} },
		},
	});
}

const bot = {
	id: "yuyu",
	name: "유유",
	folder: "/bot",
	home: "/bot/home.jsonl",
	sessions: ["/bot/home.jsonl"],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	lookAround: null,
	tidy: null,
	quiet: [],
	createdAt: "2026-12-01T00:00:00Z",
} as unknown as Bot;

function Window() {
	useRpcEvents();
	return <ChatStream />;
}

/** A bot chat when `botChat` (`useBotChat`: its tab's folder is a bot's), else a plain chat. */
async function open(botChat: boolean): Promise<void> {
	installOmp();
	if (botChat) {
		useBotsStore.setState({ state: { ...useBotsStore.getState().state, bots: [bot], items: [], remote: [] } });
		const tab = {
			id: "yuyu",
			cwd: "/bot",
			sessionPath: bot.home,
			status: "ready",
			kind: "agent",
			unreadDone: false,
		} as SessionTab;
		useTabsStore.setState({ tabs: [tab] });
		// The transcript reads the focused tab's bot (`useBotChat`); its stores stay the window's own here.
		setFocusedSessionRuntime(tab.id);
	}
	host = document.createElement("div") as unknown as HTMLElement;
	document.body.append(host as never);
	root = createRoot(host as unknown as Element);
	await act(async () =>
		root?.render(
			<I18nProvider>
				<Window />
			</I18nProvider>,
		),
	);
	await act(async () => hydrateSession());
}

async function play(events: AgentSessionEvent[]): Promise<void> {
	await act(async () => deliver(events, ""));
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	setFocusedSessionRuntime(null);
	document.body.innerHTML = "";
	served = [];
	deliver = () => {};
	useMessagesStore.getState().reset();
	useSessionStore.getState().reset();
	useToolsStore.getState().reset();
	useTodoStore.getState().reset();
	useTabsStore.getState().reset();
	useBotsStore.setState({ state: { ...useBotsStore.getState().state, bots: [], items: [], remote: [] } });
});

// ---- The timeline, as the core's transcript bridge sends it (agent_lane.rs, agent_lane/mail.rs) ----------------------

const at = Date.parse("2026-12-09T00:25:00+09:00");
let entry = 0;
const id = () => `a82b4cb7:e-${++entry}`;

function mail(key: string, ts: number, kind = "progress"): AgentMessage {
	return {
		role: "custom",
		customType: "momo.mail",
		display: true,
		details: { id: key, from: "worker", kind, text: `${key} report` },
		content: `<momo-mail from="worker" kind="${kind}">${key} report</momo-mail>`,
		timestamp: ts,
		entryId: `momo-mail:${key}`,
	} as AgentMessage;
}

/** `show_mail`: the row goes out on its own, committed by no run. */
const shown = (row: AgentMessage): AgentSessionEvent[] => [
	{ type: "message_start", message: row },
	{ type: "message_end", message: row },
];

interface Wake {
	frames: AgentSessionEvent[];
	committed: AgentMessage[];
}

/** One run: each tool a step and its result, then the closing words; `agent_end` commits them in order. */
function run(start: number, tools: string[], words: string, prompt?: AgentMessage): Wake {
	let ts = start;
	const frames: AgentSessionEvent[] = [{ type: "agent_start" }, { type: "turn_start" }];
	const committed: AgentMessage[] = [];
	if (prompt) {
		frames.push({ type: "message_start", message: prompt }, { type: "message_end", message: prompt });
		committed.push(prompt);
	}
	for (const name of tools) {
		const callId = `call-${++entry}`;
		const step = {
			role: "assistant",
			entryId: id(),
			content: [{ type: "toolCall", id: callId, name, arguments: {} }],
			stopReason: "toolUse",
			timestamp: ++ts,
		} as AgentMessage;
		const result = {
			role: "toolResult",
			entryId: id(),
			toolCallId: callId,
			toolName: name,
			content: [{ type: "text", text: `${name} ok` }],
			isError: false,
			timestamp: ++ts,
		} as AgentMessage;
		frames.push(
			{ type: "message_start", message: { ...step, content: [] } },
			{ type: "message_end", message: step },
			{ type: "turn_end" },
			{ type: "tool_execution_start", toolCallId: callId, toolName: name, args: {} },
			{ type: "tool_execution_end", toolCallId: callId, toolName: name, result: { content: result.content } },
			{ type: "message_start", message: result },
			{ type: "message_end", message: result },
			{ type: "turn_start" },
		);
		committed.push(step, result);
	}
	const last = {
		role: "assistant",
		entryId: id(),
		content: [{ type: "text", text: words }],
		stopReason: "end_turn",
		timestamp: ++ts,
	} as AgentMessage;
	frames.push(
		{ type: "message_start", message: { ...last, content: [] } },
		{ type: "message_end", message: last },
		{ type: "turn_end" },
	);
	committed.push(last);
	return { frames, committed };
}

const end = (wake: Wake): AgentSessionEvent[] => [{ type: "agent_end", messages: wake.committed } as AgentSessionEvent];

const shownText = () => host.textContent ?? "";
const standaloneCards = () =>
	[...host.querySelectorAll("section.omp-execution-group")].filter(card => !card.closest("[data-agent-mail]")).length;
const mailRow = (key: string) =>
	[...host.querySelectorAll("[data-agent-mail]")].find(row => row.textContent?.includes(`${key} report`));
const toggle = (key: string) => mailRow(key)?.querySelector("button") as unknown as { click: () => void } | undefined;

describe("a session's mail holds the run it woke (#294)", () => {
	it.each([
		["a bot chat", true],
		["a plain chat", false],
	])(
		"folds a NO_REPLY wake's card into its mail row, opening to the card, live and reloaded, in %s",
		async (_, botChat) => {
			entry = 100;
			const m1 = mail("m1", at + 1000, "question");
			const w1 = run(at + 1001, ["mcp_momo_momo_session_send", "mcp_momo_momo_item"], "NO_REPLY");
			served = [];
			await open(botChat);
			await play(shown(m1));
			// The run's first step is still in flight: the mail row says it works, no work card of its own.
			const firstStep = w1.frames.findIndex(frame => frame.type === "tool_execution_start");
			await play(w1.frames.slice(0, firstStep + 1));
			expect(mailRow("m1")?.getAttribute("data-mail-work")).toBe("live");
			expect(standaloneCards()).toBe(0);
			await play([...w1.frames.slice(firstStep + 1), ...end(w1)]);
			expect(useSessionStore.getState().isStreaming).toBe(false);
			const check = async () => {
				const row = mailRow("m1");
				expect(row?.getAttribute("data-mail-work")).toBe("done");
				expect(row?.querySelector("[data-mail-work-state]")?.textContent).toBe("2 tools");
				expect(standaloneCards()).toBe(0);
				expect(shownText()).not.toContain("NO_REPLY");
				// Folded, the row holds no card; opened, the report and the run's card under it.
				expect(row?.querySelector("section.omp-execution-group")).toBeNull();
				await act(async () => toggle("m1")?.click());
				const body = mailRow("m1")?.querySelector("[data-agent-mail-body]");
				expect(body?.textContent).toContain("m1 report");
				expect(body?.querySelector("[data-mail-work-card] section.omp-execution-group")).not.toBeNull();
				await act(async () => toggle("m1")?.click());
			};
			await check();
			served = [m1, ...w1.committed];
			await act(async () => hydrateSession());
			await check();
		},
	);

	it("folds a wake into the last of the mails delivered together, once, and keeps the run's answer its own row", async () => {
		entry = 200;
		const m1 = mail("m1", at + 1000);
		const m2 = mail("m2", at + 1001, "done");
		const w = run(at + 1002, ["read", "bash"], "두 보고 모두 확인했습니다");
		served = [];
		await open(false);
		await play([...shown(m1), ...shown(m2), ...w.frames, ...end(w)]);
		expect(mailRow("m1")?.getAttribute("data-mail-work")).toBeNull();
		expect(mailRow("m2")?.getAttribute("data-mail-work")).toBe("done");
		expect(host.querySelectorAll("[data-mail-work]").length).toBe(1);
		expect(standaloneCards()).toBe(0);
		const words = shownText();
		expect(words).toContain("두 보고 모두 확인했습니다");
		expect(words.indexOf("m2 report")).toBeLessThan(words.indexOf("두 보고 모두 확인했습니다"));
	});

	it("leaves a run the person asked for on its own card", async () => {
		entry = 300;
		const ask = {
			role: "user",
			entryId: id(),
			content: [{ type: "text", text: "확인해줘" }],
			timestamp: at,
		} as AgentMessage;
		const w = run(at + 1, ["read"], "확인했습니다", ask);
		served = [];
		await open(false);
		await play([...w.frames, ...end(w)]);
		expect(host.querySelectorAll("[data-mail-work]").length).toBe(0);
		expect(standaloneCards()).toBe(1);
	});
});
