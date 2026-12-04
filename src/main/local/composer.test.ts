import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { RM_TEMP, writeFakeOmp } from "../test-fake-omp";
import { handlers } from "./composer";
import { type BridgeClient, type LocalCommandContext, LocalCommandError } from "./types";

const STOCK_STATE = { sessionId: "s1", sessionFile: "/s/1.jsonl", thinkingLevel: "high", isStreaming: false };

function fakeContext(
	options: { bridge?: Record<string, unknown>; stock?: Record<string, unknown>; connected?: boolean } = {},
): LocalCommandContext {
	const stock: Record<string, unknown> = {
		get_state: STOCK_STATE,
		get_available_thinking_levels: { levels: ["off", "low", "high"] },
		...options.stock,
	};
	const bridge: BridgeClient = {
		connected: options.connected ?? true,
		async request<T>(method: string): Promise<T> {
			if (!options.bridge || !Object.hasOwn(options.bridge, method)) throw new Error(`no ${method}`);
			return options.bridge[method] as T;
		},
	};
	return {
		cwd: "/spawn",
		omp: { bin: "omp", version: "18.6.1", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
		async send<T>(command: { type: string }): Promise<T> {
			if (!Object.hasOwn(stock, command.type)) throw new Error(`unexpected stock ${command.type}`);
			return stock[command.type] as T;
		},
		bridge,
	};
}

describe("get_state", () => {
	it("adds the bridge extras to stock state and drops `off` from the reasoning levels", async () => {
		const ctx = fakeContext({
			bridge: {
				"composer.state": {
					cwd: "/moved",
					autoRetryEnabled: false,
					thinkingConfigured: "auto",
					prewalkArmed: true,
					agentsPaused: true,
					agentsPausedAt: 42,
					fastModeSupported: true,
					ultrafastSupported: true,
					ultrafastEnabled: true,
				},
			},
		});
		await expect(handlers.get_state({ type: "get_state" }, ctx)).resolves.toEqual({
			...STOCK_STATE,
			cwd: "/moved",
			autoRetryEnabled: false,
			thinkingConfigured: "auto",
			availableThinkingLevels: ["low", "high"],
			prewalkArmed: true,
			agentsPaused: true,
			agentsPausedAt: 42,
			fastModeSupported: true,
			ultrafastSupported: true,
			ultrafastEnabled: true,
		});
	});

	it("keeps stock auto while the bridge is offline", async () => {
		const ctx = fakeContext({
			connected: false,
			stock: { get_state: { ...STOCK_STATE, configuredThinkingLevel: "auto" } },
		});
		await expect(handlers.get_state({ type: "get_state" }, ctx)).resolves.toMatchObject({
			thinkingLevel: "high",
			thinkingConfigured: "auto",
		});
	});

	it("runs stock /fast ultra through the bridge", async () => {
		const ctx = fakeContext({
			bridge: { "composer.set_ultrafast": { enabled: true, active: true, ultrafast: true } },
		});
		await expect(handlers.set_ultrafast_mode({ type: "set_ultrafast_mode", enabled: true }, ctx)).resolves.toEqual({
			enabled: true,
			active: true,
			ultrafast: true,
		});
		await expect(handlers.set_ultrafast_mode({ type: "set_ultrafast_mode" } as never, ctx)).rejects.toThrow();
	});

	it.skipIf(process.platform === "win32")(
		"reports the resolved folder when omp names it through a symlink (omp 19.4.1's `/tmp/…`)",
		async () => {
			const root = mkdtempSync(join(tmpdir(), "momo-state-cwd-"));
			onTestFinished(() => rmSync(root, RM_TEMP));
			const real = join(realpathSync(root), "real");
			mkdirSync(real);
			const link = join(root, "link");
			symlinkSync(real, link);
			const reported = await handlers.get_state(
				{ type: "get_state" },
				fakeContext({ bridge: { "composer.state": { cwd: link } } }),
			);
			expect(reported).toMatchObject({ cwd: real });
			// A folder that is gone keeps the spelling omp gave.
			const gone = await handlers.get_state(
				{ type: "get_state" },
				fakeContext({ bridge: { "composer.state": { cwd: "/gone/never-made" } } }),
			);
			expect(gone).toMatchObject({ cwd: "/gone/never-made" });
		},
	);

	it("still answers with safe defaults when the bridge is down", async () => {
		const state = await handlers.get_state({ type: "get_state" }, fakeContext({ connected: false }));
		expect(state).toMatchObject({
			sessionId: "s1",
			cwd: "/spawn",
			autoRetryEnabled: true,
			thinkingConfigured: "high",
			prewalkArmed: false,
			agentsPaused: false,
		});
		expect(state).not.toHaveProperty("agentsPausedAt");
	});

	it("survives a failing bridge method", async () => {
		const state = await handlers.get_state({ type: "get_state" }, fakeContext({ bridge: {} }));
		expect(state).toMatchObject({ cwd: "/spawn", agentsPaused: false });
	});

	it("names the person's model beside stock's while a fallback answers, and nothing otherwise", async () => {
		const fable = { provider: "anthropic", id: "claude-fable-5-2", name: "Claude Fable 5.2" };
		const running = { ...STOCK_STATE, model: { provider: "openai-codex", id: "gpt-6.1-sol" } };
		const during = await handlers.get_state(
			{ type: "get_state" },
			fakeContext({ stock: { get_state: running }, bridge: { model_choice: { chosen: fable } } }),
		);
		expect(during).toMatchObject({ model: running.model, chosenModel: fable });
		const own = await handlers.get_state(
			{ type: "get_state" },
			fakeContext({ stock: { get_state: running }, bridge: { model_choice: { chosen: null } } }),
		);
		expect(own).not.toHaveProperty("chosenModel");
	});
});

describe("stock composer authority", () => {
	it("keeps forward cycling on stock RPC and only routes backward through the bridge", async () => {
		const ctx = fakeContext({
			stock: { cycle_model: { model: { id: "forward" } } },
			bridge: { "composer.cycle_model_backward": { model: { id: "backward" } } },
		});
		await expect(handlers.cycle_model({ type: "cycle_model" }, ctx)).resolves.toEqual({ model: { id: "forward" } });
		await expect(handlers.cycle_model({ type: "cycle_model", direction: "forward" }, ctx)).resolves.toEqual({
			model: { id: "forward" },
		});
		await expect(handlers.cycle_model({ type: "cycle_model", direction: "backward" }, ctx)).resolves.toEqual({
			model: { id: "backward" },
		});
	});

	it("reads the resolved thinking level from get_state, not composer extras", async () => {
		const ctx = fakeContext({
			stock: { set_thinking_level: {} },
			bridge: { "composer.state": { thinkingConfigured: "auto", thinkingLevel: "low" } },
		});
		await expect(handlers.set_thinking_level({ type: "set_thinking_level", level: "auto" }, ctx)).resolves.toEqual({
			thinkingLevel: "high",
			thinkingConfigured: "auto",
		});
	});

	it("leaves out the system prompt and tool schemas when asked brief, and keeps them otherwise", async () => {
		// The page's own reads (the 15 s liveness probe, every turn's re-sync) use none of the two, and a 90-tool session's
		// pair was about 750 KB: a paired device viewing one host tab received 3 MB a minute of it.
		const heavy = { ...STOCK_STATE, systemPrompt: ["x".repeat(1000)], dumpTools: [{ name: "read" }] };
		const ctx = fakeContext({ stock: { get_state: heavy } });
		const brief = await handlers.get_state({ type: "get_state", brief: true }, ctx);
		expect(brief).not.toHaveProperty("systemPrompt");
		expect(brief).not.toHaveProperty("dumpTools");
		expect(brief).toMatchObject({ sessionId: "s1", isStreaming: false });
		const whole = await handlers.get_state({ type: "get_state" }, ctx);
		expect(whole).toMatchObject({ systemPrompt: heavy.systemPrompt, dumpTools: heavy.dumpTools });
	});

	it("uses stock tool descriptions and retains provenance plus mounted tools", async () => {
		const ctx = fakeContext({
			stock: { get_state: { ...STOCK_STATE, dumpTools: [{ name: "read", description: "Stock description" }] } },
			bridge: {
				"composer.tool_extras": {
					sources: { read: "builtin" },
					mounted: [{ name: "xd://tool", description: "Mounted", source: "extension" }],
				},
			},
		});
		await expect(handlers.get_active_tools({ type: "get_active_tools" }, ctx)).resolves.toEqual({
			tools: [
				{ name: "read", description: "Stock description", source: "builtin" },
				{ name: "xd://tool", description: "Mounted", source: "extension" },
			],
		});
	});
});

it("refreshes plugin counts from stock in the session directory with the inherited colors", async () => {
	const cwd = realpathSync(mkdtempSync(join(tmpdir(), "omp plugin count ")));
	onTestFinished(() => rmSync(cwd, RM_TEMP));
	vi.stubEnv("FORCE_COLOR", "2");
	onTestFinished(() => {
		vi.unstubAllEnvs();
	});
	const bin = await writeFakeOmp(
		cwd,
		`
		import { readFileSync } from "node:fs";
		if (process.argv.slice(2).join(" ") !== "plugin list --json" || process.env.FORCE_COLOR !== "2") process.exit(2);
		const exit = Number(readFileSync("exit", "utf8"));
		process.stdout.write(JSON.stringify({ installed: [1, 2], other: [3], nested: { ignored: [4] } }));
		process.exitCode = exit;
		`,
	);
	const ctx = fakeContext({
		bridge: { "composer.skill_count": { skills: 7 } },
		stock: { get_available_commands: { commands: [{ name: "reload-plugins", source: "builtin" }] }, prompt: {} },
	});
	ctx.cwd = cwd;
	ctx.omp = { ...ctx.omp, bin, basePath: process.env.PATH ?? "" };
	const refresh = () => handlers.reload_plugins({ type: "reload_plugins" }, ctx);
	writeFileSync(join(cwd, "exit"), "0");
	await expect(refresh()).resolves.toEqual({ plugins: 3, skills: 7, commands: 1 });
	writeFileSync(join(cwd, "exit"), "1");
	await expect(refresh()).resolves.toEqual({ plugins: 0, skills: 7, commands: 1 });
	ctx.omp = { ...ctx.omp, bin: join(cwd, "missing") };
	await expect(refresh()).rejects.toThrow(/ENOENT/);
});

describe("composer actions", () => {
	it("maps the bridge's job rows onto the renderer's rows, nesting and cancellability intact", async () => {
		const ctx = fakeContext({
			bridge: {
				"composer.jobs": [
					{
						kind: "job",
						depth: 0,
						cancellable: true,
						job: {
							id: "j1",
							type: "bash",
							status: "running",
							label: "sleep",
							startTime: 1,
							command: "sleep 9",
							ownerId: "Main",
							resultPreview: "live output",
							cancellationPending: true,
							previewTruncated: true,
						},
					},
					{
						kind: "job",
						depth: 0,
						cancellable: true,
						job: {
							id: "j2",
							type: "task",
							status: "completed",
							label: "t",
							startTime: 2,
							endTime: 5,
							agentId: "a",
						},
					},
					{
						kind: "job",
						depth: 1,
						cancellable: false,
						job: { id: "j3", type: "bash", status: "running", label: "nested", startTime: 3, ownerId: "a" },
					},
					{ kind: "agent", agentId: "b", depth: 1 },
				],
			},
		});
		await expect(handlers.get_jobs({ type: "get_jobs" }, ctx)).resolves.toEqual({
			rows: [
				{
					kind: "job",
					depth: 0,
					cancellable: true,
					job: {
						id: "j1",
						type: "bash",
						status: "running",
						label: "sleep",
						startTime: 1,
						resultPreview: "live output",
						cancellationPending: true,
						previewTruncated: true,
					},
				},
				{
					kind: "job",
					depth: 0,
					cancellable: true,
					job: { id: "j2", type: "task", status: "completed", label: "t", startTime: 2, endedAt: 5, agentId: "a" },
				},
				{
					kind: "job",
					depth: 1,
					cancellable: false,
					job: { id: "j3", type: "bash", status: "running", label: "nested", startTime: 3 },
				},
				{ kind: "agent", agentId: "b", depth: 1 },
			],
		});
	});

	it("routes cancellation to stock through the bridge", async () => {
		const ctx = fakeContext({ bridge: { "composer.cancel_job": { cancelled: true } } });
		await expect(handlers.cancel_job({ type: "cancel_job", jobId: "j1" }, ctx)).resolves.toEqual({ cancelled: true });
	});

	it("refuses /fresh with code busy while streaming", async () => {
		const ctx = fakeContext({ stock: { get_state: { ...STOCK_STATE, isStreaming: true } } });
		const refusal = handlers.fresh({ type: "fresh" }, ctx);
		await expect(refusal).rejects.toBeInstanceOf(LocalCommandError);
		await expect(refusal).rejects.toMatchObject({ code: "busy" });
	});

	it("maps a refused context reset to code busy", async () => {
		const ctx = fakeContext({ bridge: { "composer.clear_context": null } });
		await expect(handlers.clear_context({ type: "clear_context" }, ctx)).rejects.toMatchObject({ code: "busy" });
	});

	it("takes exactly one of tool or clear for set_force_tool", async () => {
		const ctx = fakeContext();
		await expect(handlers.set_force_tool({ type: "set_force_tool" }, ctx)).rejects.toThrow(/exactly one/);
		await expect(handlers.set_force_tool({ type: "set_force_tool", tool: "read", clear: true }, ctx)).rejects.toThrow(
			/exactly one/,
		);
	});
});

describe("restore_interrupted", () => {
	it("runs stock restoreSession through the bridge and returns what it went on with", async () => {
		const ctx = fakeContext({ bridge: { "composer.restore_interrupted": { turn: true, subagents: ["0-Explore"] } } });
		await expect(handlers.restore_interrupted({ type: "restore_interrupted" }, ctx)).resolves.toEqual({
			turn: true,
			subagents: ["0-Explore"],
		});
	});

	it("fails with the bridge's reason when this omp has no restoreSession", async () => {
		const ctx = fakeContext();
		await expect(handlers.restore_interrupted({ type: "restore_interrupted" }, ctx)).rejects.toThrow(
			"no composer.restore_interrupted",
		);
	});
});
