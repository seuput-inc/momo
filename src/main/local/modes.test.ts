import { afterAll, describe, expect, it, vi } from "vitest";
import type { RpcCommand, RpcResponse } from "../../shared/rpc-types";
import { stopCore } from "../core/process";
import { RpcClient } from "../rpc-client";
import { localHandlerFor, runLocalCommand } from ".";
import { handlers } from "./modes";
import type { LocalCommandContext } from "./types";

/** A tab's RpcClient as sidecar.ts builds it: local handlers first, everything else to omp. */
function client() {
	const send = vi.fn(
		async (command: RpcCommand): Promise<RpcResponse> => ({ type: "response", command: command.type, success: true }),
	);
	const rpc = new RpcClient({
		send,
		local: command => {
			const handler = localHandlerFor(command.type);
			return handler ? runLocalCommand(handler, command, {} as LocalCommandContext) : undefined;
		},
	});
	return { rpc, send };
}

describe("the removed Plan and Auto modes on a tab's RpcClient", () => {
	it("refuses turning plan mode on, and every auto mode command, before omp hears them", async () => {
		const { rpc, send } = client();
		const raw = (command: Record<string, unknown>) => rpc.command(command as unknown as RpcCommand);
		await expect(raw({ type: "set_plan_mode", enabled: true })).resolves.toMatchObject({
			success: false,
			code: "mode_removed",
			error: expect.stringMatching(/Plan mode was removed/),
		});
		for (const type of [
			"get_plan_mode",
			"plan_approval",
			"auto_mode_decide",
			"auto_mode_prefetch",
			"auto_mode_undo",
			"auto_mode_end",
		])
			await expect(raw({ type }), type).resolves.toMatchObject({ success: false, code: "mode_removed" });
		expect(send).not.toHaveBeenCalled();
	});

	it("answers plan mode off as already off, so an older client's 'off' still succeeds", async () => {
		const { rpc, send } = client();
		await expect(rpc.command({ type: "set_plan_mode", enabled: false })).resolves.toMatchObject({
			success: true,
			data: { enabled: false },
		});
		expect(send).not.toHaveBeenCalled();
	});
});

describe("goals through the core's reading of them", () => {
	afterAll(() => stopCore());

	function goalCtx(stock: Record<string, unknown>) {
		const sent: Array<{ type: string; [k: string]: unknown }> = [];
		const asked: string[] = [];
		const ctx = {
			send: vi.fn(async (command: { type: string; [k: string]: unknown }) => {
				sent.push(command);
				return stock[command.type === "goal" ? `goal:${command.op}` : command.type];
			}),
			bridge: {
				connected: true,
				request: vi.fn(async (method: string) => {
					asked.push(method);
					return { timeLimitSeconds: 600 };
				}),
			},
		} as unknown as LocalCommandContext;
		return { ctx, sent, asked };
	}

	const active = {
		goal: null,
		state: { enabled: true, mode: "auto", goal: { status: "active", objective: "ship", tokensUsed: 3 } },
	};

	it("shows stock's goal flat, with the bridge's limit while it goes on", async () => {
		const { ctx, asked } = goalCtx({ "goal:get": active });
		await expect(handlers.get_goal?.({ type: "get_goal", id: "1" }, ctx)).resolves.toEqual({
			enabled: true,
			status: "active",
			objective: "ship",
			tokensUsed: 3,
			mode: "auto",
			timeLimitSeconds: 600,
		});
		expect(asked).toEqual(["modes.goal_time_limit"]);
		const idle = goalCtx({ "goal:get": { goal: null, state: null } });
		await expect(handlers.get_goal?.({ type: "get_goal", id: "2" }, idle.ctx)).resolves.toEqual({ enabled: false });
		expect(idle.asked).toEqual([]);
	});

	it("creates a trimmed objective with its budget and starts its first turn when idle", async () => {
		const { ctx, sent } = goalCtx({
			"goal:get": { goal: null, state: null },
			"goal:create": active,
			get_state: { isStreaming: false },
		});
		await expect(
			handlers.set_goal?.({ type: "set_goal", id: "3", objective: "  ship ", tokenBudget: 50 }, ctx),
		).resolves.toMatchObject({ enabled: true, objective: "ship", timeLimitSeconds: 600 });
		expect(sent).toEqual([
			{ type: "goal", op: "get" },
			{ type: "goal", op: "create", objective: "ship", token_budget: 50 },
			{ type: "get_state" },
			{ type: "prompt", message: "ship", streamingBehavior: "followUp" },
		]);
	});

	it("refuses a set_goal that asks nothing", async () => {
		const { ctx, sent } = goalCtx({});
		await expect(handlers.set_goal?.({ type: "set_goal", id: "4" }, ctx)).rejects.toThrow(
			"set_goal requires an objective, a tokenBudget, a timeLimitMinutes, or an action.",
		);
		expect(sent).toEqual([]);
	});
});
