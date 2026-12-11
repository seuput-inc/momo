import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { z } from "zod";
import { codedError, ipcErrorCode } from "../shared/ipc-error-codes";
import type { IpcBenchmarkRunOptions, IpcBenchmarkRunResult, IpcBenchmarkSummary } from "../shared/ipc-types";
import { modelNotStarted } from "../shared/rpc-types";
import { nativeBinPath } from "./native-bin";

const execute = promisify(execFile);
export const BENCHMARK_TIMEOUT_MS = 15 * 60 * 1000;

function boundedInteger(name: string, value: number, min: number, max: number): number {
	if (!Number.isSafeInteger(value) || value < min || value > max) {
		throw codedError("benchmark_invalid_option", `${name} must be between ${min} and ${max}`);
	}
	return value;
}

export function benchmarkArgs(options: IpcBenchmarkRunOptions): string[] {
	if (options.models.length < 1 || options.models.length > 8)
		throw codedError("benchmark_model_count", "Select between 1 and 8 models");
	if (!(["mix", "chat", "prefill", "generation"] as const).includes(options.profile)) {
		throw codedError("benchmark_invalid_option", "Invalid benchmark profile");
	}
	const models = [
		...new Set(
			options.models.map(model => {
				const value = model.trim();
				if (!value || value.length > 200 || value.startsWith("-"))
					throw codedError("benchmark_invalid_model", "Invalid model selector");
				return value;
			}),
		),
	];
	const args = [
		"bench",
		...models,
		"--profile",
		options.profile,
		"--runs",
		String(boundedInteger("runs", options.runs, 1, 20)),
		"--par",
		String(boundedInteger("parallel", options.parallel, 1, 8)),
		"--json",
	];
	if (options.maxTokens !== undefined) {
		args.push("--max-tokens", String(boundedInteger("maxTokens", options.maxTokens, 1, 8192)));
	}
	return args;
}

const metric = z.object({
	mean: z.number().finite(),
	min: z.number().finite(),
	p50: z.number().finite(),
	p95: z.number().finite(),
	max: z.number().finite(),
});
const stats = z.object({
	ttftMs: metric,
	durationMs: metric,
	tokensPerSecond: metric,
	generationTps: metric,
	prefillTps: metric,
	inputTokens: z.number().finite(),
	outputTokens: z.number().finite(),
	cost: z.number().finite(),
});
const summary = z.object({
	runs: z.number().int().positive(),
	failures: z.number().int().nonnegative(),
	profile: z.enum(["mix", "chat", "prefill", "generation"]).optional(),
	models: z.array(
		z.object({
			selector: z.string(),
			model: z.string(),
			stats: stats.nullable(),
			byChallenge: z.record(z.string(), stats).default({}),
			results: z.array(z.object({ ok: z.boolean(), error: z.string().optional() })),
		}),
	),
});
export function parseBenchmarkSummary(stdout: string): IpcBenchmarkSummary {
	const parsed = summary.safeParse(JSON.parse(stdout));
	if (!parsed.success) throw new Error("Benchmark returned malformed JSON");
	return parsed.data;
}

type SupervisorResult = { exitCode: number | null } | { notStarted: string } | { error: string };

export function benchmarkAlreadyRunning() {
	return modelNotStarted({ success: false, error: "A benchmark is already running", code: "benchmark_running" });
}

// LocalMachine admits and stops a caller's run in the same tick. The supervisor owns the launcher.
export class BenchmarkRunner {
	#stop: (() => void) | null = null;

	get running(): boolean {
		return this.#stop !== null;
	}

	abort(): boolean {
		if (!this.#stop) return false;
		this.#stop();
		return true;
	}

	async run(
		ompBin: string,
		cwd: string,
		options: IpcBenchmarkRunOptions,
		env: NodeJS.ProcessEnv,
	): Promise<IpcBenchmarkRunResult> {
		if (this.running) return benchmarkAlreadyRunning();
		let args: string[];
		try {
			args = benchmarkArgs(options);
		} catch (error) {
			const code = ipcErrorCode(error);
			return modelNotStarted({
				success: false,
				error: error instanceof Error ? error.message : String(error),
				...(code ? { code } : {}),
			});
		}
		const benchmark = { bin: ompBin, cwd, args: args.slice(1), deadlineMs: Date.now() + BENCHMARK_TIMEOUT_MS };
		let launched = false;
		let cancelled = false;
		let stderr: string | undefined;
		try {
			const supervisor = execute(nativeBinPath("momo-core"), ["--supervise"], {
				// `env` is the omp's whole environment, laid out by the core (`benchmarkEnv`, `tools.ompRunEnv`: omp's
				// folders after the spawn PATH, telemetry off); the supervisor hands it on.
				env: { ...env, MOMO_SETUP_SPEC: JSON.stringify({ benchmark }) },
				windowsHide: true,
				// 8 MiB of stock output plus the supervisor's private header.
				encoding: "buffer",
				maxBuffer: 8 * 1024 * 1024 + 65_536,
			});
			launched = supervisor.child.pid !== undefined;
			this.#stop = () => {
				cancelled = true;
				supervisor.child.stdin?.end();
			};
			const output = await supervisor;
			stderr = output.stderr.toString("utf8") || undefined;
			const newline = output.stdout.indexOf("\n");
			const header: SupervisorResult = JSON.parse(output.stdout.toString("utf8", 0, newline));
			if ("notStarted" in header) return modelNotStarted({ success: false, error: header.notStarted, stderr });
			if (cancelled || "error" in header) {
				return { success: false, error: "error" in header ? header.error : "Benchmark cancelled", stderr };
			}
			stderr = stderr?.trim() || undefined;
			return {
				success: true,
				summary: parseBenchmarkSummary(output.stdout.toString("utf8", newline + 1)),
				exitCode: header.exitCode,
				stderr,
			};
		} catch (error) {
			const result = {
				success: false as const,
				error: error instanceof Error ? error.message : String(error),
				stderr,
			};
			// Only a supervisor that itself could not start, or its explicit notStarted answer, refunds the call.
			return launched ? result : modelNotStarted(result);
		} finally {
			this.#stop = null;
		}
	}
}
