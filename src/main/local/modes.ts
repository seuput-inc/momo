/**
 * Session modes answered GUI-side. Goal create/pause/resume/drop/get translate
 * to stock's `goal` command; everything else stock RPC lacks (guided goal, goal
 * objective/budget edits, `/tan`, `/omfg`, the agent pause gate) runs in the
 * gui-bridge, next to the live session (`resources/gui-bridge/modes/*`). `/btw`
 * (`btw`, `btw_cancel`, `get_btw_history` and the `btw_delta` / `btw_record`
 * frames) is stock RPC and has no handler here.
 */
import type { RpcGoalState } from "../../shared/rpc-types";
import { core } from "../core/process";
import { type LocalCommandContext, LocalCommandError, type LocalHandler } from "./types";

const PLAN_MODE_REMOVED = "Plan mode was removed from Momo: set a goal (`set_goal`) or send a plain prompt instead.";
const AUTO_MODE_REMOVED = "Auto mode was removed from Momo: set a goal (`set_goal`) or send a plain prompt instead.";

/**
 * Commands of the two modes Momo removed (the owner's decision, 27 Nov 2026), with why each is refused: a paired
 * device, a page or an agent on an older build may still send one. `set_plan_mode {enabled: false}` is answered
 * instead: plan mode is never on here, because stock's RPC mode restores no plan state from a session's journal (only
 * its TUI does) and nothing in Momo turns it on.
 */
const REMOVED_MODE_COMMANDS: Readonly<Record<string, string>> = {
	set_plan_mode: PLAN_MODE_REMOVED,
	get_plan_mode: PLAN_MODE_REMOVED,
	plan_approval: PLAN_MODE_REMOVED,
	auto_mode_decide: AUTO_MODE_REMOVED,
	auto_mode_prefetch: AUTO_MODE_REMOVED,
	auto_mode_undo: AUTO_MODE_REMOVED,
	auto_mode_end: AUTO_MODE_REMOVED,
};

/**
 * Why `command` is refused, or undefined when it may go on. Checked wherever a command enters: this computer's omp
 * (the handlers below), a window's or page's dispatch (ipc.ts), a page before its quota (web/ws-router.ts) and a
 * paired device before its quota (remote/host-services.ts), so it never reaches an older host or costs a request.
 */
export function removedModeRefusal(command: { type: string; enabled?: unknown }): string | undefined {
	if (!Object.hasOwn(REMOVED_MODE_COMMANDS, command.type)) return undefined;
	if (command.type === "set_plan_mode" && command.enabled === false) return undefined;
	return REMOVED_MODE_COMMANDS[command.type];
}

const refuseRemovedMode: LocalHandler = async command => {
	const refusal = removedModeRefusal(command);
	if (refusal) throw new LocalCommandError(refusal, "mode_removed");
	return { enabled: false };
};

/**
 * Stock's goal result as the GUI's flat `RpcGoalState`, and whether the bridge's time limit belongs on it: the core
 * reads both (`tabCommands.goalState`, `crates/agentctl/src/sidecar/tab_commands.rs`).
 */
interface GoalView {
	state: RpcGoalState;
	timed: boolean;
}

async function goalView(result: unknown): Promise<GoalView> {
	return (await core().call<GoalView>("tabCommands.goalState", { result })).result;
}

/** Stock's `goal` op through the spawn, as the GUI shows it. */
async function stockGoal(ctx: LocalCommandContext, command: { [k: string]: unknown }): Promise<GoalView> {
	return goalView(await ctx.send({ type: "goal", ...command }));
}

/** Forward the command's own fields to bridge method `modes.<type>`. */
const viaBridge: LocalHandler = async ({ type, id: _id, ...params }, ctx) =>
	ctx.bridge.request(`modes.${type}`, params);

/** Like the TUI, a new objective starts working at once; while streaming the goal context was steered in instead. */
async function startObjectiveTurn(ctx: LocalCommandContext, message: string): Promise<boolean> {
	const state = await ctx.send<{ isStreaming?: boolean }>({ type: "get_state" });
	if (state.isStreaming) return false;
	await ctx.send({ type: "prompt", message, streamingBehavior: "followUp" });
	return true;
}

/**
 * Adds the bridge's Momo time limit (modes/goal.ts) to a goal still going. Best
 * effort: an omp without the bridge feature still shows its stock goal. The
 * read also attaches the bridge's limit watcher after an omp restart.
 */
async function withTimeLimit(ctx: LocalCommandContext, { state, timed }: GoalView): Promise<RpcGoalState> {
	if (!timed) return state;
	try {
		const { timeLimitSeconds } = await ctx.bridge.request<{ timeLimitSeconds: number | null }>(
			"modes.goal_time_limit",
		);
		return { ...state, timeLimitSeconds };
	} catch {
		return state;
	}
}

async function setTimeLimit(ctx: LocalCommandContext, minutes: number | null): Promise<void> {
	await ctx.bridge.request("modes.goal_set_time_limit", { minutes });
}

/** What a `set_goal` asks, as the core reads its fields (`tabCommands.goalPlan`). */
type GoalPlan =
	| { kind: "action"; action: "pause" | "resume" | "drop" }
	| {
			kind: "objective";
			objective: string;
			tokenBudget?: number;
			timeLimitMinutes?: number | null;
			message: string;
			reportSkip: boolean;
	  }
	| { kind: "limits"; tokenBudget?: unknown; timeLimitMinutes?: number | null };

async function setGoal(command: { [k: string]: unknown }, ctx: LocalCommandContext) {
	const { result: plan } = await core().call<GoalPlan>("tabCommands.goalPlan", { command });
	if (plan.kind === "action") {
		// A goal paused at its Momo time limit gets another span of it first; resumed as is, the bridge's
		// limit check would pause it again on the resume itself. Best effort: an omp without it resumes as stock.
		if (plan.action === "resume") await ctx.bridge.request("modes.goal_resume_time_limit").catch(() => undefined);
		return withTimeLimit(ctx, await stockGoal(ctx, { op: plan.action }));
	}
	const timeLimit = plan.timeLimitMinutes;
	if (plan.kind === "objective") {
		const { objective, tokenBudget } = plan;
		const firstTurn = async (result: unknown) => {
			const started = await startObjectiveTurn(ctx, plan.message);
			const goal = await withTimeLimit(ctx, await goalView(result));
			return !started && plan.reportSkip ? { ...goal, promptSkipped: true } : goal;
		};
		const current = await stockGoal(ctx, { op: "get" });
		if (current.state.enabled) {
			const replaced = await ctx.bridge.request("modes.goal_replace", { objective, tokenBudget });
			if (timeLimit !== undefined) await setTimeLimit(ctx, timeLimit);
			return firstTurn(replaced);
		}
		if (current.state.status === "paused") {
			throw new Error("Resume the current goal first, or drop it before setting a new objective.");
		}
		const created = await ctx.send({
			type: "goal",
			op: "create",
			objective,
			...(tokenBudget === undefined ? {} : { token_budget: tokenBudget }),
		});
		// Before the first turn, so the whole run counts against the limit.
		if (timeLimit !== undefined && timeLimit !== null) await setTimeLimit(ctx, timeLimit);
		return firstTurn(created);
	}
	let view: GoalView | undefined;
	if ("tokenBudget" in plan)
		view = await goalView(await ctx.bridge.request("modes.goal_set_budget", { tokenBudget: plan.tokenBudget }));
	if (timeLimit !== undefined) await setTimeLimit(ctx, timeLimit);
	return withTimeLimit(ctx, view ?? (await stockGoal(ctx, { op: "get" })));
}

export const handlers: Record<string, LocalHandler> = {
	...Object.fromEntries(Object.keys(REMOVED_MODE_COMMANDS).map(type => [type, refuseRemovedMode])),
	get_goal: async (_command, ctx) => withTimeLimit(ctx, await stockGoal(ctx, { op: "get" })),
	set_goal: setGoal,
	guided_goal: viaBridge,
	set_agents_paused: viaBridge,
	get_delegation: viaBridge,
	set_delegation: viaBridge,
	tan: viaBridge,
	omfg: viaBridge,
};
