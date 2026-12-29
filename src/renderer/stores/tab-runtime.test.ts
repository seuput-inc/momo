import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { AgentMessage, RpcCommand, RpcResponse } from "../../shared/rpc-types";
import { sendWithReceipt } from "../lib/prompt-delivery";
import { createTabRpc } from "../lib/tab-rpc";
import { type ComposerStore, useComposerStore } from "./composer";
import { type MessagesStore, useMessagesStore } from "./messages";
import type { ModelStore } from "./model";
import type { QueueStore } from "./queue";
import type { SessionStore } from "./session";
import {
	deleteSessionRuntime,
	sessionRuntimeStore,
	setFocusedSessionRuntime,
	withSessionRuntime,
} from "./session-runtime-context";
import { installTabReadyGate, READY_WAIT_CAP_MS } from "./tab-ready-gate";
import { createTabRuntime, holdTurnCommands, replaceTabRuntime } from "./tab-runtime";
import type { ToolsStore } from "./tools";

beforeAll(() => {
	(globalThis as { window?: unknown }).window = {
		omp: {
			rpc: {
				commandForTab: vi.fn(
					async (_tabId: string, command: RpcCommand): Promise<RpcResponse> => ({
						type: "response",
						command: command.type,
						success: true,
						data: {},
					}),
				),
			},
		},
	};
});

afterEach(() => {
	vi.restoreAllMocks();
	deleteSessionRuntime("tab-a");
	deleteSessionRuntime("tab-b");
	setFocusedSessionRuntime(null);
});

function toolMessages(path: string, result: string): AgentMessage[] {
	return [
		{
			role: "assistant",
			content: [{ type: "toolCall", id: "shared-id", name: "read", arguments: { path } }],
			timestamp: 1,
		},
		{
			role: "toolResult",
			toolCallId: "shared-id",
			toolName: "read",
			content: [{ type: "text", text: result }],
			isError: false,
			timestamp: 2,
		},
	];
}

it("holds an immediate prompt while Run loads the speed controls for the first time", async () => {
	const runtime = createTabRuntime("tab-a");
	const sent = vi
		.mocked(window.omp.rpc.commandForTab)
		.mockClear()
		.mockResolvedValueOnce({
			type: "response",
			command: "set_fast_mode",
			success: true,
			data: { enabled: true, active: true },
		});
	const pick = sessionRuntimeStore<ModelStore>("tab-a", "model")!.getState().setSpeedMode("fast");
	const next = runtime.command({ type: "prompt", message: "next" });
	expect(sent).not.toHaveBeenCalled();
	await Promise.all([pick, next]);
	expect(sent.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["set_fast_mode", "prompt"]);
});

describe("tab session runtimes", () => {
	it("does not request model roles on a native session even when another session is focused", async () => {
		const native = createTabRuntime("tab-a");
		const stock = createTabRuntime("tab-b");
		setFocusedSessionRuntime("tab-b");
		sessionRuntimeStore<ModelStore>("tab-a", "model")!.setState({ nativeBackend: true });
		const sent = vi.mocked(window.omp.rpc.commandForTab).mockClear();
		const request = { type: "get_model_roles", compact: true } as const;
		expect(await native.command(request)).toMatchObject({ success: true, data: { roles: [] } });
		await native.command({ type: "agent_control_review", live: true });
		expect(sent).not.toHaveBeenCalled();
		await stock.command(request);
		expect(sent).toHaveBeenCalledWith("tab-b", request, undefined);
	});

	it("keeps drafts, transcripts, and overlapping tool-call ids isolated per visible session", () => {
		createTabRuntime("tab-a");
		createTabRuntime("tab-b");
		const composerA = sessionRuntimeStore<ComposerStore>("tab-a", "composer")!;
		const composerB = sessionRuntimeStore<ComposerStore>("tab-b", "composer")!;
		const messagesA = sessionRuntimeStore<MessagesStore>("tab-a", "messages")!;
		const messagesB = sessionRuntimeStore<MessagesStore>("tab-b", "messages")!;
		const toolsA = sessionRuntimeStore<ToolsStore>("tab-a", "tools")!;
		const toolsB = sessionRuntimeStore<ToolsStore>("tab-b", "tools")!;

		composerA.getState().setDraft("draft A");
		composerB.getState().setDraft("draft B");
		messagesA.getState().appendMessage({ role: "user", content: "message A", timestamp: 1 });
		messagesB.getState().appendMessage({ role: "user", content: "message B", timestamp: 1 });
		toolsA.getState().hydrateMessages(toolMessages("/a", "result A"));
		toolsB.getState().hydrateMessages(toolMessages("/b", "result B"));

		expect(withSessionRuntime("tab-a", () => useComposerStore.getState().draft)).toBe("draft A");
		expect(withSessionRuntime("tab-b", () => useComposerStore.getState().draft)).toBe("draft B");
		expect(messagesA.getState().messages[0]?.content).toBe("message A");
		expect(messagesB.getState().messages[0]?.content).toBe("message B");
		expect(toolsA.getState().finishedTools.get("shared-id")).toMatchObject({
			args: { path: "/a" },
			result: { content: [{ type: "text", text: "result A" }] },
		});
		expect(toolsB.getState().finishedTools.get("shared-id")).toMatchObject({
			args: { path: "/b" },
			result: { content: [{ type: "text", text: "result B" }] },
		});
	});
});

describe("scoped store subscribe", () => {
	it("follows focus switches silently — no synthetic cross-store call, no stale-store leak", () => {
		createTabRuntime("tab-a");
		createTabRuntime("tab-b");
		setFocusedSessionRuntime("tab-a");
		const seen: string[] = [];
		const unsubscribe = useMessagesStore.subscribe(state => {
			const last = state.lastAppended[0];
			if (last) seen.push(String(last.content));
		});

		// A focus switch must NOT synthesize a (newState, oldState) listener
		// call — diffing subscribers (voice auto-speak) would read the newly
		// focused tab's history as a fresh transition.
		setFocusedSessionRuntime("tab-b");
		expect(seen).toEqual([]);

		// Updates from the newly focused store flow...
		sessionRuntimeStore<MessagesStore>("tab-b", "messages")!
			.getState()
			.appendMessage({ role: "user", content: "b-1", timestamp: 1 });
		expect(seen).toEqual(["b-1"]);

		// ...while the abandoned store no longer reaches the listener.
		sessionRuntimeStore<MessagesStore>("tab-a", "messages")!
			.getState()
			.appendMessage({ role: "user", content: "a-1", timestamp: 2 });
		expect(seen).toEqual(["b-1"]);

		// Cleanup detaches from whichever store is currently followed.
		unsubscribe();
		sessionRuntimeStore<MessagesStore>("tab-b", "messages")!
			.getState()
			.appendMessage({ role: "user", content: "b-2", timestamp: 3 });
		expect(seen).toEqual(["b-1"]);
	});
});

it("rejects late snapshots after an in-place session replacement and tab closure", async () => {
	const runtime = createTabRuntime("tab-a");
	const state = sessionRuntimeStore<SessionStore>("tab-a", "session")!;
	state.setState({ sessionId: "old-session" });
	const first = Promise.withResolvers<RpcResponse>();
	const second = Promise.withResolvers<RpcResponse>();
	const spy = vi
		.spyOn(window.omp.rpc, "commandForTab")
		.mockReturnValueOnce(first.promise)
		.mockReturnValueOnce(second.promise);
	try {
		const old = runtime.command({ type: "get_settings" });
		state.setState({ sessionId: "replacement" });
		first.resolve({ type: "response", command: "get_settings", success: true, data: { values: { old: true } } });
		expect(await old).toMatchObject({ success: false });
		const closing = runtime.command({ type: "get_state" });
		deleteSessionRuntime("tab-a");
		second.resolve({ type: "response", command: "get_state", success: true, data: {} });
		expect(await closing).toMatchObject({ success: false });
		expect(state.getState().sessionId).toBe("replacement");
	} finally {
		spy.mockRestore();
	}
});

it("does not deliver an old view's command to the replacement session", async () => {
	const old = createTabRuntime("tab-a");
	const replacement = replaceTabRuntime("tab-a");
	let enabled = false;
	vi.spyOn(window.omp.rpc, "commandForTab").mockImplementation(async (_tabId, command) => {
		if (command.type === "set_setting") enabled = command.value === true;
		return { type: "response", command: command.type, success: true, data: {} };
	});

	expect(await old.command({ type: "set_setting", path: "compaction.enabled", value: true })).toMatchObject({
		success: false,
	});
	expect(enabled).toBe(false);
	expect(await replacement.command({ type: "set_setting", path: "compaction.enabled", value: true })).toMatchObject({
		success: true,
	});
	expect(enabled).toBe(true);
});

it("preserves a committed session change acknowledgement when its metadata arrives before the response", async () => {
	const runtime = createTabRuntime("tab-a");
	vi.spyOn(window.omp.rpc, "commandForTab").mockImplementation(async (_tabId, command) => {
		if (command.type === "new_session") {
			replaceTabRuntime("tab-a");
			sessionRuntimeStore<SessionStore>("tab-a", "session")?.setState({ sessionId: "committed-session" });
		}
		return { type: "response", command: command.type, success: true, data: { cancelled: false } };
	});

	expect(await runtime.command({ type: "new_session" })).toMatchObject({ success: true, data: { cancelled: false } });
	expect(sessionRuntimeStore<SessionStore>("tab-a", "session")?.getState().sessionId).toBe("committed-session");
});

it.each([
	["new_session", {}, true],
	["new_session", { cancelled: true }, false],
	["switch_session", {}, false],
] as const)("knows whether the session %s brought (%o) has a history to wait for (#996)", async (type, data, read) => {
	const runtime = createTabRuntime("tab-a");
	const answer = Promise.withResolvers<void>();
	vi.spyOn(window.omp.rpc, "commandForTab").mockImplementation(async (_tabId, command) => {
		await answer.promise;
		return { type: "response", command: command.type, success: true, data };
	});
	const sent = runtime.command(type === "new_session" ? { type } : { type, sessionPath: "/s/b.jsonl" });
	const historyRead = () => sessionRuntimeStore<MessagesStore>("tab-a", "messages")?.getState().historyRead;
	// A cancelled one keeps its session, so whatever replaces the runtime comes later (a restart). The others' new
	// session is named by a status push before the answer.
	if ("cancelled" in data) {
		answer.resolve();
		await sent;
		replaceTabRuntime("tab-a");
	} else {
		await Promise.resolve();
		replaceTabRuntime("tab-a");
		answer.resolve();
		await sent;
	}
	expect(historyRead()).toBe(read);
});

it("bounds the whole model handoff and never dispatches a timed-out turn", async () => {
	vi.useFakeTimers();
	const runtime = createTabRuntime("tab-a");
	const handoff = Promise.withResolvers<void>();
	const sent = vi.spyOn(window.omp.rpc, "commandForTab").mockClear();
	holdTurnCommands("tab-a", handoff.promise);
	try {
		const failed = expect(createTabRpc(runtime.command).prompt("once")).rejects.toThrow("sidecar_not_ready");
		await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS);
		await failed;
		handoff.resolve();
		await vi.advanceTimersByTimeAsync(0);
		expect(sent).not.toHaveBeenCalled();
	} finally {
		handoff.resolve();
		vi.useRealTimers();
	}
});

it.each(["prompt", "steer", "follow_up"] as const)(
	"starts the %s receipt clock only when the runtime releases the turn",
	async type => {
		vi.useFakeTimers();
		const runtime = createTabRuntime("tab-a");
		const rpc = createTabRpc(runtime.command);
		const pending = sessionRuntimeStore<MessagesStore>("tab-a", "messages")!.getState().noteOwnSend("once", []);
		const queue = sessionRuntimeStore<QueueStore>("tab-a", "queue")!;
		const handoff = Promise.withResolvers<void>();
		const ready = Promise.withResolvers<void>();
		const reply = Promise.withResolvers<RpcResponse>();
		const sent = vi.spyOn(window.omp.rpc, "commandForTab").mockClear().mockReturnValueOnce(reply.promise);
		const settled = vi.fn();
		holdTurnCommands("tab-a", handoff.promise);
		installTabReadyGate(() => ready.promise);
		try {
			const sending = sendWithReceipt({
				queue,
				pending,
				lane: type === "follow_up" ? "followUp" : "steering",
				request: () => (type === "follow_up" ? rpc.followUp("once") : rpc[type]("once")),
			});
			void sending.then(settled, settled);
			await vi.advanceTimersByTimeAsync(31_000);
			handoff.resolve();
			await vi.advanceTimersByTimeAsync(31_000);
			expect(sent).not.toHaveBeenCalled();
			expect(settled).not.toHaveBeenCalled();
			ready.resolve();
			await vi.advanceTimersByTimeAsync(29_999);
			expect(sent).toHaveBeenCalledTimes(1);
			expect(settled).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(1);
			await expect(sending).rejects.toThrow("Prompt receipt timed out");
		} finally {
			handoff.resolve();
			ready.resolve();
			installTabReadyGate(() => null);
			vi.useRealTimers();
		}
	},
);

it.each(["prompt", "steer", "follow_up"] as const)(
	"keeps an accepted %s receipt when a recovered session changes id",
	async type => {
		const runtime = createTabRuntime("tab-a");
		const state = sessionRuntimeStore<SessionStore>("tab-a", "session")!;
		state.setState({ sessionId: "before" });
		const accepted = { type: "response", command: type, success: true } as const;
		vi.spyOn(window.omp.rpc, "commandForTab").mockImplementationOnce(async () => {
			state.setState({ sessionId: "after" });
			return accepted;
		});
		expect(await runtime.command({ type, message: "sent once" })).toEqual(accepted);
	},
);
