import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import * as http from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { afterAll, describe, expect, it } from "vitest";
import { NEXT_PROMPT_ENV } from "../../resources/gui-bridge/modes/next-prompt-contracts";
import {
	MODEL_REQUEST_EVENT,
	TURN_STAGES_EVENT,
	TURN_STAGES_LATE_ENV,
	type TurnStagesFrame,
} from "../../resources/gui-bridge/turn-stages-contracts";
import { TurnStageRecorder } from "../../resources/gui-bridge/turn-stages-core";
import { GuiBridgeClient, newBridgeAddress, removeBridgeAddress } from "./bridge-client";
import { configDirName, OMP_COMMAND, INSTALLED_OMP as omp } from "./test-bridge-probe";
import { removeWhenFree } from "./test-folders";

/**
 * Pins the bridge's turn-stage tracing (resources/gui-bridge/turn-stages.ts) to the installed omp: a real stock omp
 * in RPC mode against a scripted Anthropic-compatible provider on loopback (no model spend), the bridge's frames read
 * off its socket. Each scenario is a way a turn can wait without saying why (28 Oct 2026: two silent waits of 346 and
 * 364 s in a main session), and the line it must produce:
 *
 * - an on-time turn: no frame at all;
 * - a provider that accepts the request and never answers: stock's first-event timer (300 s by default, shortened here
 *   by `PI_STREAM_FIRST_EVENT_TIMEOUT_MS`) aborts the attempt and the Anthropic provider sends the request again
 *   (up to 10 retries, backoff 0.5 s doubling to 8 s); the user's Stop ends the run and the line says it sat in the
 *   request: provider request sent, no response, no output;
 * - a slow `before_agent_start` handler: the handlers alone took long enough to make the first output late;
 * - a connection that is refused: the same retries, then the run ends errored with the provider's message.
 *
 * Each scenario runs on an omp, provider and folder of its own, side by side with the others, after a successful turn of
 * its own.
 */
/** Stock's first-event timer, shortened from its 300 s default (pi-ai `idle-iterator.ts`). */
const FIRST_EVENT_TIMEOUT_MS = 3_000;
/** The scripted handler must outlast the shortened threshold. Even an immediate reply can be late on CI. */
const LATE_MS = 6_000;
const SLOW_HANDLER_MS = 7_500;

const ANSWER = [
	{
		type: "message_start",
		message: {
			id: "msg_1",
			type: "message",
			role: "assistant",
			model: "m1",
			content: [],
			stop_reason: null,
			usage: { input_tokens: 10, output_tokens: 1 },
		},
	},
	{ type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
	{ type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "hello" } },
	{ type: "content_block_stop", index: 0 },
	{ type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 5 } },
	{ type: "message_stop" },
];

function readFile(id: string, path: string) {
	return [
		ANSWER[0],
		{ type: "content_block_start", index: 0, content_block: { type: "tool_use", name: "read", id, input: {} } },
		{
			type: "content_block_delta",
			index: 0,
			delta: { type: "input_json_delta", partial_json: JSON.stringify({ path }) },
		},
		ANSWER[3],
		{ type: "message_delta", delta: { stop_reason: "tool_use" }, usage: { output_tokens: 5 } },
		ANSWER[5],
	];
}

interface Provider {
	url: string;
	/** `answer`: a normal reply; `silent`: the request is accepted and never answered. */
	mode: "answer" | "silent";
	arrivals: number;
	reads: string[];
	/** Closes the listening socket, so the next connection is refused. */
	stop(): Promise<void>;
	/** Listens again on the same port. */
	start(): Promise<void>;
}

async function startProvider(): Promise<Provider> {
	let server: http.Server | undefined;
	let port = 0;
	const provider: Provider = {
		url: "",
		mode: "answer",
		arrivals: 0,
		reads: [],
		stop: async () => {
			const closing = server;
			server = undefined;
			if (!closing) return;
			closing.closeAllConnections();
			const closed = Promise.withResolvers<void>();
			closing.close(() => closed.resolve());
			await closed.promise;
		},
		start: async () => {
			const created = http.createServer((req, res) => {
				req.resume();
				req.on("end", () => {
					provider.arrivals++;
					if (provider.mode === "silent") return;
					res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
					const file = provider.reads.shift();
					const answer = file ? readFile(`tool_${provider.arrivals}`, file) : ANSWER;
					res.end(answer.map(chunk => `event: ${chunk.type}\ndata: ${JSON.stringify(chunk)}\n\n`).join(""));
				});
			});
			server = created;
			const listening = Promise.withResolvers<void>();
			created.listen(port, "127.0.0.1", () => listening.resolve());
			await listening.promise;
			const address = created.address();
			if (address === null || typeof address === "string") throw new Error("provider has no port");
			port = address.port;
			provider.url = `http://127.0.0.1:${port}`;
		},
	};
	await provider.start();
	return provider;
}

type Frame = { type: string; id?: string; [key: string]: unknown };

interface Omp {
	frames: Frame[];
	bridge: GuiBridgeClient;
	bridgeEvents: Frame[];
	send(command: Record<string, unknown>): Promise<Frame>;
	/** Sends a prompt; the returned function resolves once the run it started has ended. */
	prompt(message: string): Promise<() => Promise<void>>;
}

const cleanups: Array<() => Promise<void> | void> = [];
afterAll(async () => {
	for (const cleanup of cleanups.reverse()) await cleanup();
});

async function startOmp(provider: Provider, isolated: string, extension: string, assert = expect): Promise<Omp> {
	const agentDir = join(isolated, "agent");
	mkdirSync(agentDir, { recursive: true });
	writeFileSync(
		join(agentDir, "models.yml"),
		[
			"providers:",
			"  fake:",
			`    baseUrl: ${provider.url}`,
			"    apiKey: x",
			"    api: anthropic-messages",
			"    models:",
			"      - id: m1",
			"        name: m1",
			// Declared, not left unknown: omp 18.21 probes an unknown model's thinking controls with extra requests first.
			"        reasoning: false",
			"        cost: { input: 1, output: 1, cacheRead: 0, cacheWrite: 0 }",
			// A model that reasons, for the effort each reply names (the scenarios above never select it).
			"      - id: m2",
			"        name: m2",
			"        reasoning: true",
			"        cost: { input: 1, output: 1, cacheRead: 0, cacheWrite: 0 }",
			"",
		].join("\n"),
	);
	const address = newBridgeAddress();
	const env: Record<string, string | undefined> = {
		...process.env,
		PI_CODING_AGENT_DIR: agentDir,
		PI_CONFIG_DIR: configDirName(isolated),
		OMP_PROFILE: "",
		PI_PROFILE: "",
		MOMO_BRIDGE: address,
		PI_STREAM_FIRST_EVENT_TIMEOUT_MS: String(FIRST_EVENT_TIMEOUT_MS),
		[TURN_STAGES_LATE_ENV]: String(LATE_MS),
		// The provider counts every request. After `agent_end` the bridge's next-prompt suggestion sends one of its own
		// (smol role, no tools); on a loaded runner it lands before the count is read ("got 2", omp-latest 44516017584).
		[NEXT_PROMPT_ENV]: JSON.stringify({ suggestions: false, inline: false }),
	};
	Reflect.deleteProperty(env, "ELECTRON_RUN_AS_NODE");
	for (const key of ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "ANTHROPIC_OAUTH_TOKEN"]) Reflect.deleteProperty(env, key);
	const child: ChildProcessWithoutNullStreams = spawn(
		OMP_COMMAND.file,
		[
			...OMP_COMMAND.args,
			...["--mode", "rpc-ui", "--no-extensions", "--no-skills", "--no-rules"],
			...["--model", "fake/m1", "-e", resolve("resources/gui-bridge/index.ts"), "-e", extension],
		],
		{ cwd: isolated, env: env as NodeJS.ProcessEnv },
	);
	let stderr = "";
	child.stderr.on("data", chunk => {
		stderr += chunk;
	});
	const { promise: exited, resolve: onExit } = Promise.withResolvers<void>();
	child.once("exit", () => onExit());
	const frames: Frame[] = [];
	const responses = new Map<string, (value: Frame) => void>();
	createInterface({ input: child.stdout }).on("line", line => {
		try {
			const frame = JSON.parse(line) as Frame;
			if (frame.type === "response" && frame.id && responses.has(frame.id)) responses.get(frame.id)?.(frame);
			else frames.push(frame);
		} catch {
			// not a frame
		}
	});
	const bridge = new GuiBridgeClient(address);
	cleanups.push(async () => {
		bridge.close();
		child.kill("SIGKILL");
		await exited;
		removeBridgeAddress(address);
	});
	await assert.poll(() => frames.some(frame => frame.type === "ready"), { timeout: 60_000 }).toBe(true);
	await assert
		.poll(
			() =>
				bridge.connect(1_000).then(
					() => true,
					() => false,
				),
			{ timeout: 60_000, message: `bridge never came up\n${stderr.slice(-2000)}` },
		)
		.toBe(true);
	const bridgeEvents: Frame[] = [];
	bridge.onEvent(event => bridgeEvents.push(event as Frame));
	let counter = 0;
	const send: Omp["send"] = command => {
		const id = `c${++counter}`;
		const { promise, resolve: done, reject: fail } = Promise.withResolvers<Frame>();
		const timer = setTimeout(() => fail(new Error(`no response\n${stderr.slice(-1500)}`)), 60_000);
		responses.set(id, value => {
			clearTimeout(timer);
			done(value);
		});
		child.stdin.write(`${JSON.stringify({ id, ...command })}\n`);
		return promise;
	};
	return {
		frames,
		bridge,
		bridgeEvents,
		send,
		prompt: async message => {
			const ended = frames.filter(frame => frame.type === "agent_end").length;
			const response = await send({ type: "prompt", message });
			assert(response.success, JSON.stringify(response)).toBe(true);
			return async () => {
				await assert
					.poll(() => frames.filter(frame => frame.type === "agent_end").length > ended, {
						timeout: 90_000,
						message: `the run never ended\n${stderr.slice(-1500)}`,
					})
					.toBe(true);
			};
		},
	};
}

/**
 * A slow `before_agent_start` handler. For Stop, hold until the abort RPC has answered even if the test process
 * is descheduled for longer than the simulated delay.
 */
function slowHandlerExtension(dir: string, flag: string): string {
	const file = join(dir, "slow-handler.mjs");
	writeFileSync(
		file,
		[
			'import { existsSync, readFileSync, watch, writeFileSync } from "node:fs";',
			"export default function (pi) {",
			'\tpi.on("before_agent_start", async () => {',
			`\t\tconst flag = ${JSON.stringify(flag)};`,
			"\t\tif (!existsSync(flag)) return;",
			'\t\tif (readFileSync(flag, "utf8") === "hold") {',
			"\t\t\tawait new Promise(done => {",
			"\t\t\t\tconst watcher = watch(flag, () => { watcher.close(); done(); });",
			'\t\t\t\twriteFileSync(flag + ".entered", "");',
			"\t\t\t});",
			"\t\t}",
			`\t\tawait new Promise(done => setTimeout(done, ${SLOW_HANDLER_MS}));`,
			"\t\treturn undefined;",
			"\t});",
			"}",
			"",
		].join("\n"),
	);
	return file;
}

/**
 * One omp with its own provider and folder, auto-retry off and its session named, after a successful turn.
 */
async function afterNormalTurn(prefix: string, assert: typeof expect) {
	const provider = await startProvider();
	cleanups.push(() => provider.stop());
	const isolated = mkdtempSync(join(tmpdir(), `momo-${prefix}-`));
	chmodSync(isolated, 0o700);
	cleanups.push(() => removeWhenFree(isolated));
	const flag = join(isolated, "slow");
	const run = await startOmp(provider, isolated, slowHandlerExtension(isolated, flag), assert);
	assert((await run.send({ type: "set_auto_retry", enabled: false })).success).toBe(true);
	// A named session gets no title request: stock names a new one with a side request to the same provider once
	// the first reply arrives, which landed 1.3 s after the turn's own and made `arrivals` two (omp-latest run
	// 44615080026, Windows).
	assert((await run.send({ type: "set_session_name", name: prefix })).success).toBe(true);
	let baseline = 0;
	const lines = () => run.bridgeEvents.filter(event => event.type === TURN_STAGES_EVENT).slice(baseline);
	const details = (index: number): Record<string, unknown> => {
		const found = lines()[index]?.details;
		return typeof found === "object" && found !== null ? Object.fromEntries(Object.entries(found)) : {};
	};
	// The working cue's signals (`model_request`): one `sent` per request the main loop makes, `answered` at its headers.
	const phases = () =>
		run.bridgeEvents.filter(event => event.type === MODEL_REQUEST_EVENT).map(event => String(event.phase));

	// Run 50762852769 saw a second line after Stop. Bound the recorder's wait by this prompt alone, so a
	// legitimately late reply can pass but a duplicate cancellation or time borrowed from setup cannot.
	async function normalTurn(message: string) {
		const before = lines().length;
		const requests = provider.arrivals;
		const previous = phases().length;
		const start = Date.now();
		await (await run.prompt(message))();
		const elapsed = Date.now() - start;
		// agent_end arrives on stdout. Drain the separate bridge socket before checking for absent events.
		await run.bridge.request("sessions.transcript", {});
		assert(provider.arrivals).toBe(requests + 1);
		assert(phases().slice(previous)).toEqual(["sent", "answered"]);
		const extra = lines().slice(before);
		if (!extra.length) return;
		expectLogLine(assert, extra);
		const late = details(before);
		assert(late).toMatchObject({ outcome: "late", call: 0, providerRequestSent: true, providerRequests: 1 });
		assert(late.waitedMs).toBeGreaterThan(LATE_MS);
		assert(late.waitedMs).toBeLessThanOrEqual(elapsed);
		assert(late["at.first_output"]).toBe(late.waitedMs);
		assert(late).not.toHaveProperty("at.setup_end");
	}
	await normalTurn("hello");
	baseline = lines().length;
	return { provider, flag, run, lines, details, phases, normalTurn };
}

/** Each frame is one runtime-log line. */
function expectLogLine(assert: typeof expect, lines: readonly Frame[]): void {
	assert(lines, JSON.stringify(lines)).toHaveLength(1);
	assert(typeof lines[0].message).toBe("string");
}

// On a loaded runner, preparing the model call took 9896 ms after agent_start (run 50664189312).
// Check the ranking on a controlled clock and the actual handler interval on stock.
it.each([
	[1, `handlers_start>handlers_end ${SLOW_HANDLER_MS}ms`],
	[9_896, "agent_start>turn_start 9896ms"],
] as const)("names the longest gap with %i ms of model preparation", (preparationMs, longestGap) => {
	let now = 0;
	const frames: TurnStagesFrame[] = [];
	const recorder = new TurnStageRecorder({ now: () => now, lateMs: LATE_MS, emit: frame => frames.push(frame) });
	recorder.promptStarted("hello", false);
	now += 10;
	recorder.handlersStart();
	now += SLOW_HANDLER_MS;
	recorder.handlersEnd();
	recorder.sessionEvent({ type: "agent_start" });
	now += preparationMs;
	recorder.sessionEvent({ type: "turn_start" });
	const output = { type: "message_update", message: { role: "assistant" } };
	recorder.sessionEvent(output);
	expect(frames).toMatchObject([
		{ details: { outcome: "late", "at.handlers_start": 10, "at.handlers_end": 10 + SLOW_HANDLER_MS, longestGap } },
	]);
});

// A prompt exactly at the threshold stays quiet. One millisecond later only the new prompt's wait counts.
it.each([LATE_MS, LATE_MS + 1])("resets cancelled setup before a %i ms reply", wait => {
	let now = 0;
	const frames: TurnStagesFrame[] = [];
	const recorder = new TurnStageRecorder({ now: () => now, lateMs: LATE_MS, emit: frame => frames.push(frame) });
	const stopped = recorder.promptStarted("stop", false);
	recorder.handlersStart();
	now += SLOW_HANDLER_MS;
	recorder.handlersEnd();
	recorder.promptSettled(stopped);
	recorder.promptSettled(stopped);
	recorder.promptReceived("next", false);
	const next = recorder.promptStarted("next", false);
	recorder.handlersStart();
	recorder.handlersEnd();
	recorder.sessionEvent({ type: "agent_start" });
	recorder.sessionEvent({ type: "turn_start" });
	recorder.providerRequest();
	now += wait;
	recorder.providerResponse();
	const output = { type: "message_update", message: { role: "assistant" } };
	recorder.sessionEvent(output);
	recorder.sessionEvent(output);
	recorder.sessionEvent({ type: "agent_end" });
	recorder.promptSettled(next);
	const cancelled = { outcome: "cancelled", waitedMs: SLOW_HANDLER_MS, "at.setup_end": SLOW_HANDLER_MS };
	const late = { outcome: "late", waitedMs: wait, "at.handlers_end": 0, "at.first_output": wait };
	expect(frames.map(frame => frame.details)).toMatchObject(wait > LATE_MS ? [cancelled, late] : [cancelled]);
});

it.each(["aborted", "error"])("names the unanswered request as the longest wait on %s", stopReason => {
	let now = 0;
	const frames: TurnStagesFrame[] = [];
	const recorder = new TurnStageRecorder({ now: () => now, lateMs: LATE_MS, emit: frame => frames.push(frame) });
	recorder.promptStarted("hello", false);
	recorder.sessionEvent({ type: "agent_start" });
	recorder.sessionEvent({ type: "turn_start" });
	recorder.providerRequest();
	now += FIRST_EVENT_TIMEOUT_MS;
	const message = { role: "assistant", stopReason };
	const open = { type: "message_start", message };
	const end = { type: "agent_end", messages: [message] };
	recorder.sessionEvent(open);
	recorder.sessionEvent(end);
	expect(frames).toMatchObject([
		{ details: { outcome: stopReason, longestGap: `provider_request>stream_open ${FIRST_EVENT_TIMEOUT_MS}ms` } },
	]);
});

function expectUnanswered(assert: typeof expect, details: Record<string, unknown>) {
	assert(details.lastStage).toBe("stream_open");
	assert(details).not.toHaveProperty("at.provider_response");
	assert(details).not.toHaveProperty("at.first_output");
	// Model preparation can take longer than the HTTP attempts. Check the request interval itself.
	const request = Number(details["at.provider_request"]);
	const opened = Number(details["at.stream_open"]);
	assert(opened).toBeGreaterThanOrEqual(request);
	assert(Number(details["at.agent_end"])).toBeGreaterThanOrEqual(opened);
}

function expectSlowHandlers(
	assert: typeof expect,
	details: Record<string, unknown>,
	end: "first_output" | "setup_end",
) {
	const start = Number(details["at.handlers_start"]);
	const finish = Number(details["at.handlers_end"]);
	assert(finish - start).toBeGreaterThan(LATE_MS);
	assert(Number(details[`at.${end}`])).toBeGreaterThanOrEqual(finish);
}

describe.skipIf(!existsSync(omp))("turn stages on stock omp", () => {
	it.concurrent("writes no line for an on-time turn and names the request of one accepted and never answered", async ({
		expect,
	}) => {
		const { provider, run, lines, details, phases } = await afterNormalTurn("turn-stages", expect);
		// The omp internals the tracing uses are all there (capabilities.ts `turnStages`).
		const { unavailable } = await run.bridge.request<{ unavailable: Array<{ feature: string }> }>("capabilities", {});
		expect(unavailable.map(entry => entry.feature)).not.toContain("turnStages");

		// Accepted and never answered. Stock's first-event timer aborts each attempt at its timeout and the provider
		// sends the request again; the user's Stop ends the run (as after the 28 Oct stalls).
		provider.mode = "silent";
		const first = provider.arrivals;
		const stalled = await run.prompt("hello again");
		await expect.poll(() => provider.arrivals, { timeout: 60_000 }).toBeGreaterThanOrEqual(first + 2);
		expect((await run.send({ type: "abort" })).success).toBe(true);
		await stalled();
		await expect.poll(() => lines().length, { timeout: 30_000 }).toBe(1);
		// Stock's provider sent it again by itself: still the one request the cue waits on, never answered.
		expect(phases()).toEqual(["sent", "answered", "sent"]);
		const silent = details(0);
		expect(silent).toMatchObject({
			outcome: "aborted",
			call: 0,
			providerRequestSent: true,
			providerRequests: 1,
		});
		expectUnanswered(expect, silent);
		// Start at the request callback. A busy test server can receive both attempts in one batch.
		expect(Number(silent["at.stream_open"]) - Number(silent["at.provider_request"])).toBeGreaterThanOrEqual(
			FIRST_EVENT_TIMEOUT_MS,
		);
		expectLogLine(expect, lines());
	}, 120_000);

	it.concurrent("names the handlers of a slow before_agent_start handler: the output came, late", async ({
		expect,
	}) => {
		const { flag, run, lines, details } = await afterNormalTurn("turn-slow", expect);
		writeFileSync(flag, "");
		await (await run.prompt("hello a third time"))();
		await expect.poll(() => lines().length, { timeout: 30_000 }).toBe(1);
		const slow = details(0);
		expect(slow).toMatchObject({ outcome: "late", call: 0, providerRequestSent: true });
		expectSlowHandlers(expect, slow, "first_output");
		expectLogLine(expect, lines());
	}, 120_000);

	it.concurrent("writes one cancelled line for a Stop while that handler holds the setup, and none for an on-time next turn", async ({
		expect,
	}) => {
		const { flag, run, lines, details, normalTurn } = await afterNormalTurn("turn-stopped", expect);
		writeFileSync(flag, "hold");
		// Stock ends the prompt with no agent event. Its setup time must not reach the next turn.
		const agentEnds = run.frames.filter(frame => frame.type === "agent_end").length;
		const entered = `${flag}.entered`;
		await run.prompt("stopped during setup");
		// RPC answers a prompt before the session takes it: a Stop sent at once can cancel it in RPC's own input queue.
		await expect.poll(() => existsSync(entered), { timeout: 30_000 }).toBe(true);
		expect((await run.send({ type: "abort" })).success).toBe(true);
		rmSync(flag);
		await expect.poll(() => lines().length, { timeout: 30_000 }).toBe(1);
		const stopped = details(0);
		expect(stopped).toMatchObject({ outcome: "cancelled", providerRequestSent: false });
		expectSlowHandlers(expect, stopped, "setup_end");
		expect(stopped).not.toHaveProperty("at.agent_start");
		expect(run.frames.filter(frame => frame.type === "agent_end")).toHaveLength(agentEnds);
		expectLogLine(expect, lines());
		await normalTurn("a normal turn after the Stop");
	}, 120_000);

	// The file's longest case: stock's Anthropic provider sleeps 0.5 s doubling to 8 s between its ten retries (pi-ai
	// `calculateAnthropicRetryDelayMs`, about 42-55 s with jitter). Its retry-wait hook (`providerRetryWait`) never
	// reaches the provider from an extension (19.6's `mapOptionsForApi` does not hand it on), so the cases run side by side.
	it.concurrent("names the request of a connection that is refused, after stock's own retries", async ({ expect }) => {
		const { provider, run, lines, details } = await afterNormalTurn("turn-refused", expect);
		// Stock retries the request (backoff 0.5 s doubling to 8 s, ten times), then the run ends errored with the
		// provider's message; the request was sent, nothing answered.
		await provider.stop();
		await (await run.prompt("hello a fourth time"))();
		await expect.poll(() => lines().length, { timeout: 30_000 }).toBe(1);
		const refused = details(0);
		expect(refused).toMatchObject({ outcome: "error", call: 0, providerRequestSent: true });
		expect(String(refused.error)).toMatch(/connection refused/i);
		expectUnanswered(expect, refused);
		expectLogLine(expect, lines());
	}, 120_000);

	/**
	 * The same wrapper writes the effort a request went out with on its reply (turn-stages-core.ts `requestEffort`,
	 * #75). Stock must hand the level to the stream function, and journal and emit the object the wrapper wrote on:
	 * the live `message_end` and the transcript page both name it, and a later turn names its own level.
	 */
	it.concurrent("names the effort a reply's request went out with, live and in the transcript", async ({ expect }) => {
		const provider = await startProvider();
		cleanups.push(() => provider.stop());
		const isolated = mkdtempSync(join(tmpdir(), "momo-turn-effort-"));
		chmodSync(isolated, 0o700);
		cleanups.push(() => removeWhenFree(isolated));
		const run = await startOmp(provider, isolated, slowHandlerExtension(isolated, join(isolated, "slow")), expect);
		expect((await run.send({ type: "set_auto_retry", enabled: false })).success).toBe(true);
		expect((await run.send({ type: "set_session_name", name: "turn effort" })).success).toBe(true);
		const replies = () =>
			run.frames
				.filter(frame => frame.type === "message_end")
				.map(frame => frame.message as { role?: string; thinkingLevel?: unknown })
				.filter(message => message.role === "assistant");

		// A model that does not reason names none.
		await (await run.prompt("hello"))();
		expect(replies().map(message => message.thinkingLevel)).toEqual([undefined]);

		expect((await run.send({ type: "set_model", provider: "fake", modelId: "m2" })).success).toBe(true);
		for (const level of ["high", "low"]) {
			expect((await run.send({ type: "set_thinking_level", level })).success).toBe(true);
			await (await run.prompt(`hello at ${level}`))();
		}
		expect(replies().map(message => message.thinkingLevel)).toEqual([undefined, "high", "low"]);

		const page = await run.bridge.request<{ messages: Array<{ role: string; thinkingLevel?: unknown }> }>(
			"sessions.transcript",
			{},
		);
		expect(
			page.messages.filter(message => message.role === "assistant").map(message => message.thinkingLevel),
		).toEqual([undefined, "high", "low"]);
	}, 240_000);

	it.concurrent("uses local effort for automatic turns and re-evaluates before each tool continuation", async ({
		expect,
	}) => {
		const provider = await startProvider();
		cleanups.push(() => provider.stop());
		const isolated = mkdtempSync(join(tmpdir(), "momo-adaptive-effort-"));
		chmodSync(isolated, 0o700);
		cleanups.push(() => removeWhenFree(isolated));
		const run = await startOmp(provider, isolated, slowHandlerExtension(isolated, join(isolated, "slow")), expect);
		const { unavailable } = await run.bridge.request<{ unavailable: Array<{ feature: string }> }>("capabilities", {});
		expect(unavailable.filter(entry => entry.feature === "adaptiveEffort")).toEqual([]);
		expect((await run.send({ type: "set_session_name", name: "adaptive effort" })).success).toBe(true);
		expect((await run.send({ type: "set_model", provider: "fake", modelId: "m2" })).success).toBe(true);
		const requests: Frame[] = [];
		const answers: Promise<boolean>[] = [];
		run.bridge.onEvent(event => {
			if (event.type !== "adaptive_effort") return;
			requests.push(event as Frame);
			answers.push(
				run.bridge.request<boolean>("adaptive_effort.resolve", {
					id: event.id,
					level: ["low", "high", "low", "high"][requests.length - 1],
				}),
			);
		});
		expect((await run.send({ type: "set_thinking_level", level: "auto" })).success).toBe(true);
		writeFileSync(join(isolated, "ok.txt"), "success");
		provider.reads.push("missing.txt", "ok.txt");
		const first = provider.arrivals;
		await (await run.prompt("hello"))();
		expect(requests).toMatchObject([
			{ prompt: "hello", images: false, levels: expect.arrayContaining(["low", "high"]) },
			{ tools: [{ name: "read", error: true }] },
			{ tools: [{ name: "read", error: false }] },
		]);
		expect(await Promise.all(answers)).toEqual([true, true, true]);
		expect(provider.arrivals - first).toBe(3);
		const resolved = run.frames.filter(
			frame => frame.type === "thinking_level_changed" && frame.configured === "auto" && frame.resolved,
		);
		expect(resolved.map(frame => frame.resolved)).toEqual(["low", "high", "low"]);
		expect((await run.send({ type: "get_state" })).data).toMatchObject({
			thinkingLevel: "low",
			configuredThinkingLevel: "auto",
		});
		const replies = run.frames
			.filter(frame => frame.type === "message_end")
			.map(frame => frame.message as { role?: string; thinkingLevel?: string })
			.filter(message => message.role === "assistant");
		expect(replies.map(message => message.thinkingLevel)).toEqual(["low", "high", "low"]);
		const long = "a".repeat(4095);
		await (await run.prompt(`${long}🙂middle🙂${long}`))();
		expect(requests[3].prompt).toBe(`${long}�\n�${long}`);
		expect((await run.send({ type: "get_state" })).data).toMatchObject({
			thinkingLevel: "high",
			configuredThinkingLevel: "auto",
		});
		await (await run.prompt("ultrathink"))();
		expect((await run.send({ type: "set_thinking_level", level: "high" })).success).toBe(true);
		await (await run.prompt("hello again"))();
		expect(requests).toHaveLength(4);
	}, 120_000);
});
