import { parseHTML } from "linkedom";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { AgentMessage, RpcCommand } from "../../../shared/rpc-types";
import type { MessagesStore } from "../../stores/messages";
import {
	deleteSessionRuntime,
	SessionRuntimeProvider,
	sessionRuntimeStore,
} from "../../stores/session-runtime-context";
import type { SubagentsStore } from "../../stores/subagents";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { createDomRoot, dispatch, mountWithI18n } from "../../test-support/dom-fixture";
import type * as Chat from "./ChatStream";

const loadChat = vi.hoisted(() => vi.fn(() => Promise.resolve()));
vi.mock("./ChatStream", async original => {
	await loadChat();
	return original<typeof Chat>();
});

const tab = "owner";
const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
const { createRoot } = await import("react-dom/client");
const { LiveAgents } = await import("../agents/LiveAgents");
const { SubagentPanel } = await import("../panels/SubagentPanel");

afterEach(() => {
	deleteSessionRuntime(tab);
	Reflect.deleteProperty(window, "omp");
	vi.useRealTimers();
});

it("leaves closed views cold and shows the held exchange in its own runtime while the work cards load", async () => {
	// Count the open's journal read independently of a running agent's periodic follow.
	vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
	const messages: AgentMessage[] = [
		{ role: "user", content: "Held request", timestamp: 1 },
		{
			role: "assistant",
			content: [{ type: "toolCall", name: "read", id: "r", arguments: { path: "README.md" } }],
			timestamp: 2,
		},
		{ role: "toolResult", toolCallId: "r", toolName: "read", content: "Raw tool output", timestamp: 3 },
		{ role: "assistant", content: "Held reply", timestamp: 4 },
	];
	const commandForTab = vi.fn(async (_tabId: string, command: RpcCommand) => ({
		type: "response",
		command: command.type,
		success: true,
		data: { messages: command.type === "get_subagent_messages" && !command.fromByte ? messages : [], nextByte: 42 },
	}));
	Object.assign(window, { omp: { rpc: { commandForTab } } });
	const runtime = ensureTabRuntime(tab);
	const agents = sessionRuntimeStore<SubagentsStore>(tab, "subagents")!.getState();
	agents.setSnapshots([{ id: "a", index: 1, agent: "scout", status: "running", lastUpdate: Date.now() }]);
	await agents.transcripts.read("a");
	sessionRuntimeStore<MessagesStore>(tab, "messages")!.setState({ streamingText: "Owner stream" });

	const { root, container } = createDomRoot(document, createRoot);
	const requested = Promise.withResolvers<void>();
	const pending = Promise.withResolvers<void>();
	try {
		await mountWithI18n(
			root,
			<SessionRuntimeProvider runtime={runtime}>
				<LiveAgents />
				<SubagentPanel subagent={null} />
			</SessionRuntimeProvider>,
		);
		await act(async () => vi.dynamicImportSettled());
		expect(loadChat).not.toHaveBeenCalled();
		loadChat.mockImplementationOnce(() => {
			requested.resolve();
			return pending.promise;
		});
		await dispatch(
			document.querySelector("button[aria-label='View messages']")!,
			new Event("click", { bubbles: true }),
		);
		await requested.promise;
		const sheet = document.querySelector('[role="dialog"]')!;
		const scroll = sheet.querySelector(".omp-transcript-scroll");
		const input = sheet.querySelector("[data-subagent-steer] textarea");
		expect(input).not.toBeNull();
		expect(scroll?.textContent).toContain("Held request");
		expect(scroll?.textContent).toContain("Held reply");
		expect(scroll?.textContent).not.toMatch(/Owner stream|Raw tool output/);
		expect(scroll?.querySelector(".omp-execution-group")).toBeNull();
		await act(async () => {
			pending.resolve();
			await vi.dynamicImportSettled();
		});
		expect(sheet.querySelector(".omp-transcript-scroll")).toBe(scroll);
		expect(sheet.querySelector("[data-subagent-steer] textarea")).toBe(input);
		expect(scroll?.querySelector(".omp-execution-group")).not.toBeNull();
		expect(scroll?.textContent).not.toContain("Owner stream");
		expect(
			commandForTab.mock.calls.flatMap(([, command]) =>
				command.type === "get_subagent_messages" ? [command.fromByte] : [],
			),
		).toEqual([0, 42]);
	} finally {
		pending.resolve();
		await act(async () => root.unmount());
		container.remove();
	}
});
