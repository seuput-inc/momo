/**
 * Composer and one-shot session actions answered GUI-side.
 *
 * Stock omp covers some of these through its builtin slash commands, driven
 * headlessly via `prompt` (`/retry`, `/fresh`, `/shake`, `/reload-plugins`,
 * `/prewalk`); their text reply rides `command_output`. The rest read or mutate
 * live session state through the gui-bridge (`resources/gui-bridge/composer.ts`).
 * `get_state` wraps stock's own state with the fields the renderer's
 * `RpcSessionState` adds; stock stays the source of the session identity.
 */
import { setTimeout as delay } from "node:timers/promises";
import { z } from "zod";
import type { BridgeJobItem, BridgeJobRow } from "../../../resources/gui-bridge/jobs-contracts";
import type { TodoDriftState } from "../../../resources/gui-bridge/todo-drift-contracts";
import type {
	ModelInfo,
	RpcActiveTool,
	RpcActiveToolsResult,
	RpcAsyncJobItem,
	RpcJobRow,
	RpcJobsResult,
	RpcReloadPluginsResult,
	RpcSessionState,
	RpcThinkingLevelState,
	RpcToolSource,
	ThinkingLevel,
} from "../../shared/rpc-types";
import { canonicalCwd } from "../canonical-cwd";
import { core } from "../core/process";
import { ompRunEnv } from "../omp-runtime";
import { runSlashCommand } from "./slash";
import { type LocalCommandContext, LocalCommandError, type LocalHandler } from "./types";

/** `get_state` runs on every hydrate: a stalled bridge must not hold it up. */
const STATE_EXTRAS_TIMEOUT_MS = 2_000;

const BUSY_MESSAGE = "Session is busy (streaming or foreground execution in flight)";

/** `composer.state` (bridge): what stock `get_state` omits. */
interface StateExtras {
	cwd: string;
	autoRetryEnabled: boolean;
	claudeApiRoute?: RpcSessionState["claudeApiRoute"];
	thinkingConfigured: ThinkingLevel | "auto" | undefined;
	prewalkArmed: boolean;
	agentsPaused: boolean;
	agentsPausedAt?: number;
	fastModeSupported: boolean;
	ultrafastSupported: boolean;
	ultrafastEnabled: boolean;
}

/** Maps one bridge job (`composer.jobs`) onto the renderer's job shape. */
function jobItem(item: BridgeJobItem): RpcAsyncJobItem {
	return {
		id: item.id,
		type: item.type,
		status: item.status,
		label: item.label,
		startTime: item.startTime,
		...(item.endTime === undefined ? {} : { endedAt: item.endTime }),
		...(item.agentId === undefined ? {} : { agentId: item.agentId }),
		cancellationPending: item.cancellationPending,
		resultPreview: item.resultPreview,
		errorPreview: item.errorPreview,
		previewTruncated: item.previewTruncated,
	};
}

/** A bridge read for `get_state`, or undefined when the bridge is down, fails or stalls. */
async function stateRead<T>(ctx: LocalCommandContext, method: string): Promise<T | undefined> {
	if (!ctx.bridge.connected) return undefined;
	const stop = new AbortController();
	const timeout = delay(STATE_EXTRAS_TIMEOUT_MS, undefined, { signal: stop.signal }).catch(() => undefined);
	try {
		return await Promise.race([ctx.bridge.request<T>(method).catch(() => undefined), timeout]);
	} finally {
		stop.abort();
	}
}

/** Stock's `levels` lead with `off`; the renderer's list is the reasoning efforts only (empty = no reasoning). */
function reasoningLevels(levels: readonly string[] | undefined): ThinkingLevel[] {
	return (levels ?? []).filter((level): level is ThinkingLevel => level !== "off");
}

async function pluginCount({ omp, cwd }: LocalCommandContext): Promise<number> {
	if (omp.basePath === undefined) throw new Error("No resolved omp launcher for omp.pluginCount");
	const { result } = await core().call<number>(
		"omp.pluginCount",
		{ bin: omp.bin, env: ompRunEnv(omp.bin, omp.basePath), cwd },
		{ timeoutMs: 40_000 },
	);
	return result;
}

const evalCommand = z.object({
	code: z.string(),
	language: z.enum(["python", "js", "ruby", "julia"]).optional(),
	excluded: z.boolean().optional(),
});
const bashCommand = z.object({ command: z.string(), excluded: z.boolean().optional() });
const forceToolCommand = z.object({ tool: z.string().optional(), clear: z.boolean().optional() });
const ultrafastCommand = z.object({ enabled: z.boolean() });

/**
 * Stock's state without `systemPrompt` and `dumpTools`: the page reads neither, and with ninety tools the pair was
 * about 750 KB, every 15 s liveness probe and every turn's re-sync, which a paired device viewing a host tab received
 * at 3 MB a minute (21 Oct 2026).
 */
function briefState(state: RpcSessionState): RpcSessionState {
	const {
		systemPrompt: _prompt,
		dumpTools: _tools,
		...rest
	} = state as RpcSessionState & {
		systemPrompt?: unknown;
		dumpTools?: unknown;
	};
	return rest;
}

export const handlers: Record<string, LocalHandler> = {
	get_state: async (command, ctx) => {
		const [whole, levels, extras, choice, todoDrift] = await Promise.all([
			ctx.send<RpcSessionState>({ type: "get_state" }),
			ctx.send<{ levels?: string[] }>({ type: "get_available_thinking_levels" }).catch(() => undefined),
			stateRead<StateExtras>(ctx, "composer.state"),
			// The person's model while a fallback answers (bridge model-choice.ts): what the composer shows as chosen.
			stateRead<{ chosen: ModelInfo | null }>(ctx, "model_choice"),
			// When the todo list last changed and whether it is behind the work (bridge todo-drift.ts).
			stateRead<TodoDriftState>(ctx, "todoDrift.state"),
		]);
		const state = command.brief === true ? briefState(whole) : whole;
		const result: RpcSessionState = {
			...state,
			// omp 19.4.1 reports `/tmp/…` for a session it runs in `/private/tmp/…`: the tab, the window record and the
			// sidebar key a project by its resolved folder, so the spelling they adopt from here must be that one too.
			cwd: canonicalCwd(extras?.cwd ?? ctx.cwd),
			...(extras?.claudeApiRoute && { claudeApiRoute: extras.claudeApiRoute }),
			autoRetryEnabled: extras?.autoRetryEnabled ?? true,
			thinkingConfigured: extras?.thinkingConfigured ?? state.configuredThinkingLevel ?? state.thinkingLevel,
			availableThinkingLevels: reasoningLevels(levels?.levels),
			prewalkArmed: extras?.prewalkArmed ?? false,
			agentsPaused: extras?.agentsPaused ?? false,
			fastModeSupported: extras?.fastModeSupported ?? false,
			ultrafastSupported: extras?.ultrafastSupported ?? false,
			ultrafastEnabled: extras?.ultrafastEnabled ?? false,
		};
		if (extras?.agentsPausedAt !== undefined) result.agentsPausedAt = extras.agentsPausedAt;
		if (choice?.chosen) result.chosenModel = choice.chosen;
		if (todoDrift) result.todoDrift = todoDrift;
		return result;
	},

	// Same user-eval path as the TUI `$`/`$$` modes: the execution is recorded in session history.
	eval: async (command, ctx) => {
		const { code, language = "python", excluded = false } = evalCommand.parse(command);
		if (language !== "python") {
			throw new Error(
				`Interactive eval supports only "python" today (got "${language}"); other backends are agent-tool-only`,
			);
		}
		const result = await ctx.bridge.request<{
			output: string;
			exitCode: number | undefined;
			cancelled: boolean;
			truncated: boolean;
		}>("composer.eval", { code, excluded });
		return { language, code, ...result, excluded };
	},

	abort_eval: async (_command, ctx) => {
		await ctx.bridge.request("composer.abort_eval");
		return undefined;
	},

	// Stock `/fast ultra` / off (no RPC command of its own).
	set_ultrafast_mode: async (command, ctx) =>
		ctx.bridge.request("composer.set_ultrafast", { enabled: ultrafastCommand.parse(command).enabled }),

	// Stock `bash` ignores `excluded`; only the context-excluded (`!!`) form needs the session.
	bash: async (command, ctx) => {
		const { command: line, excluded } = bashCommand.parse(command);
		if (excluded === true) return ctx.bridge.request("composer.bash_excluded", { command: line });
		return ctx.send({ type: "bash", command: line });
	},

	// Stock /retry acks agentInvoked exactly when a failed turn was re-attempted.
	retry: async (_command, ctx) => {
		const { agentInvoked } = await runSlashCommand(ctx, "/retry");
		return { retried: agentInvoked };
	},

	// Stock `omp --restore` (restoreSession) on the live session, for a relaunch that finds a turn cut off; the follow-up
	// also names what the session's commands left running.
	restore_interrupted: async (_command, ctx) => {
		const processes = await ctx.leftProcesses?.().catch(() => undefined);
		return processes
			? ctx.bridge.request("composer.restore_interrupted", { processes })
			: ctx.bridge.request("composer.restore_interrupted");
	},

	clear_context: async (_command, ctx) => {
		const result = await ctx.bridge.request<{ droppedCount: number } | null>("composer.clear_context");
		if (!result) throw new LocalCommandError(BUSY_MESSAGE, "busy");
		return { cleared: true, droppedCount: result.droppedCount };
	},

	// Stock /fresh only prints its mid-stream refusal; keep the fork's `busy` code for the renderer's warning toast.
	fresh: async (_command, ctx) => {
		const state = await ctx.send<{ isStreaming?: boolean }>({ type: "get_state" });
		if (state.isStreaming) throw new LocalCommandError(BUSY_MESSAGE, "busy");
		await runSlashCommand(ctx, "/fresh");
		return {};
	},

	// The one-line summary arrives as `command_output`; the renderer toasts its generic success.
	shake_context: async (command, ctx) => {
		const mode = z.enum(["elide", "images", "thinking"]).parse(command.mode);
		await runSlashCommand(ctx, `/shake ${mode}`);
		return {};
	},

	reload_plugins: async (_command, ctx) => {
		await runSlashCommand(ctx, "/reload-plugins");
		const [commands, skills, plugins] = await Promise.all([
			ctx.send<{ commands?: unknown[] }>({ type: "get_available_commands" }),
			ctx.bridge.request<{ skills: number }>("composer.skill_count"),
			pluginCount(ctx),
		]);
		const result: RpcReloadPluginsResult = {
			plugins,
			skills: skills.skills,
			commands: commands.commands?.length ?? 0,
		};
		return result;
	},

	set_force_tool: async (command, ctx) => {
		const { tool, clear } = forceToolCommand.parse(command);
		if ((clear === true) === (tool !== undefined))
			throw new Error("set_force_tool takes exactly one of tool or clear.");
		return ctx.bridge.request("composer.set_force_tool", clear === true ? { clear: true } : { tool });
	},

	// Arming is stock /prewalk (its resolution/auth failures print as command output); disarming needs the session.
	set_prewalk: async (command, ctx) => {
		const enabled = z.boolean().parse(command.enabled);
		if (!enabled) return ctx.bridge.request("composer.disarm_prewalk");
		await runSlashCommand(ctx, "/prewalk");
		const { armed } = await ctx.bridge.request<{ armed: boolean }>("composer.prewalk_armed");
		if (!armed) throw new Error("Prewalk was not armed; omp reported the reason in the session.");
		return { enabled: true };
	},

	get_active_tools: async (_command, ctx): Promise<RpcActiveToolsResult> => {
		const [state, extras] = await Promise.all([
			ctx.send<RpcSessionState>({ type: "get_state" }),
			ctx.bridge.request<{ sources: Record<string, RpcToolSource>; mounted: RpcActiveTool[] }>(
				"composer.tool_extras",
			),
		]);
		return {
			tools: [
				...(state.dumpTools ?? []).map(tool => ({
					name: tool.name,
					description: tool.description,
					source: extras.sources[tool.name] ?? "extension",
				})),
				...extras.mounted,
			],
		};
	},

	// Context inspector (bridge context-inspect.ts): every entry of the live context with its tokens.
	get_context_inspect: async (command, ctx) =>
		ctx.bridge.request("context.inspect", { entries: z.boolean().optional().parse(command.entries) !== false }),

	get_context_entry: async (command, ctx) =>
		ctx.bridge.request("context.entry", { id: z.string().min(1).parse(command.entryId) }),

	get_jobs: async (_command, ctx) => {
		const rows = await ctx.bridge.request<BridgeJobRow[]>("composer.jobs");
		const result: RpcJobsResult = {
			rows: rows.map(
				(row): RpcJobRow =>
					row.kind === "agent"
						? row
						: { kind: "job", job: jobItem(row.job), depth: row.depth, cancellable: row.cancellable },
			),
		};
		return result;
	},

	cancel_job: async (command, ctx) =>
		ctx.bridge.request("composer.cancel_job", { id: z.string().min(1).parse(command.jobId) }),

	share_session: async (command, ctx) =>
		ctx.bridge.request("composer.share", { snapshotId: z.string().optional().parse(command.snapshotId) }),

	// Stock RPC `cycle_model` is forward-only; the session's own cycle (scoped models included) takes a direction.
	cycle_model: async (command, ctx) => {
		const direction = z.enum(["forward", "backward"]).optional().parse(command.direction);
		if (direction === "backward") return ctx.bridge.request("composer.cycle_model_backward");
		return ctx.send({ type: "cycle_model" });
	},

	// Stock acks with no data; the renderer applies the authoritative selector/effective pair.
	set_thinking_level: async (command, ctx) => {
		const level = z.string().min(1).parse(command.level);
		await ctx.send({ type: "set_thinking_level", level });
		const [state, extras] = await Promise.all([
			ctx.send<RpcSessionState>({ type: "get_state" }),
			stateRead<StateExtras>(ctx, "composer.state"),
		]);
		const result: RpcThinkingLevelState = {
			thinkingLevel: state.thinkingLevel,
			thinkingConfigured: extras?.thinkingConfigured ?? (level === "auto" ? "auto" : state.thinkingLevel),
		};
		return result;
	},
};
