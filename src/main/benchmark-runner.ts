import type { IpcBenchmarkRunOptions, IpcBenchmarkRunResult } from "../shared/ipc-types";
import { modelNotStarted } from "../shared/rpc-types";
import { core } from "./core/process";
import { callLiveRunner } from "./model-setup-runner";

export const BENCHMARK_TIMEOUT_MS = 15 * 60 * 1000;

/** A paired caller's reservation, launch and cancellation all belong to the core. */
export async function runBenchmark(
	caller: string,
	options: IpcBenchmarkRunOptions,
	cwd: string | null,
): Promise<IpcBenchmarkRunResult> {
	const { result } = await core().call<{ value: IpcBenchmarkRunResult; notStarted: boolean }>(
		"stats.runBenchmark",
		{ caller, options, cwd },
		{ timeoutMs: BENCHMARK_TIMEOUT_MS + 30_000 },
	);
	return result.notStarted ? modelNotStarted(result.value) : result.value;
}

export function abortBenchmark(caller: string): Promise<boolean> {
	return callLiveRunner("stats.abortBenchmark", caller, false);
}
