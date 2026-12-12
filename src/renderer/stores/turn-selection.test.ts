import { afterEach, describe, expect, it, vi } from "vitest";
import type { RpcCommand } from "../../shared/rpc-types";
import type { ModelStore } from "./model";
import type { SessionStore } from "./session";
import { deleteSessionRuntime, sessionRuntimeStore } from "./session-runtime-context";
import { createTabRuntime, replaceTabRuntime } from "./tab-runtime";
import { queueTurnSelection } from "./turn-selection";

const id = "turn-selection";
const model = { provider: "openai", id: "next" };

function runningTab() {
	const rpc = vi.fn(async (_tabId: string, command: RpcCommand) => ({
		type: "response",
		command: command.type,
		success: true,
		data: command.type === "set_thinking_level" ? { thinkingLevel: "high", thinkingConfigured: "high" } : {},
	}));
	vi.stubGlobal("window", { omp: { rpc: { commandForTab: rpc } } });
	const runtime = createTabRuntime(id);
	const session = sessionRuntimeStore<SessionStore>(id, "session")!;
	session.setState({ sessionId: "original", isStreaming: true, status: "ready" });
	return { runtime, session, rpc };
}

afterEach(() => {
	deleteSessionRuntime(id);
	vi.unstubAllGlobals();
});

describe("turn selection", () => {
	it("delivers an instruction during the current turn while a model change is pending", async () => {
		const { runtime, session, rpc } = runningTab();
		const apply = vi.fn(async () => true);
		queueTurnSelection(id, { target: { model, nativeBackend: true, apply } });
		await runtime.command({ type: "steer", message: "now" });
		expect(rpc).toHaveBeenCalledWith(id, { type: "steer", message: "now" }, undefined);
		expect(apply).not.toHaveBeenCalled();
		session.setState({ isStreaming: false });
		await vi.waitFor(() => expect(apply).toHaveBeenCalledOnce());
	});

	it.each(["prompt", "steer", "follow_up"] as const)(
		"holds %s through model and effort settlement but allows state probes",
		async type => {
			const { session, runtime, rpc } = runningTab();
			const handshake = Promise.withResolvers<boolean>();
			const apply = vi.fn(() => handshake.promise);
			queueTurnSelection(id, { target: { model, nativeBackend: true, apply } });
			queueTurnSelection(id, { effort: "high" });
			session.setState({ isStreaming: false, isCompacting: true });
			await Promise.resolve();
			expect(apply).not.toHaveBeenCalled();
			session.setState({ isCompacting: false });
			const sent = runtime.command({ type, message: "next" });
			await runtime.command({ type: "get_state", brief: true });
			expect(apply).toHaveBeenCalledTimes(1);
			expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["get_state"]);
			handshake.resolve(true);
			await sent;
			expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["get_state", "set_thinking_level", type]);
			expect(sessionRuntimeStore<ModelStore>(id, "model")?.getState()).toMatchObject({
				nextTurn: null,
				thinkingConfigured: "high",
			});
		},
	);
	it("does not miss a host ready reading that overtakes a busy reply", async () => {
		const { session, runtime, rpc } = runningTab();
		const settling = Promise.withResolvers<"busy">();
		const apply = vi
			.fn<() => Promise<boolean | "busy">>()
			.mockReturnValueOnce(settling.promise)
			.mockResolvedValue(true);
		queueTurnSelection(id, { target: { model, nativeBackend: true, apply } });
		session.setState({ isStreaming: false });
		await Promise.resolve();
		expect(apply).toHaveBeenCalledOnce();
		session.setState({ runStatusVersion: 1 });
		queueTurnSelection(id, { effort: "high" });
		settling.resolve("busy");
		await runtime.command({ type: "prompt", message: "next" });
		expect(apply).toHaveBeenCalledTimes(2);
		expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["set_thinking_level", "prompt"]);
	});
	it("drops a queued switch when the tab is reopened before the idle batch settles", async () => {
		const { session, rpc } = runningTab();
		const apply = vi.fn(async () => true);
		queueTurnSelection(id, { target: { model, nativeBackend: true, apply } });
		queueTurnSelection(id, { effort: "high" });
		session.setState({ isStreaming: false });
		const replacement = replaceTabRuntime(id);
		await replacement.command({ type: "get_state" });
		expect(sessionRuntimeStore<ModelStore>(id, "model")?.getState().nextTurn).toBeNull();
		expect(apply).not.toHaveBeenCalled();
		expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["get_state"]);
	});
	it("ignores a transient end inside a retry batch and never sends effort to a rejected destination", async () => {
		const { session, runtime, rpc } = runningTab();
		const apply = vi.fn(async () => false);
		queueTurnSelection(id, { target: { model, nativeBackend: true, apply } });
		queueTurnSelection(id, { effort: "high" });
		session.setState({ isStreaming: false });
		session.setState({ isStreaming: true });
		await runtime.command({ type: "get_state" });
		expect(apply).not.toHaveBeenCalled();
		session.setState({ isStreaming: false });
		await runtime.command({ type: "prompt", message: "next" });
		expect(apply).toHaveBeenCalledOnce();
		expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["get_state", "prompt"]);
	});
});
