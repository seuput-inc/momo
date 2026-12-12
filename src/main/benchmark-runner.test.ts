import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import type { IpcBenchmarkRunOptions } from "../shared/ipc-types";
import { MODEL_NOT_STARTED } from "../shared/rpc-types";
import { abortBenchmark, runBenchmark } from "./benchmark-runner";
import { core } from "./core/process";
import { runnerProfile } from "./machine-services-fixture";
import { RM_TEMP, writeFakeOmp } from "./test-fake-omp";

const OPTIONS: IpcBenchmarkRunOptions = {
	models: ["anthropic/opus", "openai/gpt-5.6"],
	profile: "mix",
	runs: 3,
	parallel: 2,
};

interface Launch {
	bin: string;
	env: NodeJS.ProcessEnv;
}

async function withLauncher(
	source: string,
	check: (
		launch: Launch,
		cwd: string,
		run: (options?: IpcBenchmarkRunOptions) => ReturnType<typeof runBenchmark>,
	) => Promise<void>,
) {
	const cwd = await mkdtemp(join(tmpdir(), "omp-benchmark-"));
	const launch = {
		bin: await writeFakeOmp(cwd, source),
		env: {
			PATH: process.env.PATH,
			SystemRoot: process.env.SystemRoot,
			HOME: cwd,
			USERPROFILE: cwd,
			TEMP: cwd,
			TMP: cwd,
			BENCHMARK_TEST: "fixture",
		},
	};
	const close = await runnerProfile(() => launch.bin);
	try {
		// The active desktop binds its environment once. Rebind after a fixture adds a listener.
		await core().call("stock.bind", { bridgeDir: cwd, env: launch.env });
		await check(launch, cwd, (options = OPTIONS) => runBenchmark(cwd, options, cwd));
	} finally {
		await abortBenchmark(cwd);
		close();
		await rm(cwd, RM_TEMP);
	}
}

describe("benchmark runner contract", { timeout: 30_000 }, () => {
	it("runs the selected launcher in the host workspace and accepts its JSON on a nonzero exit", async () => {
		const model = "local/한 글 & ! %BENCHMARK_TEST%";
		await withLauncher(
			`import { writeFileSync } from "node:fs";
			writeFileSync("args.json", JSON.stringify([process.argv.slice(2), process.env.BENCHMARK_TEST, process.env.OTEL_SDK_DISABLED, process.env.HTTPS_PROXY]));
			console.error("fixture warning");
			console.log('{"runs":3,"models":[],"failures":1}'); process.exitCode = 7;`,
			async (launch, cwd, run) => {
				// A .cmd is the launcher itself, even beside a file matching Rust Command's appended .exe candidate.
				if (process.platform === "win32") await writeFile(`${launch.bin}.exe`, "not an executable");
				const answer = await run({ ...OPTIONS, models: [...OPTIONS.models, model, ` ${model} `], maxTokens: 17 });
				expect(answer).toEqual({
					success: true,
					exitCode: 7,
					summary: { runs: 3, models: [], failures: 1 },
					stderr: "fixture warning",
				});
				expect(JSON.parse(await readFile(join(cwd, "args.json"), "utf8"))).toEqual([
					[
						"bench",
						...OPTIONS.models,
						model,
						"--profile",
						"mix",
						"--runs",
						"3",
						"--par",
						"2",
						"--json",
						"--max-tokens",
						"17",
					],
					"fixture",
					"true",
					"http://fixture.invalid:3210",
				]);
				await expect(run({ ...OPTIONS, models: ["--help"] })).resolves.toMatchObject({
					success: false,
					code: "benchmark_invalid_model",
					error: "[benchmark_invalid_model] Invalid model selector",
				});
				const missing = join(cwd, "missing-omp.exe");
				launch.bin = missing;
				const failed = await run();
				expect(MODEL_NOT_STARTED in failed).toBe(true);
				expect(failed).toMatchObject({
					success: false,
					error: `spawn ${missing} ENOENT`,
				});
			},
		);
	});

	it("waits for a wrapper's omp to finish writing after the wrapper exits", async () => {
		// On Windows libuv puts every child it starts in a kill-on-close job of the starting process, so the omp of a
		// wrapper that exits first must be started detached to outlive it at all.
		await withLauncher(
			`import { spawn } from "node:child_process";
			 const script = 'process.stdin.resume(); process.stdin.on("end", () => console.log(JSON.stringify({runs:1,models:[],failures:0})))';
			 spawn(process.execPath, ["-e", script], {stdio:["pipe","inherit","inherit"], detached: process.platform === "win32"});
			 process.exit(7);`,
			async (_launch, _cwd, run) => {
				await expect(run()).resolves.toMatchObject({ success: true, exitCode: 7 });
			},
		);
	});

	it("charges a launcher that starts and exits 127 with no report", async () => {
		await withLauncher("process.exit(127)", async (_launch, _cwd, run) => {
			const result = await run();
			expect(result.success).toBe(false);
			expect(MODEL_NOT_STARTED in result).toBe(false);
		});
	});

	it("ends a running launcher before releasing its caller slot", async () => {
		await withLauncher(
			'import { connect } from "node:net"; connect(Number(process.env.PORT), "127.0.0.1");',
			async (launch, cwd, run) => {
				const server = createServer();
				server.listen(0, "127.0.0.1");
				try {
					await once(server, "listening");
					const where = server.address();
					if (!where || typeof where === "string") throw new Error("missing listener");
					const connected = once(server, "connection");
					launch.env.PORT = String(where.port);
					await core().call("stock.bind", { bridgeDir: cwd, env: launch.env });
					const ongoing = run();
					const [socket] = await Promise.race([
						connected,
						ongoing.then(result => {
							throw new Error(`launcher ended before connecting: ${JSON.stringify(result)}`);
						}),
					]);
					// Windows resets the connection of a process it ended (ECONNRESET), POSIX closes it: either way it ends
					// with `close`. Not `once(socket, "close")`, which rejects on the reset's `error` that comes first.
					const ended = (socket as Socket).resume().on("error", () => {});
					const closed = new Promise<void>(resolve => ended.once("close", () => resolve()));
					await expect(run()).resolves.toMatchObject({ code: "benchmark_running" });
					await expect(abortBenchmark(cwd)).resolves.toBe(true);
					await expect(ongoing).resolves.toMatchObject({ success: false, error: "Benchmark cancelled" });
					await closed;
					await expect(abortBenchmark(cwd)).resolves.toBe(false);
				} finally {
					server.close();
				}
			},
		);
	});

	it.skipIf(process.platform === "win32")("keeps a signal exit distinct from exit code 1", async () => {
		await withLauncher(
			`process.stdout.write('{"runs":1,"models":[],"failures":0}', () => process.kill(process.pid, "SIGKILL"));`,
			async (_launch, _cwd, run) => {
				await expect(run()).resolves.toMatchObject({ success: true, exitCode: null });
			},
		);
	});

	it("registers and cancels a run in the same tick without opening a second slot", async () => {
		await withLauncher('console.log(\'{"runs":1,"models":[],"failures":0}\');', async (_launch, cwd, run) => {
			const ongoing = run();
			const second = run();
			await expect(abortBenchmark(cwd)).resolves.toBe(true);
			await expect(second).resolves.toMatchObject({ code: "benchmark_running" });
			await expect(ongoing).resolves.toMatchObject({ success: false, error: "Benchmark cancelled" });
			await expect(abortBenchmark(cwd)).resolves.toBe(false);
		});
	});

	it("stops the launcher on the 15-minute deadline", async () => {
		await withLauncher('console.log(\'{"runs":1,"models":[],"failures":0}\');', async (_launch, _cwd, run) => {
			// The supervisor receives the absolute deadline and uses its monotonic clock from there.
			await core().call("clock.manual", { nowMs: 0 });
			try {
				await expect(run()).resolves.toMatchObject({
					success: false,
					error: "Benchmark timed out after 15 minutes",
				});
			} finally {
				await core().call("clock.real");
			}
		});
	});

	it("counts stderr and stdout against the same 8 MiB limit", async () => {
		await withLauncher(
			`await Bun.write(Bun.stderr, "e".repeat(4 * 1024 * 1024));
			await Bun.write(Bun.stdout, "o".repeat(4 * 1024 * 1024 + 1));`,
			async (_launch, _cwd, run) => {
				const answer = await run();
				expect(answer.success ? undefined : answer.error).toBe("Benchmark output exceeded 8 MiB");
				expect(answer.stderr?.length).toBeGreaterThan(3 * 1024 * 1024);
			},
		);
	});

	it("rejects a malformed nested report after a real run", async () => {
		await withLauncher(
			`console.log(JSON.stringify({ runs: 1, models: [{ model: "one", results: null }], failures: 0 }));`,
			async (_launch, _cwd, run) => {
				const result = await run();
				expect(result).toMatchObject({ success: false, error: "Benchmark returned malformed JSON" });
				expect(MODEL_NOT_STARTED in result).toBe(false);
			},
		);
	});
});
