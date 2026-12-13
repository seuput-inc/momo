/**
 * The transcript draws a prompt above the reply it started (the owner's report, 3 Dec 2026: on a paired desktop's
 * Antigravity tab "안녕하세요! 무엇을 도와드릴까요?" showed above "안녕"), here on a host whose core never delivered
 * the prompt and whose clock runs 30 s behind this window's.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentMessage, RpcCommand, RpcResponse } from "../../../shared/rpc-types";
import * as botHome from "../../hooks/use-bot-home-name";
import { I18nProvider } from "../../lib/i18n";
import { useFirstRunStore } from "../../stores/first-run";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { reportLatency } from "../../test-support/interaction-latency";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const browser = {
	matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
	requestAnimationFrame: () => 0,
	cancelAnimationFrame: () => {},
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

// Loaded after the DOM above is installed: react-dom and the transcript's modules read it as they load.
const { createRoot } = await import("react-dom/client");
const { ChatStream } = await import("./ChatStream");

const PROMPT = "안녕";
const REPLY = "안녕하세요! 무엇을 도와드릴까요?";

const command = vi.fn(
	async (sent: RpcCommand): Promise<RpcResponse> => ({
		type: "response",
		command: sent.type,
		success: true,
		data: null,
	}),
);

let root: Root | undefined;

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	vi.restoreAllMocks();
	useFirstRunStore.getState().reset();
	document.body.innerHTML = "";
	useMessagesStore.getState().reset();
	useSessionStore.getState().reset();
});

/** The chat's message texts, top to bottom, as drawn. */
async function drawnTexts(): Promise<string[]> {
	Object.assign(window, { omp: { rpc: { command } } });
	const host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
	await act(async () =>
		root?.render(
			<I18nProvider>
				<ChatStream />
			</I18nProvider>,
		),
	);
	const text = host.textContent ?? "";
	const userAt = [...text.matchAll(new RegExp(PROMPT, "g"))].map(match => match.index);
	const replyAt = [...text.matchAll(new RegExp(REPLY.replace(/[!?]/g, "\\$&"), "g"))].map(match => match.index);
	// "안녕" also starts the reply: every match of the prompt that is not the reply's own start is a prompt bubble.
	const prompts = userAt.filter(index => !replyAt.includes(index)).map(index => ({ index, text: PROMPT }));
	const replies = replyAt.map(index => ({ index, text: REPLY }));
	return [...prompts, ...replies].sort((a, b) => a.index - b.index).map(entry => entry.text);
}

describe("a prompt and the reply it started", () => {
	it("are drawn prompt first, once each, after the run commits the reply alone", async () => {
		const hostNow = Date.now() - 30_000;
		const echo: AgentMessage = {
			role: "user",
			content: [{ type: "text", text: PROMPT }],
			timestamp: Date.now(),
			optimistic: true,
			optimisticAfterEntryId: null,
		};
		useMessagesStore.getState().appendLiveMessage(echo);
		const reply: AgentMessage = { role: "assistant", content: [{ type: "text", text: REPLY }], timestamp: hostNow };
		useMessagesStore
			.getState()
			.applyEvents([
				{ type: "agent_start" },
				{ type: "message_start", message: { ...reply, content: [] } },
				{ type: "message_end", message: reply },
				{ type: "agent_end", isTerminal: true, messages: [{ ...reply, entryId: "agy:e-2" }] },
			]);

		expect(await drawnTexts()).toEqual([PROMPT, REPLY]);
	});
});

it("keeps the bot Home visible when the window has an open account setup step", async () => {
	vi.spyOn(botHome, "useBotHomeName").mockReturnValue("Maple");
	useFirstRunStore.setState({ phase: "connect" });
	useSessionStore.setState({ status: "ready" });
	await drawnTexts();
	expect(document.querySelector(".omp-empty-head")?.textContent).toBe("Maple Home chat");
	expect(document.querySelector(".omp-starter-card")).toBeNull();
});

it.runIf(process.env.MOMO_INTERACTION_PERF === "1")(
	"times rendering a pending local echo in the transcript",
	async () => {
		useMessagesStore.setState({
			messages: [
				{ role: "user", content: PROMPT, timestamp: 1 },
				{ role: "assistant", content: REPLY, timestamp: 2 },
			],
		});
		await drawnTexts();
		const samples: number[] = [];
		for (let i = 0; i < 105; i++) {
			const echo: AgentMessage = { role: "user", content: `pending ${i}`, timestamp: 3 + i, optimistic: true };
			const start = performance.now();
			await act(async () => useMessagesStore.getState().appendLiveMessage(echo));
			if (i >= 5) samples.push(performance.now() - start);
			expect(document.body.textContent).toContain(echo.content);
			await act(async () => useMessagesStore.getState().removeLiveMessage(echo));
		}
		reportLatency("Optimistic message to transcript DOM", samples);
	},
	30_000,
);
