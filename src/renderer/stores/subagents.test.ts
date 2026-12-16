/**
 * subagents store refresh(): the get_subagents poll MERGES instead of
 * replacing — the RPC registry deletes completed/failed agents on their
 * terminal lifecycle frame, so a wholesale replace would vanish finished
 * agents from the UI mid-poll. Live rows absent from the fetch are released.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentSessionEvent, RpcResponse, SubagentFrame, SubagentSnapshot } from "../../shared/rpc-types";
import { routeCommands } from "../test-support/route-commands";
import { createSubagentsStore, useSubagentsStore } from "./subagents";

const getSubagents = vi.fn();
(globalThis as Record<string, unknown>).window = { omp: { rpc: routeCommands({ getSubagents }) } };

function snap(overrides: Partial<SubagentSnapshot>): SubagentSnapshot {
	return { id: "a1", index: 1, agent: "scout", status: "running", lastUpdate: Date.now(), ...overrides };
}

function ok(subagents: SubagentSnapshot[]) {
	return { type: "response", command: "get_subagents", success: true, data: { subagents } };
}

afterEach(() => {
	vi.useRealTimers();
	getSubagents.mockReset();
	useSubagentsStore.getState().reset();
});

describe("subagent frame batches", () => {
	const event = (id: string, event: AgentSessionEvent): SubagentFrame => ({
		type: "subagent_event",
		payload: { id, event },
	});
	const usage = (timestamp: number, output: number) =>
		event("a", { type: "message_end", message: { role: "assistant", timestamp, usage: { output } } });

	it("counts only new output per message and leaves the store alone on replay", () => {
		const store = createSubagentsStore();
		const frames = [usage(1, 4), usage(1, 7), usage(2, 3), usage(1, 6)];
		const notify = vi.fn();
		store.subscribe(notify);
		store.getState().applyFrames(frames);
		const state = store.getState();
		expect(notify).toHaveBeenCalledTimes(1);
		expect(state.observedTokens.get("a")).toBe(10);
		expect(state.surfaceVersion).toBe(1);
		store.getState().applyFrames(frames);
		store.getState().applyFrames([]);
		expect(store.getState()).toBe(state);
	});

	it("keeps cross-agent tool transitions ordered with one surface version for the push", () => {
		const store = createSubagentsStore();
		const tool = { toolCallId: "call", toolName: "ask" };
		const order: string[] = [];
		for (const id of ["a", "b"]) {
			store
				.getState()
				.surface(id)
				.subscribe(state => {
					const entry = state.liveTools.get("call") ?? state.finishedTools.get("call");
					order.push(`${id} ${entry?.status}`);
				});
		}
		const notify = vi.fn();
		store.subscribe(notify);
		store
			.getState()
			.applyFrames([
				event("a", { type: "tool_execution_start", ...tool, args: {} }),
				event("b", { type: "tool_execution_start", ...tool, args: {} }),
				event("a", { type: "tool_execution_end", ...tool, result: "declined", isError: true }),
				event("b", { type: "tool_execution_end", ...tool, result: "accepted" }),
			]);
		expect(order).toEqual(["a running", "b running", "a error", "b done"]);
		expect(store.getState().surfaceVersion).toBe(1);
		expect(notify).toHaveBeenCalledTimes(1);
	});

	it("preserves the same progress, tool outcomes and run transitions as individual frames", () => {
		vi.useFakeTimers();
		const agent = { index: 0, agent: "task", agentSource: "bundled", id: "a" } as const;
		const tool = { toolCallId: "ask", toolName: "ask" };
		const frames: SubagentFrame[] = [
			{ type: "subagent_lifecycle", payload: { ...agent, status: "started" } },
			usage(1, 5),
			event("a", { type: "tool_execution_start", ...tool, args: {} }),
			{
				type: "subagent_progress",
				payload: {
					...agent,
					task: "check",
					assignment: "check",
					progress: {
						...agent,
						task: "check",
						status: "running",
						currentTool: "ask",
						recentTools: [],
						recentOutput: [],
						toolCount: 1,
						requests: 1,
						tokens: 0,
						cost: 0,
						durationMs: 100,
					},
				},
			},
			event("a", { type: "tool_execution_end", ...tool, result: "declined", isError: true }),
			event("a", { type: "agent_end" }),
			{ type: "subagent_lifecycle", payload: { ...agent, status: "failed" } },
			{ type: "subagent_lifecycle", payload: { ...agent, status: "started" } },
			usage(2, 3),
			{ type: "subagent_lifecycle", payload: { ...agent, status: "completed" } },
		];
		function run(batched: boolean) {
			const store = createSubagentsStore();
			const surface = store.getState().surface("a");
			const changes: unknown[] = [];
			store.subscribe((state, before) => {
				if (state.subagents === before.subagents) return;
				const tools = surface.getState();
				changes.push({
					row: state.subagents.get("a"),
					tokens: state.observedTokens.get("a"),
					tool: tools.liveTools.get("ask") ?? tools.finishedTools.get("ask"),
				});
			});
			if (batched) store.getState().applyFrames(frames);
			else for (const frame of frames) store.getState().applyFrame(frame);
			if (batched) expect(store.getState().surfaceVersion).toBe(1);
			return changes;
		}
		const changes = run(true);
		expect(changes).toEqual(run(false));
		expect(changes).toMatchObject([
			{ row: { status: "running", run: 1 }, tokens: undefined, tool: undefined },
			{ row: { progress: { currentTool: "ask" } }, tokens: 5, tool: { status: "running" } },
			{ row: { status: "failed", run: 1 }, tokens: 5, tool: { status: "error", result: "declined" } },
			{ row: { status: "running", run: 2 } },
			{ row: { status: "completed", run: 2, assignment: "check" }, tokens: 8 },
		]);
	});
});

describe("subagents store refresh", () => {
	it("reports a failed roster read without erasing the last known roster", async () => {
		useSubagentsStore.getState().setSnapshots([snap({ id: "kept" })]);
		getSubagents.mockRejectedValueOnce(new Error("offline"));
		expect(await useSubagentsStore.getState().refresh()).toBe(false);
		expect(useSubagentsStore.getState().subagents.has("kept")).toBe(true);
	});

	it("keeps completion and new workers received while an older roster is in flight", async () => {
		useSubagentsStore.getState().setSnapshots([snap({ id: "done", status: "running" })]);
		const pending = Promise.withResolvers<RpcResponse>();
		getSubagents.mockReturnValueOnce(pending.promise);
		const refreshing = useSubagentsStore.getState().refresh();
		for (const [id, status] of [
			["done", "completed"],
			["new", "started"],
		] as const) {
			useSubagentsStore.getState().applyFrame({
				type: "subagent_lifecycle",
				payload: { id, index: 1, agent: "scout", agentSource: "bundled", status },
			});
		}
		pending.resolve({
			type: "response",
			command: "get_subagents",
			success: true,
			data: {
				subagents: [snap({ id: "done", status: "running" })],
			},
		});
		await refreshing;
		expect(useSubagentsStore.getState().subagents.get("done")?.status).toBe("completed");
		expect(useSubagentsStore.getState().subagents.get("new")?.status).toBe("running");
	});

	it("rejects out-of-order rosters and a poll arriving after a session reset", async () => {
		const older = Promise.withResolvers<RpcResponse>();
		getSubagents.mockReturnValueOnce(older.promise).mockResolvedValueOnce(ok([snap({ id: "a1", status: "parked" })]));
		const first = useSubagentsStore.getState().refresh();
		await useSubagentsStore.getState().refresh();
		older.resolve({
			type: "response",
			command: "get_subagents",
			success: true,
			data: { subagents: [snap({ status: "running" })] },
		});
		await first;
		expect(useSubagentsStore.getState().subagents.get("a1")?.status).toBe("parked");
		const retired = Promise.withResolvers<RpcResponse>();
		getSubagents.mockReturnValueOnce(retired.promise);
		const resetting = useSubagentsStore.getState().refresh();
		useSubagentsStore.getState().reset();
		retired.resolve({
			type: "response",
			command: "get_subagents",
			success: true,
			data: { subagents: [snap({ status: "running" })] },
		});
		await resetting;
		expect([...useSubagentsStore.getState().subagents.values()]).toEqual([]);
	});

	it("maps a claimed-running row without a live turn to a cancellable stale status", () => {
		useSubagentsStore.getState().setSnapshots([snap({ id: "zombie", status: "running", live: false })]);
		expect(useSubagentsStore.getState().subagents.get("zombie")).toMatchObject({
			status: "stale",
			live: false,
		});
	});

	it("merges: keeps forgotten terminal rows, drops released live rows, updates the rest", async () => {
		useSubagentsStore
			.getState()
			.setSnapshots([
				snap({ id: "done", status: "completed" }),
				snap({ id: "live", status: "running", task: "old label" }),
				snap({ id: "stale", status: "running" }),
			]);
		getSubagents.mockResolvedValue(ok([snap({ id: "live", status: "parked", task: "new label" })]));

		await useSubagentsStore.getState().refresh();

		const subagents = useSubagentsStore.getState().subagents;
		expect(subagents.get("done")?.status).toBe("completed");
		expect(subagents.has("stale")).toBe(false);
		expect(subagents.get("live")?.status).toBe("parked");
		expect(subagents.get("live")?.task).toBe("new label");
	});

	it("never blanks a populated label when the fetch row lacks it", async () => {
		useSubagentsStore.getState().setSnapshots([
			snap({
				id: "live",
				status: "running",
				task: "rendered template",
				assignment: "raw task",
				description: "Worker",
				sessionFile: "/tmp/a.jsonl",
				progress: {
					index: 1,
					id: "live",
					agent: "scout",
					agentSource: "bundled",
					status: "running",
					task: "rendered template",
					recentTools: [],
					recentOutput: [],
					toolCount: 0,
					requests: 1,
					tokens: 0,
					cost: 0,
					durationMs: 19_800,
					resolvedModel: "openai/gpt-5.2",
				},
			}),
		]);
		// Bare AgentRegistry ref row: no task/assignment/description/progress.
		getSubagents.mockResolvedValue(ok([snap({ id: "live", status: "parked" })]));

		await useSubagentsStore.getState().refresh();

		const row = useSubagentsStore.getState().subagents.get("live");
		expect(row?.status).toBe("parked");
		expect(row?.task).toBe("rendered template");
		expect(row?.assignment).toBe("raw task");
		expect(row?.description).toBe("Worker");
		expect(row?.sessionFile).toBe("/tmp/a.jsonl");
		expect(row?.progress?.durationMs).toBe(19_800);
		expect(row?.progress?.resolvedModel).toBe("openai/gpt-5.2");
	});

	it("records why the roster could not be read and clears it on the next good fetch", async () => {
		// An empty roster after a failed read is not the same claim as "nothing
		// spawned": the agents page can only tell those apart from the store.
		getSubagents.mockResolvedValueOnce({
			type: "response",
			command: "get_subagents",
			success: false,
			error: "boom",
		});
		await useSubagentsStore.getState().refresh();
		expect(useSubagentsStore.getState().error).toBe("boom");

		getSubagents.mockRejectedValueOnce(new Error("sidecar went away"));
		await useSubagentsStore.getState().refresh();
		expect(useSubagentsStore.getState().error).toBe("sidecar went away");

		getSubagents.mockResolvedValueOnce(ok([snap({ id: "a1", status: "running" })]));
		await useSubagentsStore.getState().refresh();
		expect(useSubagentsStore.getState().error).toBeNull();
	});

	it("failed fetch leaves frame-driven state untouched", async () => {
		useSubagentsStore.getState().setSnapshots([snap({ id: "live", status: "running" })]);
		getSubagents.mockResolvedValue({ type: "response", command: "get_subagents", success: false, error: "boom" });
		await useSubagentsStore.getState().refresh();
		expect(useSubagentsStore.getState().subagents.has("live")).toBe(true);

		getSubagents.mockRejectedValue(new Error("sidecar gone"));
		await useSubagentsStore.getState().refresh();
		expect(useSubagentsStore.getState().subagents.has("live")).toBe(true);
	});

	it("an unchanged roster poll does not notify subscribers", async () => {
		const row = snap({ id: "a1", status: "running", lastUpdate: 5 });
		useSubagentsStore.getState().setSnapshots([row]);
		// The store stamps the row's run number, so the stored row is its own object.
		const stored = useSubagentsStore.getState().subagents.get("a1");
		const listener = vi.fn();
		const unsubscribe = useSubagentsStore.subscribe(listener);
		getSubagents.mockResolvedValue(ok([{ ...row }]));
		await useSubagentsStore.getState().refresh();
		await useSubagentsStore.getState().refresh();
		expect(listener).not.toHaveBeenCalled();
		expect(useSubagentsStore.getState().subagents.get("a1")).toBe(stored);

		getSubagents.mockResolvedValue(ok([{ ...row, status: "completed" }]));
		await useSubagentsStore.getState().refresh();
		expect(listener).toHaveBeenCalledTimes(1);
		expect(useSubagentsStore.getState().subagents.get("a1")?.status).toBe("completed");
		unsubscribe();
	});
});
