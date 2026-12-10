/**
 * The owner's bot chat (9 Dec 2026, Antigravity): a question, then worker mail woke the chat again and again
 * (`momo-mail` → tools → `NO_REPLY`, `NO_REPLY` alone, a report arriving while the previous wake still ran), and the
 * last wake did its work and answered. The core shows each mail as it arrives, outside every run (`show_mail`), so no
 * `agent_end` names it, and the end of the next run dropped it with its delivered live rows: the wakes ran together
 * under the first one's card until a reload, which read another order again (the mail that came mid-wake sat above
 * that wake's later work). Every wake keeps its mail row and its own card, its answer reads under its work and above
 * the person's next question, live and reloaded alike.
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

const ANSWER = "문서 R3 (#104, PR #216) test 병합 완료";
const FOLLOW_UP = "언제되는거야";
const FOLLOW_UP_ANSWER = "Round 3는 이미 전부 완료되어 test에 병합되었습니다";

/** The person's question and its answer, already on screen when the mail starts coming. */
const question = {
	role: "user",
	entryId: id(),
	content: [{ type: "text", text: "문서 R3 지금 어디까지 진행됐어?" }],
	timestamp: at,
} as AgentMessage;
const reply = {
	role: "assistant",
	entryId: id(),
	content: [{ type: "text", text: "워커를 깨웠습니다" }],
	stopReason: "end_turn",
	timestamp: at + 1,
} as AgentMessage;

/**
 * 00:26 mail → stop + open, NO_REPLY; 01:00 mail → read, NO_REPLY; 01:00 mail → NO_REPLY, and while that wake still
 * runs the 01:01 mail comes → NO_REPLY; 01:35 done mail → six tools and the report; 01:40 the person asks again.
 */
function timeline() {
	const m1 = mail("m1", at + 60_000);
	const w1 = run(at + 60_001, ["mcp_momo_momo_session_stop", "mcp_momo_momo_session_open"], "NO_REPLY");
	const m2 = mail("m2", at + 2_100_000);
	const w2 = run(at + 2_100_001, ["read"], "NO_REPLY");
	const m3 = mail("m3", at + 2_160_000);
	const w3 = run(at + 2_160_001, [], "NO_REPLY");
	const m4 = mail("m4", at + 2_160_500);
	const w4 = run(at + 2_161_000, [], "NO_REPLY");
	const m5 = mail("m5", at + 4_200_000, "done");
	const tools = ["File", "File", "bash", "mcp_momo_momo_item", "mcp_momo_momo_item", "mcp_momo_momo_session_stop"];
	const w5 = run(at + 4_200_001, tools, ANSWER);
	const ask = {
		role: "user",
		entryId: id(),
		content: [{ type: "text", text: FOLLOW_UP }],
		timestamp: at + 4_500_000,
	} as AgentMessage;
	const w6 = run(at + 4_500_001, [], FOLLOW_UP_ANSWER, ask);
	const live: AgentSessionEvent[][] = [
		[...shown(m1), ...w1.frames, ...end(w1)],
		[...shown(m2), ...w2.frames, ...end(w2)],
		// The 01:01 report arrives while the 01:00 wake still works: shown at once, its own wake runs next.
		[...shown(m3), ...w3.frames.slice(0, 2), ...shown(m4), ...w3.frames.slice(2), ...end(w3)],
		[...w4.frames, ...end(w4)],
		[...shown(m5), ...w5.frames, ...end(w5)],
		[...w6.frames, ...end(w6)],
	];
	// The core's transcript in its order: each mail above the wake it starts, one shown mid-wake under that wake's work.
	const transcript = [
		question,
		reply,
		m1,
		...w1.committed,
		m2,
		...w2.committed,
		m3,
		...w3.committed,
		m4,
		...w4.committed,
		m5,
		...w5.committed,
		...w6.committed,
	];
	return { live, transcript };
}

const text = () => host.textContent ?? "";
const cards = () => host.querySelectorAll("section.omp-execution-group").length;
/** Mail rows that hold the wake they started (#294): its card draws inside the opened mail, not as a row of its own. */
const foldedWakes = () => host.querySelectorAll("[data-agent-mail][data-mail-work='done']").length;
const mailRows = () => useMessagesStore.getState().messages.filter(message => message.customType === "momo.mail");

function expectTimeline(): void {
	const shownText = text();
	expect(shownText).toContain(ANSWER);
	expect(shownText).toContain(FOLLOW_UP);
	expect(shownText).toContain(FOLLOW_UP_ANSWER);
	expect(shownText).not.toContain("NO_REPLY");
	// The report reads above the person's next question, its answer under that question.
	expect(shownText.indexOf(ANSWER)).toBeLessThan(shownText.indexOf(FOLLOW_UP));
	expect(shownText.indexOf(FOLLOW_UP)).toBeLessThan(shownText.indexOf(FOLLOW_UP_ANSWER));
	// Every mail keeps its row, in the order the core keeps it, and the row shows.
	expect(mailRows().map(message => message.entryId)).toEqual([1, 2, 3, 4, 5].map(n => `momo-mail:m${n}`));
	const reports = [1, 2, 3, 4, 5].map(n => shownText.indexOf(`m${n} report`));
	expect(reports.every(at => at >= 0)).toBe(true);
	expect(reports).toEqual([...reports].sort((a, b) => a - b));
	expect(reports[4]).toBeLessThan(shownText.indexOf(ANSWER));
}

describe("background mail wakes after NO_REPLY", () => {
	it.each([
		["a bot chat", true],
		["a plain chat", false],
	])("keep every wake, its mail and the report that answers, live and after a reload, in %s", async (_, botChat) => {
		entry = 2;
		const { live, transcript } = timeline();
		served = [question, reply];
		await open(botChat);
		for (const batch of live) await play(batch);
		expect(useSessionStore.getState().isStreaming).toBe(false);
		// What the live window holds is the core's transcript, row for row.
		expect(useMessagesStore.getState().messages.map(message => message.entryId)).toEqual(
			transcript.map(message => message.entryId),
		);
		expect(useMessagesStore.getState().liveMessages).toEqual([]);
		expectTimeline();
		const liveCards = foldedWakes();
		// The first wake's two tools and the report's six are each their own card, never one card under 00:26 (a bot
		// chat folds the quiet wake's lone lookup with its NO_REPLY; a plain chat keeps its card). Each card is its
		// mail's (#294): folded into that mail's row, none draws a "Worked for" row of its own.
		expect(liveCards).toBe(botChat ? 2 : 3);
		expect(cards()).toBe(0);
		const liveText = text();

		served = transcript;
		await act(async () => hydrateSession());
		expectTimeline();
		expect(foldedWakes()).toBe(liveCards);
		expect(cards()).toBe(0);
		expect(text()).toBe(liveText);
	});
});
