/** The paired-host client of the core's caller-owned model research run. The page and host share the request,
 * prompt and returned-plan contract; the core owns the child, the deadline, admission and progress. */
import { ipcErrorCode } from "../shared/ipc-error-codes";
import type { IpcModelSetupRunResult } from "../shared/ipc-types";
import {
	buildModelSetupPrompt,
	MODEL_SETUP_TIMEOUT_MS,
	type ModelSetupRequest,
	ModelSetupRequestSchema,
	type ModelSetupStatus,
	parseModelSetupPlan,
} from "../shared/model-setup";
import { modelNotStarted } from "../shared/rpc-types";
import { CoreError, core } from "./core/process";

type Failure = Extract<IpcModelSetupRunResult, { success: false }>;

interface Prepared {
	request: ModelSetupRequest;
	researchModel: string;
	prompt: string;
}

/** Called for requests from both the core's page route and the paired host. */
export function prepareModelSetup(input: unknown): Prepared | { failure: Failure } {
	const parsed = ModelSetupRequestSchema.safeParse(input);
	if (!parsed.success)
		return {
			failure: modelNotStarted({
				success: false,
				error: `Invalid model setup request: ${parsed.error.issues[0]?.message ?? ""}`,
				code: "model_setup_invalid",
			}),
		};
	const request = parsed.data;
	return { request, researchModel: request.researchModel, prompt: buildModelSetupPrompt(request) };
}

export function finishModelSetup(request: ModelSetupRequest, reply: string): IpcModelSetupRunResult {
	try {
		return { success: true, ...parseModelSetupPlan(reply, request) };
	} catch (error) {
		const code = ipcErrorCode(error);
		return {
			success: false,
			error: error instanceof Error ? error.message : String(error),
			...(code ? { code } : {}),
			reply: reply.slice(0, 4_000),
		};
	}
}

/** The core attests a refund only for an admission or launch refusal before any omp started. */
export async function runModelSetup(caller: string, request: unknown): Promise<IpcModelSetupRunResult> {
	try {
		const { result } = await core().call<{ value: IpcModelSetupRunResult; notStarted: boolean }>(
			"stats.runModelSetup",
			{ caller, request },
			{ timeoutMs: MODEL_SETUP_TIMEOUT_MS + 10_000 },
		);
		return result.notStarted ? modelNotStarted(result.value) : result.value;
	} catch (error) {
		return { success: false, error: error instanceof Error ? error.message : String(error) };
	}
}

/** Status and abort apply only to runs owned by the current core. */
export async function callLiveRunner<T>(method: string, caller: string, idle: T): Promise<T> {
	const host = core();
	const generation = host.generation;
	if (!generation) return idle;
	try {
		return (await host.call<T>(method, { caller }, { generation })).result;
	} catch (error) {
		if (error instanceof CoreError && (error.code === "core_exited" || error.code === "core_unavailable"))
			return idle;
		throw error;
	}
}

export function modelSetupStatus(caller: string): Promise<ModelSetupStatus> {
	return callLiveRunner<ModelSetupStatus>("stats.modelSetupStatus", caller, { running: false });
}

export function abortModelSetup(caller: string): Promise<boolean> {
	return callLiveRunner("stats.abortModelSetup", caller, false);
}
