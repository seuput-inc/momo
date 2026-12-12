/**
 * Model setup research run through the caller-keyed core service: stock `omp --mode rpc` with research
 * tools only, the prompt over the open stdin pipe, progress and the final reply read from the stock event stream,
 * and stdin closed (omp exits) once the run ends. How the stream's frames read is the core's own table
 * (`native/momo/crates/core/src/models/captured.json`).
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { ROLE_GROUPS } from "../../resources/gui-bridge/model-role-contracts";
import type { ModelSetupRequest } from "../shared/model-setup";
import { MODEL_NOT_STARTED } from "../shared/rpc-types";
import { core } from "./core/process";
import { runnerProfile } from "./machine-services-fixture";
import { abortModelSetup, modelSetupStatus, runModelSetup } from "./model-setup-runner";
import { RM_TEMP, writeFakeOmp } from "./test-fake-omp";

const REQUEST: ModelSetupRequest = {
	researchModel: "anthropic/claude-opus-4-1",
	models: [
		{ selector: "anthropic/claude-opus-4-1", provider: "anthropic" },
		{ selector: "openai/gpt-5.2", provider: "openai" },
	],
	roles: [
		{ id: "default", name: "Default" },
		{ id: "advisor", name: "Advisor" },
	],
};

const CALLER = "window:42";
let closeProfile: (() => void) | undefined;

async function bindResearch(bin: string | Promise<string>): Promise<void> {
	closeProfile = await runnerProfile(() => bin);
}

afterEach(() => {
	closeProfile?.();
	closeProfile = undefined;
});

const PLAN = {
	assignments: [{ role: "advisor", model: "openai/gpt-5.2", reason: "Other vendor." }],
	advisor: { enable: true, reason: "Worth it." },
	sources: [{ title: "Board", url: "https://example.com" }],
};

/** A fake omp speaking stock RPC: logs argv and stdin, answers, and notes when stdin closes. */
function rpcFake(dir: string, research: string): string {
	return [
		'import * as fs from "node:fs";',
		'import { createInterface } from "node:readline";',
		`const dir = ${JSON.stringify(dir)};`,
		"fs.writeFileSync(dir + '/argv.json', JSON.stringify(process.argv.slice(2)));",
		"const out = (frame: object) => process.stdout.write(JSON.stringify(frame) + '\\n');",
		"const rl = createInterface({ input: process.stdin });",
		"rl.on('line', line => {",
		"\tfs.appendFileSync(dir + '/stdin.jsonl', line + '\\n');",
		"\tconst command = JSON.parse(line);",
		"\tout({ type: 'response', id: command.id, command: command.type, success: true });",
		`\tif (command.type === "prompt") { ${research} }`,
		"});",
		"rl.on('close', () => { fs.writeFileSync(dir + '/closed', ''); process.exit(0); });",
	].join("\n");
}

const exists = (file: string) =>
	fs.stat(file).then(
		() => true,
		() => false,
	);

// The process cases spawn a fake omp (a bun script, behind a cmd.exe shim on
// Windows). A cold spawn on a loaded CI runner alone can take seconds, so the
// default 5s per-test budget failed at random; each wait inside stays bounded by its signal.
describe("ModelSetupRunner", { timeout: 30_000 }, () => {
	it("answers idle status and disconnect cleanup without starting a replacement core", async () => {
		const host = core();
		await host.stop();
		await expect(modelSetupStatus(CALLER)).resolves.toEqual({ running: false });
		await expect(abortModelSetup(CALLER)).resolves.toBe(false);
		expect(host.generation).toBe(0);
	});

	it("returns the parsed plan, shows progress meanwhile, and closes omp's stdin", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-model-setup-"));
		try {
			const reply = {
				type: "message_end",
				message: {
					role: "assistant",
					content: [{ type: "text", text: `Plan:\n${JSON.stringify(PLAN)}` }],
					stopReason: "stop",
				},
			};
			const bin = await writeFakeOmp(
				dir,
				rpcFake(
					dir,
					[
						"out({ type: 'tool_execution_start', toolCallId: '1', toolName: 'web_search', args: { query: 'benchmarks' } });",
						// The reply waits for the test's `go` file, so the run is observably in progress until then.
						// The fake polls for it: a directory fs.watch event can be dropped (seen as a 30s hang
						// under a loaded full-suite run), and nothing else crosses the process boundary.
						"const gate = setInterval(() => { if (!fs.existsSync(dir + '/go')) return; clearInterval(gate);",
						`out(${JSON.stringify(reply)});`,
						"out({ type: 'prompt_result', id: command.id, status: 'completed' }); }, 25);",
					].join(" "),
				),
			);
			await bindResearch(bin);
			// Supply every role out of order to pin the core's grouping to Settings.
			const roles = ROLE_GROUPS.flatMap(group => group.roles.map(id => ({ id, name: id }))).reverse();
			const result = runModelSetup(CALLER, { ...REQUEST, roles });
			await expect
				.poll(async () => (await modelSetupStatus(CALLER)).activity, { timeout: 15_000 })
				.toEqual({
					tool: "web_search",
					detail: "benchmarks",
				});
			await expect(modelSetupStatus(CALLER)).resolves.toMatchObject({
				running: true,
				startedAt: expect.any(Number),
			});
			await expect(modelSetupStatus("window:43")).resolves.toEqual({ running: false });
			await expect(abortModelSetup("window:43")).resolves.toBe(false);
			await expect(runModelSetup(CALLER, REQUEST)).resolves.toMatchObject({
				success: false,
				code: "model_setup_running",
				[MODEL_NOT_STARTED]: true,
			});
			await fs.writeFile(path.join(dir, "go"), "");
			await expect(result).resolves.toEqual({ success: true, plan: PLAN, dropped: [] });
			await expect(modelSetupStatus(CALLER)).resolves.toEqual({ running: false });
			await expect.poll(() => exists(path.join(dir, "closed")), { timeout: 15_000 }).toBe(true);
			expect(JSON.parse(await fs.readFile(path.join(dir, "argv.json"), "utf8"))).toEqual([
				"--mode",
				"rpc",
				"--no-session",
				"--model",
				"anthropic/claude-opus-4-1",
				"--thinking",
				"auto",
				"--tools",
				"web_search,read",
				"--no-extensions",
				"--no-skills",
				"--no-rules",
				"--no-lsp",
				"--no-title",
			]);
			const stdin = (await fs.readFile(path.join(dir, "stdin.jsonl"), "utf8")).trim().split("\n");
			const frames = stdin.map(entry => JSON.parse(entry));
			expect(frames).toHaveLength(2);
			expect(frames[0]).toEqual({
				id: "events",
				type: "set_event_filter",
				events: ["tool_execution_start", "message_end"],
				messageUpdates: "delta",
			});
			expect(frames[1]).toMatchObject({ id: "model-setup", type: "prompt" });
			expect(frames[1].message).toContain("openai/gpt-5.2");
			const groups = String(frames[1].message).split("## Task")[0].split("### ").slice(1);
			expect(groups.map(group => Array.from(group.matchAll(/^- (\S+) \(/gm), match => match[1]))).toEqual(
				ROLE_GROUPS.map(group => group.roles),
			);
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});

	it("cancels a run that never finishes", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-model-setup-"));
		try {
			const bin = await writeFakeOmp(dir, rpcFake(dir, ""));
			await bindResearch(bin);
			const result = runModelSetup(CALLER, REQUEST);
			await expect.poll(() => exists(path.join(dir, "stdin.jsonl")), { timeout: 15_000 }).toBe(true);
			await expect(abortModelSetup(CALLER)).resolves.toBe(true);
			await expect(result).resolves.toMatchObject({ success: false, cancelled: true });
			await expect(modelSetupStatus(CALLER)).resolves.toEqual({ running: false });
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});

	it("cancels a run stopped before the core answered its start", async () => {
		const bin = Promise.withResolvers<string>();
		await bindResearch(bin.promise);
		try {
			const result = runModelSetup(CALLER, REQUEST);
			await expect(abortModelSetup(CALLER)).resolves.toBe(true);
			await expect(result).resolves.toMatchObject({
				success: false,
				cancelled: true,
				[MODEL_NOT_STARTED]: true,
			});
			await expect(modelSetupStatus(CALLER)).resolves.toEqual({ running: false });
		} finally {
			bin.resolve("/nonexistent/omp");
		}
	});

	it("refuses an invalid request without spawning", async () => {
		await bindResearch("/nonexistent/omp");
		await expect(runModelSetup(CALLER, { ...REQUEST, models: [] })).resolves.toMatchObject({
			success: false,
			code: "model_setup_invalid",
			[MODEL_NOT_STARTED]: true,
		});
	});

	it("reports a reply without a usable plan with the reply text", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-model-setup-"));
		try {
			const bin = await writeFakeOmp(
				dir,
				rpcFake(
					dir,
					`out(${JSON.stringify({ type: "message_end", message: { role: "assistant", content: [{ type: "text", text: "I could not find benchmarks." }], stopReason: "stop" } })}); out({ type: 'prompt_result', id: command.id, status: 'completed' });`,
				),
			);
			await bindResearch(bin);
			await expect(runModelSetup(CALLER, REQUEST)).resolves.toMatchObject({
				success: false,
				code: "model_setup_no_plan",
				reply: "I could not find benchmarks.",
			});
		} finally {
			await fs.rm(dir, RM_TEMP);
		}
	});
});
