import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import * as http from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import type { ExpectStatic, TestContext } from "vitest";
import { processAlive } from "../process-alive";
import { GuiBridgeClient, newBridgeAddress, removeBridgeAddress } from "./bridge-client";
import { configDirName, DAEMON_COMMAND_MS, OMP_COMMAND, requestDaemonStop } from "./test-bridge-probe";
import { removeWhenFree } from "./test-folders";

/** Concurrent cases use their own assertions and register cleanup before waiting for the bridge. */
export type RestoreTest = Pick<TestContext, "expect" | "onTestFinished">;

export interface ToolStep {
	tool: string;
	args: Record<string, unknown>;
}

export type Step = { text: string } | ToolStep;
type Reply = { text: string } | (ToolStep & { callId: string }) | { error: { type: string; message: string } };

function sse(chunks: unknown[]): string {
	return `${chunks.map(chunk => `data: ${JSON.stringify(chunk)}\n\n`).join("")}data: [DONE]\n\n`;
}

function completion(step: Reply, tools: string[]): string {
	if ("error" in step) return sse([step]);
	const base = { id: "c1", object: "chat.completion.chunk", created: 1, model: "m1" };
	const usage = { prompt_tokens: 1000, completion_tokens: 100, total_tokens: 1100 };
	if ("text" in step) {
		return sse([
			{ ...base, choices: [{ index: 0, delta: { role: "assistant", content: step.text }, finish_reason: null }] },
			{ ...base, choices: [{ index: 0, delta: {}, finish_reason: "stop" }], usage },
		]);
	}
	const name = tools.find(tool => tool === step.tool || tool.endsWith(`_${step.tool}`)) ?? step.tool;
	const call = {
		index: 0,
		id: step.callId,
		type: "function",
		function: { name, arguments: JSON.stringify(step.args) },
	};
	return sse([
		{ ...base, choices: [{ index: 0, delta: { role: "assistant", tool_calls: [call] }, finish_reason: null }] },
		{ ...base, choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }], usage },
	]);
}

export function textOf(content: unknown): string {
	if (typeof content === "string") return content;
	if (Array.isArray(content)) return content.map(part => textOf((part as { text?: unknown }).text ?? "")).join("");
	return "";
}

interface Message {
	role: string;
	content: unknown;
}

/** A script can leave a completion unanswered by returning undefined, keeping the turn in flight until the cut. */
export async function serveCompletions(
	script: (messages: Message[], tools: string[]) => Reply | Promise<Reply> | undefined,
	requests?: string[],
) {
	const server = http.createServer((req, res) => {
		let body = "";
		req.setEncoding("utf8").on("data", chunk => {
			body += chunk;
		});
		req.on("end", () => {
			requests?.push(body);
			if (!req.url?.endsWith("/chat/completions")) {
				res.writeHead(404).end();
				return;
			}
			const parsed = JSON.parse(body) as {
				messages: Message[];
				tools?: Array<{ function?: { name?: string } }>;
			};
			const tools = (parsed.tools ?? []).map(tool => tool.function?.name ?? "");
			res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
			const reply = script(parsed.messages, tools);
			if (reply)
				void Promise.resolve(reply).then(
					step => res.end(completion(step, tools)),
					() => res.destroy(),
				);
		});
	});
	await new Promise<void>(done => server.listen(0, "127.0.0.1", done));
	const { port } = server.address() as { port: number };
	return {
		url: `http://127.0.0.1:${port}/v1`,
		close() {
			const closed = server[Symbol.asyncDispose]();
			server.closeAllConnections();
			return closed;
		},
	};
}

export function restoreFolders(prefix: string) {
	const isolated = mkdtempSync(join(tmpdir(), `momo-${prefix}-`));
	chmodSync(isolated, 0o700);
	const root = realpathSync(mkdtempSync(join(tmpdir(), `momo-${prefix}-repo-`)));
	return { isolated, root };
}

export function testFolders(t: RestoreTest, prefix: string) {
	const { isolated, root } = restoreFolders(prefix);
	// Cleanup runs after the child exit hooks. Allow for ps, Windows taskkill, daemon exit and folder release.
	const exitMs = 10_000;
	const removeMs = 10_000;
	const commands = process.platform === "win32" ? 2 : 1;
	t.onTestFinished(
		async () => {
			const start = Date.now();
			const pid = await requestDaemonStop(isolated);
			const signaled = Date.now();
			if (pid !== undefined) {
				await t.expect
					.poll(() => processAlive(pid), { timeout: exitMs, message: `omp daemon ${pid} did not exit` })
					.toBe(false);
			}
			const stopped = Date.now();
			await Promise.all([isolated, root].map(folder => removeWhenFree(folder, { timeoutMs: removeMs })));
			const end = Date.now();
			if (end - start >= 10_000) {
				console.warn(
					`Slow ${prefix} cleanup: ps/stop ${signaled - start}ms, exit ${stopped - signaled}ms, remove ${end - stopped}ms`,
				);
			}
		},
		commands * DAEMON_COMMAND_MS + exitMs + removeMs + 5_000,
	);
	return { isolated, root };
}

export interface Entry {
	type?: string;
	customType?: string;
	details?: unknown;
	content?: unknown;
	data?: { kind?: string; pendingToolCalls?: unknown[] };
	message?: { role?: string; content?: unknown; stopReason?: string };
}

export function journalFile(isolated: string): string {
	const sessions = join(isolated, "agent", "sessions");
	const [project] = readdirSync(sessions);
	const [file] = readdirSync(join(sessions, project ?? "")).filter(name => name.endsWith(".jsonl"));
	return join(sessions, project ?? "", file ?? "");
}

/** The main journal. Subagent transcripts live in a folder beside it. */
export function journal(isolated: string): Entry[] {
	return readFileSync(journalFile(isolated), "utf8")
		.split("\n")
		.filter(Boolean)
		.map(line => JSON.parse(line) as Entry);
}

interface Frame extends Record<string, unknown> {
	type: string;
	id?: string;
	method?: string;
	title?: string;
	html?: string;
	options?: unknown;
}

/** STOP follows the core's platform policy. GONE simulates the app disappearing under a live omp. */
export type Signal = "SIGKILL" | "EOF" | "GONE" | "STOP";
type Stop = (signal: Signal | "SIGTERM") => Promise<void>;

export interface Omp {
	bridge: GuiBridgeClient;
	frames: Frame[];
	send(command: Record<string, unknown>): Promise<Record<string, unknown>>;
	stop: Stop;
}

function attachRpc(child: ChildProcessWithoutNullStreams) {
	let stderr = "";
	child.stderr.on("data", chunk => {
		stderr += chunk;
	});

	const frames: Omp["frames"] = [];
	const responses = new Map<string, (value: Frame) => void>();
	createInterface({ input: child.stdout }).on("line", line => {
		try {
			const frame = JSON.parse(line) as Frame;
			const answer = frame.type === "response" && frame.id ? responses.get(frame.id) : undefined;
			if (answer) answer(frame);
			else frames.push(frame);
		} catch {
			// not a frame
		}
	});
	let counter = 0;
	const send: Omp["send"] = command => {
		const id = `c${++counter}`;
		const { promise, resolve: done, reject: fail } = Promise.withResolvers<Frame>();
		const timer = setTimeout(() => fail(new Error(`no response\n${stderr.slice(-1500)}`)), 60_000);
		responses.set(id, done);
		child.stdin.write(`${JSON.stringify({ id, ...command })}\n`);
		return promise.finally(() => {
			clearTimeout(timer);
			responses.delete(id);
		});
	};
	return { frames, send, stderr: () => stderr };
}

interface Launch {
	url: string;
	isolated: string;
	root: string;
	resume: boolean;
	extraArgs?: string[];
	extraEnv?: Record<string, string>;
}

export function startTestOmp(t: RestoreTest, options: Launch) {
	// Give the child time to report exit after the EOF guard sends SIGKILL.
	const forceAfterMs = 30_000;
	return startRestoreOmp(
		options,
		t.expect,
		stop => t.onTestFinished(() => stop("EOF"), forceAfterMs + 15_000),
		forceAfterMs,
	);
}

export async function startRestoreOmp(
	{ url, isolated, root, resume, extraArgs = [], extraEnv }: Launch,
	assert: ExpectStatic,
	registerCleanup: (stop: Stop) => void,
	forceAfterMs?: number,
): Promise<Omp> {
	const agentDir = join(isolated, "agent");
	mkdirSync(agentDir, { recursive: true });
	writeFileSync(
		join(agentDir, "models.yml"),
		[
			"providers:",
			"  fake:",
			`    baseUrl: ${url}`,
			"    apiKey: x",
			"    api: openai-completions",
			"    models:",
			"      - id: m1",
			"        name: m1",
			"        reasoning: false",
			"        cost: { input: 1, output: 1, cacheRead: 0, cacheWrite: 0 }",
			"",
		].join("\n"),
	);
	const address = newBridgeAddress();
	const env: NodeJS.ProcessEnv = {
		...process.env,
		PI_CODING_AGENT_DIR: agentDir,
		PI_CONFIG_DIR: configDirName(isolated),
		OMP_PROFILE: "",
		PI_PROFILE: "",
		MOMO_BRIDGE: address,
		...extraEnv,
	};
	for (const key of ["ELECTRON_RUN_AS_NODE", "ANTHROPIC_API_KEY", "OPENAI_API_KEY", "ANTHROPIC_OAUTH_TOKEN"]) {
		Reflect.deleteProperty(env, key);
	}
	const child: ChildProcessWithoutNullStreams = spawn(
		OMP_COMMAND.file,
		[
			...OMP_COMMAND.args,
			...["--mode", "rpc-ui", "--no-extensions", "--no-skills", "--no-rules"],
			...(resume ? ["--continue"] : []),
			...["--model", "fake/m1", "-e", resolve("resources/gui-bridge/index.ts")],
			...extraArgs,
		],
		{ cwd: root, env },
	);
	const exited = new Promise<void>(done => child.once("exit", () => done()));
	const { frames, send, stderr } = attachRpc(child);
	const bridge = new GuiBridgeClient(address);

	// A killed omp can close its stdin while a write is pending.
	child.stdin.on("error", () => undefined);
	const terminate: Stop = async signal => {
		bridge.close();
		if (child.exitCode === null && child.signalCode === null) {
			if (signal === "EOF") child.stdin.end();
			else if (signal === "GONE") {
				// Stock quits on its next write to a disconnected stdout, journaling a manual exit.
				child.stdout.destroy();
				child.stdin.write(`${JSON.stringify({ id: "gone", type: "get_state" })}\n`);
			} else if (signal === "STOP") {
				// The core's sidecar/stop.rs closes stdin first on Windows.
				if (process.platform === "win32") child.stdin.end();
				else child.kill("SIGTERM");
			} else child.kill(signal);
			// Guard graceful stops in the card and request tests against an unresponsive omp.
			const guard =
				forceAfterMs && signal !== "SIGKILL" ? setTimeout(() => child.kill("SIGKILL"), forceAfterMs) : undefined;
			await exited;
			clearTimeout(guard);
		}
		removeBridgeAddress(address);
	};
	// A card's cleanup can overlap its explicit stop. Let the subagent suite force a kill even if a stop hangs.
	let stopping: Promise<void> | undefined;
	const stop: Stop = signal => {
		if (signal === "SIGKILL") return terminate(signal);
		stopping ??= terminate(signal);
		return stopping;
	};
	registerCleanup(stop);
	await assert.poll(() => frames.some(frame => frame.type === "ready"), { timeout: 60_000 }).toBe(true);
	await assert
		.poll(
			() =>
				bridge.connect(1_000).then(
					() => true,
					() => false,
				),
			{ timeout: 60_000, message: `bridge never came up\n${stderr().slice(-2000)}` },
		)
		.toBe(true);
	return { bridge, frames, stop, send };
}
