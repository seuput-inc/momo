import { afterEach, describe, expect, it, vi } from "vitest";
import { ipcErrorCode } from "../../shared/ipc-error-codes";
import type { RpcCommand, RpcResponse } from "../../shared/rpc-types";
import { applyModelInfo, refreshModelState } from "../hooks/session-hydration";
import { errorMessage } from "../lib/error-detail";
import { loadLocale, setLanguageOverride } from "../lib/i18n";
import { modelEffortOptions } from "../lib/thinking-label";
import { type ModelStore, speedModeOptions } from "./model";
import type { SessionStore } from "./session";
import { deleteSessionRuntime, sessionRuntimeStore } from "./session-runtime-context";
import { READY_WAIT_CAP_MS } from "./tab-ready-gate";
import { beginModelRequest, createTabRuntime, replaceTabRuntime } from "./tab-runtime";
import { applyModelSelection, queueTurnSelection } from "./turn-selection";

const id = "turn-selection";
const model = { provider: "openai", id: "next" };

function runningTab() {
	const rpc = vi.fn(
		async (_tabId: string, command: RpcCommand): Promise<RpcResponse> => ({
			type: "response",
			command: command.type,
			success: true,
			data:
				command.type === "set_thinking_level"
					? { thinkingLevel: "high", thinkingConfigured: "high" }
					: command.type === "set_ultrafast_mode"
						? { enabled: true, active: true, ultrafast: true }
						: {},
		}),
	);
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
	it.each([
		["claude_code", ["low", "high", "max"], ["fast"]],
		["codex", ["low", "high", "xhigh"], ["fast", "ultrafast"]],
		["antigravity", ["low", "high"], []],
		["generic_pty", [], []],
		["omp", ["low", "high"], ["fast", "ultrafast"]],
	] as const)("uses the %s host's reported effort ladder and speed tiers", async (provider, levels, tiers) => {
		const { rpc } = runningTab();
		rpc.mockResolvedValueOnce({
			type: "response",
			command: "get_state",
			success: true,
			data: {
				backend: provider === "omp" ? { kind: "omp" } : { kind: "provider_cli", provider },
				availableThinkingLevels: levels,
				fastModeSupported: tiers.some(t => t === "fast"),
				ultrafastSupported: tiers.some(t => t === "ultrafast"),
			},
		});
		await refreshModelState(id);
		const state = sessionRuntimeStore<ModelStore>(id, "model")!.getState();
		expect(state.nativeBackend).toBe(provider !== "omp");
		expect(modelEffortOptions(state.availableThinkingLevels, state.nativeBackend)).toEqual(
			levels.length ? ["auto", ...levels] : [],
		);
		expect(speedModeOptions(state)).toEqual(["standard", ...tiers]);
	});

	it("keeps the prompt unsent if the reserved effort is refused", async () => {
		const { session, runtime, rpc } = runningTab();
		rpc.mockRejectedValueOnce(new Error("unsupported_level"));
		queueTurnSelection(id, { effort: "high" });
		session.setState({ isStreaming: false });
		await expect(runtime.command({ type: "prompt", message: "next" })).rejects.toThrow("model_selection_unconfirmed");
		expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["set_thinking_level"]);
	});

	it.each(["model", "speed"])("keeps a confirmed %s pick when an older state arrives", async kind => {
		const { rpc } = runningTab();
		const store = sessionRuntimeStore<ModelStore>(id, "model")!;
		const finish = Promise.withResolvers<void>();
		rpc.mockImplementationOnce(async () => {
			await finish.promise;
			return {
				type: "response",
				command: "get_state",
				success: true,
				data: { model: { ...model, id: "old" }, fastModeEnabled: false },
			};
		});
		const read = refreshModelState(id);
		if (kind === "model") applyModelInfo(model, id, { picked: true });
		else {
			rpc.mockResolvedValueOnce({
				type: "response",
				command: "set_fast_mode",
				success: true,
				data: { enabled: true, active: true },
			});
			await store.getState().setSpeedMode("fast");
		}
		finish.resolve();
		await read;
		if (kind === "model") expect(store.getState().model?.id).toBe("next");
		else expect(store.getState().fastModeEnabled).toBe(true);
	});

	it("keeps immediate sends behind speed and effort after an idle model change", async () => {
		const { session, runtime, rpc } = runningTab();
		session.setState({ isStreaming: false });
		const store = sessionRuntimeStore<ModelStore>(id, "model")!;
		const finish = Promise.withResolvers<boolean>();
		const pick = applyModelSelection(id, () => finish.promise);
		queueTurnSelection(id, { effort: "high" });
		const speed = store.getState().setSpeedMode("ultrafast");
		const sent = runtime.command({ type: "prompt", message: "next" });
		await Promise.resolve();
		expect(rpc).not.toHaveBeenCalled();
		finish.resolve(true);
		await Promise.all([pick, speed, sent]);
		expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["set_thinking_level", "set_ultrafast_mode", "prompt"]);
	});

	it("refuses an immediate prompt when switching back to Standard fails", async () => {
		const { session, runtime, rpc } = runningTab();
		session.setState({ isStreaming: false });
		const store = sessionRuntimeStore<ModelStore>(id, "model")!;
		store.setState({ fastModeEnabled: true, ultrafastEnabled: true });
		rpc.mockRejectedValueOnce(new Error("offline"));
		const speed = store.getState().toggleUltrafastMode();
		await expect(runtime.command({ type: "prompt", message: "next" })).rejects.toThrow("model_selection_unconfirmed");
		await speed;
		expect(rpc.mock.calls.map(([, cmd]) => cmd)).toEqual([{ type: "set_fast_mode", enabled: false }]);
		expect(store.getState().ultrafastEnabled).toBe(true);
	});

	it("requires confirmation of the requested speed before sending", async () => {
		const { session, runtime, rpc } = runningTab();
		session.setState({ isStreaming: false });
		const store = sessionRuntimeStore<ModelStore>(id, "model")!;
		rpc.mockResolvedValueOnce({
			type: "response",
			command: "set_ultrafast_mode",
			success: true,
			data: { enabled: true, active: true, ultrafast: false },
		});
		const speed = store.getState().setSpeedMode("ultrafast");
		await expect(runtime.command({ type: "prompt", message: "next" })).rejects.toThrow("model_selection_unconfirmed");
		await speed;
		expect(store.getState()).toMatchObject({ fastModeEnabled: true, ultrafastEnabled: false });
	});

	it("keeps the prompt behind a replacement tier while the first reply is in flight", async () => {
		const { session, runtime, rpc } = runningTab();
		session.setState({ isStreaming: false });
		const store = sessionRuntimeStore<ModelStore>(id, "model")!;
		const first = Promise.withResolvers<RpcResponse>();
		rpc.mockImplementationOnce(() => first.promise).mockResolvedValueOnce({
			type: "response",
			command: "set_ultrafast_mode",
			success: true,
			data: { enabled: true, active: true, ultrafast: true },
		});
		const fast = store.getState().setSpeedMode("fast");
		await Promise.resolve();
		const ultra = store.getState().setSpeedMode("ultrafast");
		const sent = runtime.command({ type: "prompt", message: "next" });
		expect(rpc).toHaveBeenCalledOnce();
		first.resolve({
			type: "response",
			command: "set_fast_mode",
			success: true,
			data: { enabled: true, active: true },
		});
		await Promise.all([fast, ultra, sent]);
		expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["set_fast_mode", "set_ultrafast_mode", "prompt"]);
		expect(store.getState().ultrafastEnabled).toBe(true);
	});

	it("ignores a late speed receipt after another viewer changed the selection", async () => {
		const { session, rpc } = runningTab();
		session.setState({ isStreaming: false });
		const store = sessionRuntimeStore<ModelStore>(id, "model")!;
		const started = Promise.withResolvers<void>();
		const reply = Promise.withResolvers<RpcResponse>();
		rpc.mockImplementationOnce(() => {
			started.resolve();
			return reply.promise;
		});
		const speed = store.getState().setSpeedMode("fast");
		await started.promise;
		store.setState({ modelPick: Symbol(), fastModeEnabled: true, ultrafastEnabled: true });
		reply.resolve({
			type: "response",
			command: "set_fast_mode",
			success: true,
			data: { enabled: true, active: true },
		});
		await speed;
		expect(store.getState().ultrafastEnabled).toBe(true);
	});

	it("does not overwrite an effort event from another viewer with a late receipt", async () => {
		const { session, runtime, rpc } = runningTab();
		session.setState({ isStreaming: false });
		const store = sessionRuntimeStore<ModelStore>(id, "model")!;
		const reply = Promise.withResolvers<RpcResponse>();
		rpc.mockImplementationOnce(() => reply.promise);
		queueTurnSelection(id, { effort: "high" });
		const sent = runtime.command({ type: "prompt", message: "next" });
		await Promise.resolve();
		expect(rpc).toHaveBeenCalledOnce();
		store.setState({ effortPick: Symbol(), thinkingConfigured: "low", thinkingLevel: "low" });
		reply.resolve({
			type: "response",
			command: "set_thinking_level",
			success: true,
			data: { thinkingLevel: "high", thinkingConfigured: "high" },
		});
		await expect(sent).rejects.toThrow("model_selection_unconfirmed");
		expect(store.getState().thinkingConfigured).toBe("low");
	});

	it("holds an effort picked while an idle model is switching until it commits", async () => {
		const { session, runtime, rpc } = runningTab();
		session.setState({ isStreaming: false });
		const finish = Promise.withResolvers<boolean>();
		const pick = applyModelSelection(id, () => finish.promise).catch(() => false);
		queueTurnSelection(id, { effort: "high" });
		const sent = runtime.command({ type: "prompt", message: "next" });
		await Promise.resolve();
		expect(rpc).not.toHaveBeenCalled();
		finish.resolve(true);
		await sent;
		expect(await pick).toBe(true);
		expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["set_thinking_level", "prompt"]);
	});

	it("does not carry an idle effort to an unrelated session using the same account and model", async () => {
		const { session, rpc } = runningTab();
		session.setState({ isStreaming: false });
		const finish = Promise.withResolvers<boolean>();
		const selection = { accountId: "account", modelId: model.id, subProvider: null };
		const pick = applyModelSelection(id, () => finish.promise, selection);
		queueTurnSelection(id, { effort: "high" });
		const replacement = replaceTabRuntime(id);
		sessionRuntimeStore<ModelStore>(id, "model")!.setState({ accountId: selection.accountId, model });
		const held = replacement.command({ type: "prompt", message: "next" });
		finish.resolve(true);
		expect(await pick).toBe(true);
		await expect(held).rejects.toThrow("model_selection_unconfirmed");
		expect(rpc).not.toHaveBeenCalled();
	});

	it.each([
		["ko", "모델을 다시 선택해 주세요."],
		["en", "Select the model again."],
	] as const)("explains an unconfirmed model selection in %s", async (lang, message) => {
		const { runtime, rpc } = runningTab();
		beginModelRequest(id);
		await loadLocale(lang);
		setLanguageOverride(lang);
		try {
			const error = await runtime.command({ type: "prompt", message: "keep" }).catch(error => error);
			expect(errorMessage(error)).toBe(message);
			expect(ipcErrorCode(error)).toBe("model_selection_unconfirmed");
			expect(rpc).not.toHaveBeenCalled();
		} finally {
			setLanguageOverride(null);
		}
	});

	it.each([{ type: "abort_and_prompt", message: "again" }, { type: "retry" }] as const)(
		"blocks $type during an unconfirmed model selection",
		async command => {
			const { runtime, rpc } = runningTab();
			beginModelRequest(id);
			await expect(runtime.command(command)).rejects.toThrow("model_selection_unconfirmed");
			expect(rpc).not.toHaveBeenCalled();
		},
	);

	it("reconfirms the displayed model after an unconfirmed model selection during a turn", async () => {
		const { runtime, session, rpc } = runningTab();
		beginModelRequest(id);
		const apply = vi.fn(async () => {
			beginModelRequest(id).settle(true);
			return true;
		});
		queueTurnSelection(id, { original: true, target: { model, nativeBackend: true, apply } });
		expect(apply).not.toHaveBeenCalled();
		session.setState({ isStreaming: false });
		await Promise.resolve();
		expect(apply).toHaveBeenCalledOnce();
		await runtime.command({ type: "prompt", message: "send" });
		expect(rpc).toHaveBeenCalledOnce();
	});

	it("retires a former picker's pending switch when the tab is revisited and another pick wins", async () => {
		const { session, runtime, rpc } = runningTab();
		session.setState({ isStreaming: false });
		const pending = Promise.withResolvers<boolean>();
		const publish = vi.fn();
		const old = applyModelSelection(id, async signal => {
			await pending.promise;
			if (!signal.aborted) publish("old");
			return true;
		}).catch(error => error);
		const held = runtime.command({ type: "prompt", message: "old" }).catch(error => error);
		await applyModelSelection(id, async () => {
			publish("new");
			return true;
		});
		pending.resolve(true);
		await old;
		expect(publish.mock.calls).toEqual([["new"]]);
		expect(ipcErrorCode(await held)).toBe("model_selection_unconfirmed");
		await runtime.command({ type: "prompt", message: "next" });
		expect(rpc.mock.calls.map(([, command]) => command)).toEqual([{ type: "prompt", message: "next" }]);
	});

	it.each([false, true])("holds a send after a busy reply until ready or expiry (ready=%s)", async ready => {
		vi.useFakeTimers();
		const { session, runtime, rpc } = runningTab();
		const state = sessionRuntimeStore<ModelStore>(id, "model")!;
		const apply = vi.fn<() => Promise<true | "busy">>().mockResolvedValueOnce("busy").mockResolvedValue(true);
		try {
			queueTurnSelection(id, { target: { model, nativeBackend: true, apply } });
			session.setState({ isStreaming: false });
			await vi.advanceTimersByTimeAsync(0);
			const held = runtime.command({ type: "prompt", message: "blocked" }).catch(error => error);
			session.setState({ sessionName: "unrelated" });
			await vi.advanceTimersByTimeAsync(0);
			expect(apply).toHaveBeenCalledOnce();
			expect(rpc).not.toHaveBeenCalled();
			if (ready) {
				session.setState({ runStatusVersion: 1 });
				expect((await held).success).toBe(true);
				expect(apply).toHaveBeenCalledTimes(2);
				expect(rpc).toHaveBeenCalledOnce();
				expect(state.getState().nextTurn).toBeNull();
				return;
			}
			await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS);
			expect(apply).toHaveBeenCalledOnce();
			expect(state.getState().nextTurn).toBeNull();
			expect(ipcErrorCode(await held)).toBe("model_selection_unconfirmed");
			expect(rpc).not.toHaveBeenCalled();
		} finally {
			state.setState({ nextTurn: null });
			vi.useRealTimers();
		}
	});

	it("expires the selection itself, refuses its waiting turn and ignores its late reply", async () => {
		vi.useFakeTimers();
		const { session, runtime, rpc } = runningTab();
		const stalled = Promise.withResolvers<boolean>();
		const next = Promise.withResolvers<boolean>();
		const latest = vi.fn(() => next.promise);
		const state = sessionRuntimeStore<ModelStore>(id, "model")!;
		try {
			queueTurnSelection(id, { target: { model, nativeBackend: true, apply: () => stalled.promise } });
			queueTurnSelection(id, { effort: "high" });
			session.setState({ isStreaming: false });
			await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS - 100);
			const refused = runtime.command({ type: "prompt", message: "abandoned" }).catch(error => error);
			await vi.advanceTimersByTimeAsync(100);
			expect(state.getState().nextTurn).toBeNull();
			expect(ipcErrorCode(await refused)).toBe("model_selection_unconfirmed");
			queueTurnSelection(id, { target: { model, nativeBackend: true, apply: latest } }, true);
			const retry = runtime.command({ type: "prompt", message: "retry" });
			stalled.resolve(true);
			await vi.advanceTimersByTimeAsync(0);
			expect(latest).toHaveBeenCalledOnce();
			expect(state.getState().nextTurn?.target?.apply).toBe(latest);
			expect(rpc).not.toHaveBeenCalled();
			next.resolve(true);
			await retry;
			expect(rpc.mock.calls.map(([, command]) => command)).toEqual([{ type: "prompt", message: "retry" }]);
		} finally {
			stalled.resolve(false);
			next.resolve(false);
			vi.useRealTimers();
		}
	});

	it("does not reset the batch timeout between model and effort or apply the late effort", async () => {
		vi.useFakeTimers();
		const { session, runtime, rpc } = runningTab();
		const picked = Promise.withResolvers<boolean>();
		const effort = Promise.withResolvers<void>();
		const state = sessionRuntimeStore<ModelStore>(id, "model")!;
		rpc.mockImplementationOnce(async () => {
			await effort.promise;
			return {
				type: "response",
				command: "set_thinking_level",
				success: true,
				data: { thinkingLevel: "high", thinkingConfigured: "high" },
			};
		});
		try {
			queueTurnSelection(id, { target: { model, nativeBackend: true, apply: () => picked.promise } });
			queueTurnSelection(id, { effort: "high" });
			session.setState({ isStreaming: false });
			await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS - 100);
			picked.resolve(true);
			await vi.advanceTimersByTimeAsync(100);
			expect(state.getState().nextTurn).toBeNull();
			state.setState({ thinkingConfigured: "low" });
			await runtime.command({ type: "prompt", message: "another" });
			effort.resolve();
			await vi.advanceTimersByTimeAsync(0);
			expect(state.getState().thinkingConfigured).toBe("low");
			expect(rpc.mock.calls.map(([, command]) => command.type)).toEqual(["set_thinking_level", "prompt"]);
		} finally {
			picked.resolve(false);
			effort.resolve();
			vi.useRealTimers();
		}
	});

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
	it("retries a picker refusal when ready arrived before the queued change was registered", async () => {
		const { session, runtime, rpc } = runningTab();
		session.setState({ isStreaming: false, runStatusVersion: 1 });
		const apply = vi.fn(async () => true);
		queueTurnSelection(id, { target: { model, nativeBackend: true, apply } }, true);
		await runtime.command({ type: "prompt", message: "next" });
		expect(apply).toHaveBeenCalledOnce();
		expect(apply.mock.invocationCallOrder[0]).toBeLessThan(rpc.mock.invocationCallOrder[0]!);
		expect(sessionRuntimeStore<ModelStore>(id, "model")?.getState().nextTurn).toBeNull();
	});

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
	it("applies a newer account pick when the old request rejects before the next prompt", async () => {
		const { session, runtime, rpc } = runningTab();
		const pending = Promise.withResolvers<boolean>();
		const first = vi.fn(() => pending.promise);
		const second = vi.fn(async () => true);
		queueTurnSelection(id, { target: { model, nativeBackend: true, apply: first } });
		session.setState({ isStreaming: false });
		await Promise.resolve();
		expect(first).toHaveBeenCalledOnce();
		queueTurnSelection(id, { target: { model, nativeBackend: true, apply: second } });
		const sent = runtime.command({ type: "prompt", message: "next" });
		pending.reject(new Error("first account unavailable"));
		await sent;
		expect(second).toHaveBeenCalledOnce();
		expect(second.mock.invocationCallOrder[0]).toBeLessThan(rpc.mock.invocationCallOrder[0]!);
		expect(sessionRuntimeStore<ModelStore>(id, "model")?.getState().nextTurn).toBeNull();
	});
	it("keeps a newer pick made while the first model's effort is being set", async () => {
		const { session, runtime, rpc } = runningTab();
		const started = Promise.withResolvers<void>();
		const finish = Promise.withResolvers<void>();
		rpc.mockImplementationOnce(async () => {
			started.resolve();
			await finish.promise;
			return {
				type: "response",
				command: "set_thinking_level",
				success: true,
				data: { thinkingLevel: "high", thinkingConfigured: "high" },
			};
		});
		const first = vi.fn(async () => true);
		const second = vi.fn(async () => true);
		queueTurnSelection(id, { target: { model, nativeBackend: true, apply: first } });
		queueTurnSelection(id, { effort: "high" });
		session.setState({ isStreaming: false });
		await started.promise;
		queueTurnSelection(id, { target: { model: { ...model, id: "final" }, nativeBackend: true, apply: second } });
		const sent = runtime.command({ type: "prompt", message: "next" });
		finish.resolve();
		await sent;
		expect(first).toHaveBeenCalledOnce();
		expect(second).toHaveBeenCalledOnce();
		expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["set_thinking_level", "set_thinking_level", "prompt"]);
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
	it("ignores a transient end inside a retry batch and keeps the draft when the queued destination refuses", async () => {
		const { session, runtime, rpc } = runningTab();
		const apply = vi.fn(async () => false);
		queueTurnSelection(id, { target: { model, nativeBackend: true, apply } });
		queueTurnSelection(id, { effort: "high" });
		session.setState({ isStreaming: false });
		session.setState({ isStreaming: true });
		await runtime.command({ type: "get_state" });
		expect(apply).not.toHaveBeenCalled();
		session.setState({ isStreaming: false });
		const refusal = await runtime.command({ type: "prompt", message: "next" }).catch(error => error);
		expect(ipcErrorCode(refusal)).toBe("model_selection_unconfirmed");
		expect(apply).toHaveBeenCalledOnce();
		expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["get_state"]);
		await runtime.command({ type: "prompt", message: "retry" });
		expect(rpc.mock.calls.map(([, cmd]) => cmd.type)).toEqual(["get_state", "prompt"]);
	});
});

describe("a model the conversation outgrew", () => {
	const small = { ...model, contextWindow: 100_000 };
	const refused = { type: "response", command: "compact", success: false } as const;

	/** An idle chat of 150k tokens whose `compact` answers `answer`. */
	function longTab(answer: () => Promise<unknown>, canCompact = true) {
		const sent: string[] = [];
		const rpc = vi.fn(async (_tabId: string, command: RpcCommand) => {
			sent.push(command.type);
			return command.type === "compact"
				? answer()
				: { type: "response", command: command.type, success: command.type === "prompt" };
		});
		vi.stubGlobal("window", { omp: { rpc: { commandForTab: rpc } } });
		const runtime = createTabRuntime(id);
		const session = sessionRuntimeStore<SessionStore>(id, "session")!;
		session.setState({
			sessionId: "original",
			isStreaming: false,
			status: "ready",
			canCompact,
			contextUsage: { tokens: 150_000, contextWindow: 200_000, percent: 75 },
		});
		const apply = vi.fn(async () => {
			sent.push("switch");
			return true;
		});
		const pick = (target = small, original = false) =>
			queueTurnSelection(id, { original, target: { model: target, nativeBackend: true, apply } });
		const nextTurn = () => sessionRuntimeStore<ModelStore>(id, "model")!.getState().nextTurn;
		return { runtime, session, sent, apply, pick, nextTurn };
	}
	/** Everything due has run, the lazily loaded compaction step included. */
	const settled = async () => {
		await vi.dynamicImportSettled();
		await new Promise<void>(resolve => setImmediate(resolve));
	};

	it("compacts first, then switches, and a message sent meanwhile goes to the new model", async () => {
		const answer = Promise.withResolvers<unknown>();
		const { runtime, session, sent, pick, nextTurn } = longTab(() => answer.promise);
		expect(pick()).toBe(true);
		await settled();
		expect(sent).toEqual(["compact"]);
		expect(session.getState().compactionInfo).toMatchObject({ reason: "manual", action: "compact" });
		const prompt = runtime.command({ type: "prompt", message: "next" });
		await settled();
		expect(sent).toEqual(["compact"]);
		answer.resolve({ type: "response", command: "compact", success: true, data: {} });
		await prompt;
		expect(sent.filter(type => ["compact", "switch", "prompt"].includes(type))).toEqual([
			"compact",
			"switch",
			"prompt",
		]);
		expect(nextTurn()).toBeNull();
	});

	it.each([
		["when it was sent", 0],
		["and it was sent late into the compaction", 170_000],
	])("holds a message through a compaction of three minutes, %s", async (_when, sentAfter) => {
		const answer = Promise.withResolvers<unknown>();
		const { runtime, sent, apply, pick } = longTab(() => answer.promise);
		const switched = Promise.withResolvers<boolean>();
		apply.mockImplementation(() => switched.promise);
		pick();
		await settled();
		vi.useFakeTimers();
		try {
			await vi.advanceTimersByTimeAsync(sentAfter);
			let failure: unknown;
			const prompt = runtime.command({ type: "prompt", message: "next" }).catch(error => {
				failure = error;
			});
			await vi.advanceTimersByTimeAsync(180_000 - sentAfter);
			expect(failure).toBeUndefined();
			answer.resolve({ type: "response", command: "compact", success: true, data: {} });
			// The switch has its own time to be confirmed, and the message is there for all of it.
			await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS - 1_000);
			expect(failure).toBeUndefined();
			switched.resolve(true);
			await prompt;
			expect(failure).toBeUndefined();
			expect(sent.at(-1)).toBe("prompt");
		} finally {
			vi.useRealTimers();
		}
	});

	it("still gives a held message up two minutes after the compaction when the switch never answers", async () => {
		const answer = Promise.withResolvers<unknown>();
		const { runtime, sent, apply, pick } = longTab(() => answer.promise);
		apply.mockImplementation(() => new Promise(() => {}));
		pick();
		await settled();
		vi.useFakeTimers();
		try {
			const refusal = expect(runtime.command({ type: "prompt", message: "keep" })).rejects.toThrow();
			await vi.advanceTimersByTimeAsync(180_000);
			answer.resolve({ type: "response", command: "compact", success: true, data: {} });
			await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS * 2);
			await refusal;
			expect(sent).not.toContain("prompt");
		} finally {
			vi.useRealTimers();
		}
	});

	it("leaves a pick that fits, the model in use and a backend that takes no such request to switch at once", () => {
		const { pick, session, sent } = longTab(async () => refused);
		expect(pick({ ...model, contextWindow: 200_000 })).toBe(false);
		expect(pick(small, true)).toBe(false);
		session.setState({ canCompact: false });
		expect(pick()).toBe(false);
		expect(sent).toEqual([]);
	});

	it.each([
		["fails", { ...refused, error: "boom" }],
		["outlives the wait for its answer", { ...refused, code: "rpc_delivery_unknown", error: "RPC timeout" }],
	])("keeps the model in use and returns the held message when the compaction %s", async (_why, response) => {
		const { runtime, sent, apply, pick, nextTurn } = longTab(async () => response);
		pick();
		await expect(runtime.command({ type: "prompt", message: "keep" })).rejects.toThrow("model_selection_unconfirmed");
		expect(apply).not.toHaveBeenCalled();
		expect(nextTurn()).toBeNull();
		expect(sent).toEqual(["compact"]);
	});

	it("switches when the backend says there is nothing to compact", async () => {
		const { apply, pick } = longTab(async () => ({ ...refused, error: "Nothing to compact yet" }));
		pick();
		await vi.waitFor(() => expect(apply).toHaveBeenCalledOnce());
	});

	it("drops the first pick for one made during the compaction, without compacting twice", async () => {
		const answer = Promise.withResolvers<unknown>();
		const { session, sent, apply, pick } = longTab(() => answer.promise);
		pick();
		await settled();
		const other = vi.fn(async () => true);
		queueTurnSelection(id, { target: { model: { ...small, id: "other" }, nativeBackend: true, apply: other } });
		session.setState({ contextUsage: { tokens: 9_000, contextWindow: 200_000, percent: 5 } });
		answer.resolve({ type: "response", command: "compact", success: true, data: {} });
		await vi.waitFor(() => expect(other).toHaveBeenCalledOnce());
		expect(apply).not.toHaveBeenCalled();
		expect(sent.filter(type => type === "compact")).toHaveLength(1);
	});
});
