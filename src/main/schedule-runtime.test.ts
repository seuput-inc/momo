import { access, chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../shared/accounts";
import type { Schedule, ScheduleRun } from "../shared/schedules";
import { AccountsCoreBridge } from "./accounts-bridge";
import { core, stopCore } from "./core/process";
import { nativeBinPath } from "./native-bin";
import { ScheduleService, scheduleRunLauncher } from "./schedules";
import { RM_TEMP } from "./test-fake-omp";

describe("headless schedules on a profile without OMP", () => {
	let dir: string;
	let accounts: AccountsCoreBridge;
	let antigravityId: string;
	const clis = [
		["agy", "antigravity", "ANTIGRAVITY_GEMINI_DIR"],
		["claude", "claude_code", "CLAUDE_CONFIG_DIR"],
		["codex", "codex", "CODEX_HOME"],
	] as const;
	const omp = vi.fn((): never => {
		throw new Error("unexpected omp lookup");
	});
	const launch = scheduleRunLauncher({ select: model => accounts.scheduleSelection(model), omp, env: omp });

	async function run(
		name: string,
		model: string | null,
		thinking: Schedule["thinking"] = "auto",
		autoApprove = false,
	) {
		const prompt = `scheduled prompt ${name}`;
		const schedule: Schedule = {
			id: name,
			name,
			prompt,
			cwd: dir,
			model,
			enabled: true,
			thinking,
			autoApprove,
			createdAt: new Date().toISOString(),
			frequency: { kind: "interval", minutes: 10 },
		};
		const files = { prompt: join(dir, `${name}.prompt`), log: join(dir, `${name}.log`) };
		await writeFile(files.prompt, prompt);
		return launch(schedule, files);
	}

	beforeAll(async () => {
		nativeBinPath("momo-core"); // Vitest stages native binaries on first lookup, before the test replaces HOME.
		dir = await mkdtemp(join(tmpdir(), "momo-schedule-runtime-"));
		const bin = join(dir, "bin");
		await mkdir(bin);
		vi.stubEnv("MOMO_TEST_CLI_DIRS", bin);
		vi.stubEnv("HOME", dir);
		vi.stubEnv("USERPROFILE", dir);
		const fixture = fileURLToPath(new URL("./test-fixtures/schedule-cli.mjs", import.meta.url));
		const stored = [];
		for (const [cli, provider, env_var] of clis) {
			const win = process.platform === "win32";
			const shim = join(bin, cli + (win ? ".cmd" : ""));
			await writeFile(
				shim,
				win
					? `@"${process.execPath}" "${fixture}" ${cli} %*\r\n`
					: `#!/usr/bin/env node\nprocess.argv.splice(2, 0, "${cli}");\n${await readFile(fixture, "utf8")}`,
			);
			await chmod(shim, 0o755);
			if (cli === "agy") continue;
			const id = `acc_${provider}`;
			const model = cli === "claude" ? "sonnet" : `model-${provider}`;
			await mkdir(join(dir, "accounts", id), { recursive: true });
			stored.push({
				id,
				kind: "provider_cli",
				backend: { kind: "provider_cli", provider },
				label: cli,
				enabled: true,
				storageSpec: { kind: "managed_cli_home", isolated: true, relative_dir: id, env_var },
				cachedModels: [{ id: model, name: model, provider, reasoning: true, reasoningEfforts: ["high"] }],
				status: { state: "ready" },
				createdAtMs: 1,
				updatedAtMs: 1,
			});
		}
		await writeFile(join(dir, "accounts.json"), JSON.stringify({ version: 2, revision: 1, accounts: stored }));
		await writeFile(
			join(dir, "orchestration.json"),
			JSON.stringify({
				version: 1,
				revision: 1,
				config: {
					defaultCoordinator: { accountId: "acc_claude_code", modelId: "sonnet" },
				},
			}),
		);
		core().userDataDir = dir;
		accounts = new AccountsCoreBridge(dir);
		await accounts.connect(core());
		const tokenDir = join(dir, ".gemini", "antigravity-cli");
		await mkdir(tokenDir, { recursive: true });
		await writeFile(
			join(tokenDir, "antigravity-oauth-token"),
			JSON.stringify({ token: { access_token: "fixture" } }),
		);
		const { result } = await core().call<{ account?: RegisteredAccount; status: string; error?: string }>(
			"accounts.addCliStart",
			{ backend: { kind: "provider_cli", provider: "antigravity" }, label: "agy", mode: "import_host" },
		);
		expect(result.status, result.error).toBe("completed");
		antigravityId = result.account!.id;
		await accounts.syncFromCore(core());
	});

	afterAll(async () => {
		accounts?.dispose();
		await stopCore();
		vi.unstubAllEnvs();
		await rm(dir, RM_TEMP);
	});

	it.each(clis)("runs %s through the registered CLI profile", async (cli, backend) => {
		const selector = cli === "claude" ? null : `backend:${backend}:model-${backend}`;
		const process = await run(cli, selector);
		try {
			const result = await process.done;
			expect(result.code, result.error).toBe(0);
			const log = await readFile(join(dir, `${cli}.log`), "utf8");
			expect(log).toContain(`scheduled ${cli} with `);
			expect(log).toContain(cli === "agy" ? antigravityId : join("accounts", `acc_${backend}`));
			if (cli === "codex") expect(log).toContain("approval=decline");
			if (cli === "claude") expect(log).toContain("effort=default mode=default");
			expect(omp).not.toHaveBeenCalled();
		} finally {
			process.stop();
		}
	});

	it("passes the supported effort and explicit full access to Claude after a retry", async () => {
		const process = await run("unattended", null, "high", true);
		try {
			const result = await process.done;
			expect(result.code, result.error).toBe(0);
			const log = await readFile(join(dir, "unattended.log"), "utf8");
			expect(log).toContain("effort=high mode=bypassPermissions");
			expect(log).not.toContain("retrying test request");
		} finally {
			process.stop();
		}
	});

	it("uses the registered Direct API endpoint and key, streams its answer and stops a pending request", async () => {
		const received: Array<{ authorization?: string; model: string; prompt: string; effort?: string }> = [];
		const pending = Promise.withResolvers<void>();
		const disconnected = Promise.withResolvers<void>();
		const server = createServer(async (req, res) => {
			if (req.url !== "/v1/chat/completions") {
				res.end(JSON.stringify({ data: [] }));
				return;
			}
			let body = "";
			for await (const chunk of req) body += chunk;
			const { model, messages, reasoning_effort: effort } = JSON.parse(body);
			const prompt = messages.at(-1).content;
			received.push({ authorization: req.headers.authorization, model, prompt, effort });
			res.writeHead(200, { "Content-Type": "text/event-stream" });
			if (prompt === "scheduled prompt pending") {
				res.once("close", disconnected.resolve);
				res.flushHeaders();
				pending.resolve();
				return;
			}
			res.end(
				'data: {"choices":[{"delta":{"content":"scheduled reply"}}]}\n\ndata: {"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":3}}\n\ndata: [DONE]\n\n',
			);
		});
		await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
		try {
			const { result } = await core().call<{ account: RegisteredAccount }>("accounts.addApi", {
				backend: { kind: "direct_api", provider: "open_ai_compatible" },
				label: "Test endpoint",
				apiKey: "fixture-secret",
				customBaseUrl: `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1`,
			});
			await accounts.syncFromCore(core());
			const selector = `account:${result.account.id}:schedule-model`;
			const finished = Promise.withResolvers<ScheduleRun>();
			const resultText = Promise.withResolvers<string>();
			const service = new ScheduleService({
				file: join(dir, "schedules.json"),
				logDir: join(dir, "runs"),
				launch,
				onState: state => {
					const run = state.runs[0];
					if (run && run.status !== "running") finished.resolve(run);
				},
				result: (_name, _to, text) => resultText.resolve(text),
			});
			try {
				await service.start();
				const { id } = await service.create({
					name: "api",
					cwd: dir,
					prompt: "scheduled prompt api",
					model: selector,
					thinking: "off",
					autoApprove: false,
					enabled: true,
					frequency: { kind: "interval", minutes: 10 },
					resultsTo: { kind: "notify" },
				});
				await service.command({ action: "runNow", id });
				const row = await finished.promise;
				expect(row).toMatchObject({
					status: "succeeded",
					usage: expect.objectContaining({ input: 7, output: 3 }),
					session: expect.stringContaining("momo-journal:openai_compatible:"),
				});
				expect(await service.readLog(row.id)).toContain("scheduled reply");
				expect(await resultText.promise).toBe("scheduled reply");
			} finally {
				await service.dispose();
			}
			expect(received[0]).toEqual({
				authorization: "Bearer fixture-secret",
				effort: undefined,
				model: "schedule-model",
				prompt: expect.stringContaining("scheduled prompt api"),
			});
			const waiting = await run("pending", selector);
			try {
				await Promise.race([
					pending.promise,
					waiting.done.then(() => {
						throw new Error("turn ended early");
					}),
				]);
			} finally {
				waiting.stop();
			}
			expect(await waiting.done).toMatchObject({ code: 130 });
			await disconnected.promise;
			expect(omp).not.toHaveBeenCalled();
			await expect(access(join(dir, ".omp"))).rejects.toMatchObject({ code: "ENOENT" });
		} finally {
			server.closeAllConnections();
			await new Promise<void>(resolve => server.close(() => resolve()));
		}
	});
});
