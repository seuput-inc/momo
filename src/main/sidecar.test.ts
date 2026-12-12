import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { afterAll, beforeAll, describe, expect, it, onTestFinished, vi } from "vitest";
import { IPC_COMMANDS } from "../shared/ipc-types";
import type {
	CommandOutputFrame,
	PromptResultFrame,
	SessionSettledFrame,
	SidecarStatus,
	SidecarStatusPayload,
} from "../shared/rpc-types";
import { AGENT_CONTROL_DEFINITIONS } from "./agent-control/tools";
import { core } from "./core/process";
import type { OmpResolution } from "./omp-runtime";
import { PrefsStore } from "./prefs-store";
import { type SidecarFailureReport, SidecarManager, type SidecarOptions, type SlowStartReport } from "./sidecar";
import { SidecarPool } from "./sidecar-pool";
import { ANSWERS_COMMANDS, isolatedOmpArgs, ompRuns, RM_TEMP, writeFakeOmp } from "./test-fake-omp";
import type { TurnFixture, TurnPageRequest } from "./test-turn-edits-omp";
import { IPC_POLICY } from "./web/ipc-policy";

/** Temporary isolated OMP account registered in Rust Core for live sidecar lifecycle tests. */
let testAccountsDir = "";
let testOmpAccountId = "";

beforeAll(async () => {
	const workerHome = process.env.MOMO_TEST_CORE_HOME;
	if (!workerHome) throw new Error("Missing Vitest core home");
	testAccountsDir = await fs.mkdtemp(path.join(workerHome, "sidecar-accounts-"));
	core().userDataDir = testAccountsDir;
	await core().call("accounts.subscribe", { userData: testAccountsDir });
	const added = await core().call<{ ok: boolean; account?: { id: string } }>("accounts.addOmp", {
		label: "Sidecar Test OMP",
		mode: "isolated",
	});
	if (!added.result?.ok || !added.result.account?.id) {
		throw new Error("Failed to register temporary OMP account for sidecar.test.ts");
	}
	testOmpAccountId = added.result.account.id;
});

afterAll(async () => {
	if (testAccountsDir) {
		await core().stop();
		await fs.rm(testAccountsDir, RM_TEMP);
	}
});

/** Creates a SidecarManager bound to the temporary test OMP account (explicit-account-binding compliant). */
function createSidecar(options: SidecarOptions): SidecarManager {
	return new SidecarManager({ accountId: testOmpAccountId, ...options });
}

/** The stop's grace in the core (`tuning.stopGraceMs`): the core's clock cannot be moved, so a short one is waited out. */
const STOP_GRACE_MS = 1_000;

/** A resolved "system omp" that is really the test's fake sidecar script. */
function ompAt(bin: string): () => Promise<OmpResolution> {
	return async () => ({
		ok: true,
		runtime: { bin, version: "18.6.1", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
	});
}

async function waitForReady(sidecar: SidecarManager): Promise<void> {
	const ready = Promise.withResolvers<void>();
	const onStatus = ({ status }: { status: SidecarStatus }) => {
		if (status === "ready") ready.resolve();
	};
	sidecar.on("status", onStatus);
	try {
		await ready.promise;
	} finally {
		sidecar.off("status", onStatus);
	}
}

describe("get_turn_edits through a live sidecar", () => {
	const command = { type: "get_turn_edits" } as const;
	const call = (id: string, name: string, args: object) => ({ type: "toolCall", id, name, arguments: args });
	const assistant = (timestamp: number, ...calls: object[]) => ({
		role: "assistant",
		content: [{ type: "text", text: "working" }, ...calls],
		timestamp,
	});
	const result = (toolCallId: string, toolName: string, timestamp: number) => ({
		role: "toolResult",
		toolCallId,
		toolName,
		content: [{ type: "text", text: "ok" }],
		details: { diff: "+1 x" },
		timestamp,
	});
	const prompt = (timestamp: string | number) => ({ role: "user", content: "go", timestamp });

	async function open(fixture: TurnFixture) {
		const cwd = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-turn-")));
		const source = new URL("./test-turn-edits-omp.ts", import.meta.url).href;
		const bin = await writeFakeOmp(cwd, `import ${JSON.stringify(source)};`);
		const sidecar = createSidecar({ cwd, omp: ompAt(bin), bridgeDir: cwd, fresh: true });
		onTestFinished(async () => {
			sidecar.dispose();
			await sidecar.whenExited();
			await fs.rm(cwd, RM_TEMP);
		});
		await fs.writeFile(path.join(cwd, "transcript.json"), JSON.stringify(fixture));
		const ready = waitForReady(sidecar);
		sidecar.start();
		await ready;
		const client = sidecar.rpcClient;
		if (!client) throw new Error("no rpc client");
		return { cwd, sidecar, client };
	}

	async function pages(cwd: string): Promise<TurnPageRequest[]> {
		const log = await fs.readFile(path.join(cwd, "pages.jsonl"), "utf8");
		return log
			.trim()
			.split("\n")
			.filter(Boolean)
			.map(line => JSON.parse(line));
	}

	it("returns only the latest turn's edit calls and matching results without narrowing their JSON", async () => {
		let deep: unknown = [false, { "not.an.identifier": null }, -1.5];
		for (let depth = 0; depth < 160; depth++) deep = { inside: [deep] };
		const write = { ...call("w1", "write", { path: "b.ts", content: "b\n", deep }), provider: [null, 0] };
		const written = { ...result("w1", "write", 12), entryId: "e12", details: { diff: "+1 x", deep }, extra: [true] };
		const { client, sidecar, cwd } = await open({
			messages: [
				prompt(1),
				assistant(2, call("old", "edit", { path: "old.ts" })),
				result("old", "edit", 3),
				prompt("January 2, 2026 03:04:05 GMT"),
				result("old", "edit", 10),
				{ ...assistant(11, write, call("r1", "read", { path: "c.ts" })), entryId: "e11" },
				written,
				result("r1", "read", 13),
				{ ...prompt(14), steering: true },
				assistant(15, call("b1", "bash", { command: "ls" })),
				result("b1", "bash", 16),
				{ role: "assistant", content: "done", timestamp: "Fri, 02 Jan 2026 03:05:06 GMT" },
			],
		});
		const adopted = path.join(cwd, "adopted");
		await fs.mkdir(adopted);
		sidecar.adoptCwd(adopted);
		expect(await client.command(command)).toEqual({
			type: "response",
			id: expect.stringMatching(/^gui-\d+$/),
			command: command.type,
			success: true,
			data: {
				cwd: adopted,
				startedAt: Date.UTC(2026, 0, 2, 3, 4, 5),
				endedAt: Date.UTC(2026, 0, 2, 3, 5, 6),
				messages: [{ role: "assistant", content: [write], timestamp: 11 }, written],
			},
		});
	});

	it.each([600, 1500])("keeps an early edit across %i intervening calls using bounded forward pages", async count => {
		const previous = Array.from({ length: 400 }, (_, i) => prompt(i));
		const edit = call("early", "edit", { path: "early.ts" });
		const edited = result("early", "edit", count + 4);
		const messages = [
			...previous,
			prompt(1),
			assistant(2, edit),
			...Array.from({ length: count }, (_, i) => assistant(3 + i, call(`b${i}`, "bash", { command: "true" }))),
			edited,
		];
		const { client, cwd } = await open({ messages });
		expect((await client.command(command)).data).toEqual({
			cwd,
			startedAt: 1,
			endedAt: count + 4,
			messages: [{ role: "assistant", content: [edit], timestamp: 2 }, edited],
		});
		const [head, ...reads] = await pages(cwd);
		expect(head).toEqual({ offset: 0, limit: 0, turnStart: true });
		let next = previous.length;
		for (const { offset, limit } of reads) {
			expect(offset).toBe(next);
			expect(limit).toBeGreaterThan(0);
			expect(limit).toBeLessThanOrEqual(256);
			next = Math.min(messages.length, offset + limit);
		}
		expect(next).toBe(messages.length);
	});

	it.each(["moveLeaf", "grow"] as const)("rejects the whole read when a page changes (%s)", async onPage => {
		const { client } = await open({ messages: [prompt(1)], onPage });
		const response = await client.command(command);
		expect(response).toMatchObject({ command: command.type, success: false, code: "stale_cursor" });
		expect(response).not.toHaveProperty("data");
	});

	it.each(["codedError", "plainError"] as const)(
		"passes the bridge's failure back to the caller (%s)",
		async onPage => {
			const { client } = await open({ messages: [prompt(1)], onPage });
			const response = await client.command(command);
			expect(response).toMatchObject({ success: false, error: "Replay unavailable" });
			if (onPage === "codedError") expect(response).toHaveProperty("code", "unsupported_omp");
			else expect(response).not.toHaveProperty("code");
		},
	);

	it("never completes an old spawn's held page or services its retired client using the next spawn", async () => {
		const { client: old, sidecar, cwd } = await open({ messages: [prompt(1)], onPage: "hold" });
		const nextCwd = path.join(cwd, "next");
		await fs.mkdir(nextCwd);
		const edit = call("new", "apply_patch", { patch: "new" });
		await fs.writeFile(path.join(nextCwd, "transcript.json"), JSON.stringify({ messages: [assistant(42, edit)] }));
		const held = old.command(command);
		await expect.poll(async () => (await pages(cwd)).some(page => page.limit > 0)).toBe(true);
		await expect(old.stock({ type: "get_state" })).resolves.toMatchObject({
			success: true,
			data: { sessionId: "fixture" },
		});
		const restarted = waitForReady(sidecar);
		sidecar.restart(nextCwd);
		await restarted;
		await expect(held).resolves.toMatchObject({ success: false, code: "bridge_unavailable" });
		await expect(old.command(command)).resolves.toMatchObject({ success: false, code: "bridge_unavailable" });
		expect(await pages(nextCwd)).toEqual([]);

		const fresh = sidecar.rpcClient;
		if (!fresh) throw new Error("no rpc client after restart");
		expect((await fresh.command(command)).data).toEqual({
			cwd: nextCwd,
			startedAt: null,
			endedAt: 42,
			messages: [{ role: "assistant", content: [edit], timestamp: 42 }],
		});
		sidecar.kill();
		await expect(fresh.command(command)).resolves.toMatchObject({ success: false, code: "bridge_unavailable" });
	});
});

describe("a local pool lane", () => {
	it("defers its gate and start, releases its own process, and refuses its launch after the tab ID is reused", async () => {
		const cwd = await fs.mkdtemp(path.join(os.tmpdir(), "momo-pool-lane-"));
		const bin = await writeFakeOmp(
			cwd,
			[
				'import { createServer } from "node:net";',
				'createServer().listen(process.env.MOMO_BRIDGE, () => console.log(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }))).unref();',
				ANSWERS_COMMANDS,
			].join("\n"),
		);
		const manager = () => createSidecar({ cwd, fresh: true, bridgeDir: cwd, omp: ompAt(bin) });
		const pool = new SidecarPool(manager);
		const win = {
			webContents: { id: 52, send: vi.fn() },
			isDestroyed: () => false,
			once: vi.fn(),
			removeListener: vi.fn(),
		};
		const tab = "pool-lifecycle";
		const acquired = () => pool.acquire(cwd, win, tab, undefined, "agent", undefined, true, false, true);
		const gate = Promise.withResolvers<string | null>();
		const entered = Promise.withResolvers<void>();
		pool.worktreeStartGate = () => async () => {
			entered.resolve();
			return gate.promise;
		};
		const calls = vi.spyOn(core(), "call");
		try {
			const first = acquired();
			expect(first).toBeInstanceOf(SidecarManager);
			if (!(first instanceof SidecarManager)) throw new Error("Missing local sidecar");
			expect(first.status).toBe("asleep");
			expect(calls.mock.calls.some(([method]) => method === "pool.openLane" || method === "sidecar.open")).toBe(
				false,
			);
			const ready = waitForReady(first);
			expect(pool.startTab(tab)).toBe(first);
			await entered.promise;
			expect(first.status).toBe("starting");
			gate.resolve(null);
			await ready;
			const launch = calls.mock.calls.find(([method]) => method === "pool.openLane")?.[1];
			expect(launch).toMatchObject({
				pool: pool.coreInstance(),
				poolTab: tab,
				tab: first.laneId,
				gateOnOpen: true,
				startOnOpen: {},
			});
			expect(pool.releaseTab(tab)).toBe(true);
			await pool.whenTabExited(tab);
			const next = acquired();
			expect(next?.laneId).not.toBe(first.laneId);
			await expect(core().call("pool.openLane", launch)).rejects.toMatchObject({ code: "tab_closed" });
			expect(next?.status).toBe("asleep");
			expect(calls.mock.calls.map(([method]) => method)).not.toContain("sidecar.dispose");
		} finally {
			gate.resolve(null);
			pool.releaseTab(tab);
			await pool.whenTabExited(tab);
			calls.mockRestore();
			await fs.rm(cwd, RM_TEMP);
		}
	});
});

describe("SidecarManager", () => {
	it("serves plain stock commands once on the window's active or addressed local lane", async () => {
		const cwd = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-pool-read-")));
		const messages = [{ role: "user", content: "read from the local omp" }];
		const bin = await writeFakeOmp(
			cwd,
			`
			import { writeFileSync } from "node:fs";
			writeFileSync(${JSON.stringify(path.join(cwd, "argv.json"))}, JSON.stringify(process.argv.slice(2)));
			import { createInterface } from "node:readline";
			console.log(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }));
			let cycles = 0;
			let turns = 0;
			let autoRetry = true;
			createInterface({ input: process.stdin }).on("line", line => {
				const { type, id, enabled, origin, deliveryId, message } = JSON.parse(line);
				if (["prompt", "steer", "follow_up"].includes(type)) {
					const data = { turns: ++turns, deliveryId, agentInvoked: false };
					if (message === "use tool") {
						for (const event of [
							{ type: "agent_start" },
							{ type: "tool_execution_start", toolCallId: "t", toolName: "read", args: {} },
							{ type: "tool_execution_end", toolCallId: "t", toolName: "read", result: { content: [] }, isError: false },
							{ type: "message_end", message: { role: "assistant", content: "ok", timestamp: 1 } },
							{ type: "agent_end", messages: [] }
						]) console.log(JSON.stringify(event));
						data.agentInvoked = true;
					}
					console.log(JSON.stringify({ type: "response", id, command: type, success: message !== "reject", data }));
					return;
				}
				if (type === "cycle_thinking_level") {
					cycles++;
					return; // Applied, but the caller never hears the answer.
				}
				if (type === "set_auto_retry") autoRetry = enabled;
				const data = type === "get_state" ? { sessionId: "fake-chat", thinkingLevel:"high", systemPrompt:"hidden", dumpTools:[] }
					: type === "get_available_thinking_levels" ? { levels: ["off", "high"] }
					: type === "abort" ? { stripped: origin === undefined } : type === "get_messages" ? { messages: ${JSON.stringify(messages)} }
					: type === "get_last_assistant_text" ? { text: String(autoRetry) + "/" + cycles } : {};
				console.log(JSON.stringify({ type: "response", id, command: type, success: true, data }));
			});
		`,
		);
		const sidecar = createSidecar({ cwd, omp: ompAt(bin), fresh: true });
		const file = path.join(cwd, "gui-runtime.jsonl");
		const pool = new SidecarPool(() => sidecar, {
			file,
			context: { appVersion: "test", platform: process.platform, pid: process.pid },
		});
		const aborted = vi.fn();
		pool.onPageAbort = aborted;
		const win = {
			webContents: { id: 51, send: vi.fn() },
			isDestroyed: () => false,
			once: vi.fn(),
			removeListener: vi.fn(),
		};
		const invoke = async (channel: string, window: number, args: unknown[]) =>
			(
				await core().call<{ value: unknown }>("ipc.call", {
					channel,
					dir: "invoke",
					caller: { key: `w${window}`, window, connId: null, deviceId: null },
					args,
				})
			).result.value;
		const tab = "local-read";
		try {
			// Bind only the shell IPC table. A Node fallback rejects with rpc_unavailable.
			await core().call("ipc.start", { policy: IPC_POLICY, userData: testAccountsDir });
			pool.registerWindow(win, cwd);
			await expect(invoke(IPC_COMMANDS.SIDECAR_STATUS_GET, 51, [])).resolves.toEqual({ status: "starting", cwd });
			const ready = waitForReady(sidecar);
			expect(pool.acquire(cwd, win, tab)).toBe(sidecar);
			await ready;
			const state = await invoke(IPC_COMMANDS.RPC_COMMAND, 51, [
				{ command: { type: "get_state", id: "state", brief: true } },
			]);
			expect(state).toMatchObject({
				success: true,
				id: "state",
				data: { sessionId: "fake-chat", cwd, availableThinkingLevels: ["high"], thinkingConfigured: "high" },
			});
			expect(state).not.toHaveProperty("data.systemPrompt");
			expect(state).not.toHaveProperty("data.dumpTools");
			const events: string[] = [];
			sidecar.on("events", (batch: Array<{ type: string }>) => events.push(...batch.map(e => e.type)));
			const turn = (id: string, type: string, message: string, deliveryId?: string) =>
				invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, 51, [{ tabId: tab, command: { type, id, message, deliveryId } }]);
			const missing = path.join(testAccountsDir, "web-uploads", "file with spaces.txt");
			await expect(turn("missing", "prompt", `@"${missing}"`)).resolves.toMatchObject({
				code: "attachment_gone",
				id: "missing",
				success: false,
				error: "file with spaces.txt",
			});
			for (const id of ["first", "replay"]) {
				await expect(turn(id, "prompt", "use tool", "once-per-page-test")).resolves.toEqual({
					type: "response",
					command: "prompt",
					id,
					success: true,
					data: { turns: 1, agentInvoked: true },
				});
			}
			await vi.waitFor(() =>
				expect(events).toEqual(
					expect.arrayContaining(["tool_execution_start", "tool_execution_end", "message_end"]),
				),
			);
			await expect(turn("s", "steer", "steering")).resolves.toMatchObject({
				id: "s",
				success: true,
				data: { turns: 2 },
			});
			await expect(turn("f", "follow_up", "queued")).resolves.toMatchObject({
				id: "f",
				success: true,
				data: { turns: 3 },
			});
			await expect(turn("r", "prompt", "reject", "retry-after-refusal")).resolves.toMatchObject({
				id: "r",
				success: false,
				data: { turns: 4 },
			});
			await expect(turn("r2", "prompt", "retry", "retry-after-refusal")).resolves.toMatchObject({
				id: "r2",
				success: true,
				data: { turns: 5 },
			});
			const command = { type: "get_messages", id: "page-read" };
			const read = {
				type: "response",
				command: "get_messages",
				success: true,
				data: { messages },
				id: expect.stringMatching(/^gui-\d+$/),
			};
			await expect(invoke(IPC_COMMANDS.RPC_COMMAND, 51, [{ tabId: "ignored", command }])).resolves.toEqual(read);
			await expect(invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, 51, [{ tabId: tab, command }])).resolves.toEqual(read);
			for (const command of [
				{ type: "get_subagents" },
				{ type: "set_todos", phases: [] },
				{ type: "export_html" },
			]) {
				await expect(
					invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, 51, [{ tabId: tab, command }]),
				).resolves.toMatchObject({
					success: true,
					command: command.type,
				});
			}
			const set = { type: "set_auto_retry", enabled: false };
			await expect(
				invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, 51, [{ tabId: tab, command: set }]),
			).resolves.toMatchObject({
				success: true,
				command: "set_auto_retry",
			});
			await expect(
				invoke(IPC_COMMANDS.RPC_COMMAND, 51, [
					{
						command: { type: "cycle_thinking_level", id: "cycle" },
						timeoutMs: 500,
					},
				]),
			).resolves.toEqual({
				type: "response",
				command: "cycle_thinking_level",
				id: "cycle",
				success: false,
				code: "rpc_delivery_unknown",
				error: "RPC timeout (500ms): cycle_thinking_level",
			});
			await expect(
				invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, 52, [{ tabId: tab, command: { ...set, enabled: true } }]),
			).resolves.toMatchObject({
				success: false,
				code: "sidecar_not_connected",
			});
			await expect(
				invoke(IPC_COMMANDS.RPC_COMMAND, 51, [{ command: { type: "abort", origin: { surface: "esc" } } }]),
			).resolves.toMatchObject({ command: "abort", success: true, data: { stripped: true } });
			expect(aborted.mock.calls).toEqual([[tab]]);
			expect(pool.resumeFacts().find(fact => fact.tabId === tab)?.stopped).toBe(true);
			expect(JSON.parse(await fs.readFile(file, "utf8"))).toMatchObject({
				source: "turn-stop",
				details: { by: "window", surface: "esc", window: 51, tab },
			});
			await expect(
				invoke(IPC_COMMANDS.RPC_COMMAND, 51, [{ command: { type: "set_thinking_level", level: "high" } }]),
			).rejects.toMatchObject({ code: "rpc_unavailable" });
			await expect(
				invoke(IPC_COMMANDS.RPC_COMMAND, 51, [{ command: { type: "get_last_assistant_text" } }]),
			).resolves.toMatchObject({
				data: { text: "false/1" },
			});
			await expect(invoke(IPC_COMMANDS.SIDECAR_STATUS_GET, 51, [])).resolves.toMatchObject({ cwd, status: "ready" });
			await expect(invoke(IPC_COMMANDS.SIDECAR_RESTART, 52, [{ tabId: tab }])).rejects.toMatchObject({
				code: "unknown_tab",
			});
			const previousSpawn = sidecar.stockSpawn;
			const restart = vi.spyOn(core(), "call");
			try {
				const file = path.join(cwd, "saved.jsonl");
				await fs.writeFile(file, "");
				await invoke(IPC_COMMANDS.SIDECAR_RESTART, 51, [{ tabId: tab, sessionPath: file }]);
				await vi.waitFor(
					() => {
						expect(sidecar.status).toBe("ready");
						expect(sidecar.stockSpawn).toBeDefined();
						expect(sidecar.stockSpawn).not.toBe(previousSpawn);
					},
					{ timeout: 10_000 },
				);
				const args = JSON.parse(await fs.readFile(path.join(cwd, "argv.json"), "utf8"));
				expect(isolatedOmpArgs(args)).toEqual(["--mode", "rpc-ui", "--session", file]);
				expect(restart.mock.calls.some(([method]) => method === "sidecar.restart")).toBe(false);
			} finally {
				restart.mockRestore();
			}
			// Changing projects starts fresh, even after this lane resumed a saved file.
			const next = path.join(cwd, "next");
			await expect(invoke(IPC_COMMANDS.SIDECAR_SET_PROJECT, 51, [{ cwd: next }])).resolves.toBe(false);
			await fs.mkdir(next);
			const restarted = waitForReady(sidecar);
			await expect(invoke(IPC_COMMANDS.SIDECAR_SET_PROJECT, 51, [{ cwd: next }])).resolves.toBe(true);
			await restarted;
			expect(pool.windowCwd(51)).toBe(next);
			expect(sidecar.cwd).toBe(next);
			expect(isolatedOmpArgs(JSON.parse(await fs.readFile(path.join(cwd, "argv.json"), "utf8")))).not.toContain(
				"--session",
			);
		} finally {
			pool.releaseTab(tab);
			await pool.whenTabExited(tab);
			await fs.rm(cwd, RM_TEMP);
		}
	});

	it("sleeps a hidden stock lane through the pool and reopens its saved file when shown", async () => {
		const cwd = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-pool-sleep-")));
		const file = path.join(cwd, "hidden.jsonl");
		await fs.writeFile(file, "");
		const bin = await writeFakeOmp(
			cwd,
			`
			import { createInterface } from "node:readline";
			const i = process.argv.indexOf("--session");
			const file = i < 0 ? undefined : process.argv[i + 1];
			console.log(JSON.stringify({type:"ready", protocolVersion:1, supportedProtocolVersions:[1]}));
			createInterface({input:process.stdin}).on("line", line => {
				const {id,type} = JSON.parse(line);
				const data = type === "get_state" ? { sessionFile:file, sessionId:file ? "hidden" : "shown", isSettled:true } : {};
				console.log(JSON.stringify({type:"response", id, command:type, success:true, data}));
			});
		`,
		);
		const create = () => createSidecar({ cwd, omp: ompAt(bin) });
		const shown = create();
		const hidden = create();
		const pool = new SidecarPool((_cwd, _kind, _fresh, _device, id) => (id === "shown" ? shown : hidden));
		const win = {
			webContents: { id: 52, send: vi.fn() },
			isDestroyed: () => false,
			once: vi.fn(),
			removeListener: vi.fn(),
		};
		try {
			const ready = Promise.all([waitForReady(shown), waitForReady(hidden)]);
			expect(pool.acquire(cwd, win, "shown")).toBe(shown);
			expect(pool.acquire(cwd, win, "hidden", file)).toBe(hidden);
			await ready;
			expect(await pool.releaseIdle("shown")).toBe(false);
			const sleep = vi.spyOn(hidden, "sleep");
			expect(await pool.releaseIdle("hidden")).toBe(true);
			expect(sleep).not.toHaveBeenCalled();
			expect(hidden.status).toBe("asleep");
			expect(hidden.rpcClient).toBeNull();
			const woke = waitForReady(hidden);
			await core().call("ipc.start", { policy: IPC_POLICY });
			await core().call("ipc.call", {
				channel: IPC_COMMANDS.SET_ACTIVE_TAB,
				dir: "invoke",
				caller: { key: "w52", window: 52, connId: null, deviceId: null },
				args: [{ tabId: "hidden" }],
			});
			await woke;
			await expect(hidden.rpcClient?.command({ type: "get_state" })).resolves.toMatchObject({
				success: true,
				data: { sessionFile: file },
			});
		} finally {
			pool.releaseTab("hidden");
			pool.releaseTab("shown");
			await Promise.all([pool.whenTabExited("hidden"), pool.whenTabExited("shown")]);
			await fs.rm(cwd, RM_TEMP);
		}
	});

	it("passes the active session path on a manual restart", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-"));
		const logPath = path.join(tempDir, "argv.json");
		const sessionPath = path.join(tempDir, "session.jsonl");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(logPath)}, JSON.stringify(process.argv.slice(2)));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		await fs.writeFile(sessionPath, "");

		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir });
		try {
			const firstReady = waitForReady(sidecar);
			sidecar.start();
			await firstReady;

			const restarted = waitForReady(sidecar);
			sidecar.restart(undefined, sessionPath);
			await restarted;

			const argv: string[] = JSON.parse(await fs.readFile(logPath, "utf8"));
			const launch = isolatedOmpArgs(argv);
			expect(JSON.parse(await fs.readFile(argv.at(-1)!, "utf8"))).toEqual({
				disabledProviders: ["openrouter", "amazon-bedrock", "bedrock-mantle"],
			});
			expect(launch).toEqual(["--mode", "rpc-ui", "--session", sessionPath]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("runs the omp and its tool at below-normal CPU priority", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-priority-"));
		const probe = `const os = require("node:os"); console.log(JSON.stringify({omp: os.getPriority(process.ppid), tool: os.getPriority()}))`;
		const bin = await writeFakeOmp(
			dir,
			`import { execFileSync } from "node:child_process";
			import { createInterface } from "node:readline";
			createInterface({ input: process.stdin }).on("line", line => {
				const { id, type } = JSON.parse(line);
				const data = type === "get_state" ? JSON.parse(execFileSync(${JSON.stringify(process.execPath)}, ["-e", ${JSON.stringify(probe)}], { encoding: "utf8" })) : {};
				console.log(JSON.stringify({type: "response", id, command: type, success: true, data}));
			});
			console.log(JSON.stringify({type: "ready", supportedProtocolVersions: [1]}));`,
		);
		const sc = createSidecar({ omp: ompAt(bin), cwd: dir });
		try {
			const ready = waitForReady(sc);
			sc.start();
			await ready;
			const priority = os.constants.priority.PRIORITY_BELOW_NORMAL;
			expect(await sc.rpcClient?.stock({ type: "get_state" })).toMatchObject({
				success: true,
				data: { omp: priority, tool: priority },
			});
		} finally {
			sc.dispose();
			await sc.whenExited();
			await fs.rm(dir, RM_TEMP);
		}
	});

	it.each([
		{ hostTools: false, extra: [] as string[] },
		// Agent control on (agent-control/tools.ts): its tools register with stock beside Momo's own.
		{ hostTools: true, extra: AGENT_CONTROL_DEFINITIONS.map(tool => tool.name) },
	])(
		"configures v2 sidecars with the GUI event filter and host tools (agent control: $hostTools)",
		async ({ hostTools, extra }) => {
			const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-filter-"));
			const commandLog = path.join(tempDir, "commands.json");
			const binaryPath = await writeFakeOmp(
				tempDir,
				`import * as fs from "node:fs";\nimport { createInterface } from "node:readline";\nconst commands: unknown[] = [];\nconst rl = createInterface({ input: process.stdin });\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 2, supportedProtocolVersions: [1, 2], maxFrameBytes: 1048576, maxReassembledFrameBytes: 67108864 }) + "\\n");\nrl.on("line", line => {\n\tconst command = JSON.parse(line) as { id?: string; type: string; events?: string[] | null };\n\tcommands.push(command);\n\tfs.writeFileSync(${JSON.stringify(commandLog)}, JSON.stringify(commands));\n\tprocess.stdout.write(JSON.stringify({ type: "response", id: command.id, command: command.type, success: true, data: {} }) + "\\n");\n});\n`,
			);

			const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, hostTools: () => hostTools });
			try {
				const ready = waitForReady(sidecar);
				sidecar.start();
				await ready;
				await expect
					.poll(
						async () => {
							try {
								return JSON.parse(await fs.readFile(commandLog, "utf8")) as Array<{
									type: string;
									events?: string[] | null;
								}>;
							} catch {
								return [];
							}
						},
						{ timeout: 5_000, interval: 25 },
					)
					.toHaveLength(5);

				const commands = JSON.parse(await fs.readFile(commandLog, "utf8")) as Array<{
					type: string;
					events?: string[] | null;
					tools?: Array<{ name: string }>;
				}>;
				// `get_state` last: the omp's first answer, after which the tab reads ready.
				expect(commands.map(command => command.type)).toEqual([
					"negotiate_protocol",
					"set_event_filter",
					"set_ask_dialog",
					"set_host_tools",
					"get_state",
				]);
				expect(commands[3]?.tools?.map(tool => tool.name)).toEqual([
					"gui_terminal_read",
					"gui_visualize",
					...extra,
				]);
				expect(commands[1]?.events).toContain("message_update");
			} finally {
				sidecar.dispose();
				await fs.rm(tempDir, RM_TEMP);
			}
		},
	);

	it("spawns a chat sidecar with the same full-tool argv as an agent", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-chat-"));
		const logPath = path.join(tempDir, "argv.json");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(logPath)}, JSON.stringify(process.argv.slice(2)));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);

		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, kind: "chat" });
		try {
			const ready = waitForReady(sidecar);
			sidecar.start();
			await ready;

			const launch = isolatedOmpArgs(JSON.parse(await fs.readFile(logPath, "utf8")));
			expect(launch).toEqual(["--mode", "rpc-ui"]);
			expect(launch).not.toContain("--no-tools");
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	// formal/tab-session F1: this case once expected the restart to drop the pin as soon as the tab booted, which left
	// an omp that crashed before naming its session to stock's autoResume (another conversation in a new tab).
	it("pins autoResume off for a freshly created tab until its omp names a session", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-fresh-"));
		const logPath = path.join(tempDir, "argv.json");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(logPath)}, JSON.stringify(process.argv.slice(2)));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);

		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, fresh: true, bridgeDir: tempDir });
		try {
			const ready = waitForReady(sidecar);
			sidecar.start();
			await ready;

			const bridgeEntry = path.join(tempDir, "index.ts");
			const launch = isolatedOmpArgs(JSON.parse(await fs.readFile(logPath, "utf8")));
			expect(launch).toEqual([
				"--mode",
				"rpc-ui",
				"--config",
				path.join(tempDir, "fresh-launch.yml"),
				"-e",
				bridgeEntry,
			]);

			// This omp never answers get_state: the tab still has no session, so the restart starts a new one again.
			const restarted = waitForReady(sidecar);
			sidecar.restart();
			await restarted;
			const restartLaunch = isolatedOmpArgs(JSON.parse(await fs.readFile(logPath, "utf8")));
			expect(restartLaunch).toEqual(launch);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("starts a fresh session in its folder when the session's file was never written", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-unwritten-"));
		const logPath = path.join(tempDir, "argv.json");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(logPath)}, JSON.stringify(process.argv.slice(2)));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);

		// Not `fresh`: a restored tab or an omp restart, whose session got its path before stock wrote the file.
		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, bridgeDir: tempDir });
		try {
			const ready = waitForReady(sidecar);
			sidecar.restart(undefined, path.join(tempDir, "never-written.jsonl"));
			await ready;

			// No `--session` on a missing file (stock exits "Session not found"), and no autoResume of another session.
			const launch = isolatedOmpArgs(JSON.parse(await fs.readFile(logPath, "utf8")));
			expect(launch).toEqual([
				"--mode",
				"rpc-ui",
				"--config",
				path.join(tempDir, "fresh-launch.yml"),
				"-e",
				path.join(tempDir, "index.ts"),
			]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("opens a stored session only once no other omp owns it, so the session never moves to a new file", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-owned-"));
		const logPath = path.join(tempDir, "argv.json");
		const sessionPath = path.join(tempDir, "s.jsonl");
		await fs.writeFile(sessionPath, "{}\n");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(logPath)}, JSON.stringify(process.argv.slice(2)));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		let letGo = (): void => {};
		const released = new Promise<void>(resolve => {
			letGo = resolve;
		});
		const waited: string[] = [];
		const sidecar = createSidecar({
			omp: ompAt(binaryPath),
			cwd: tempDir,
			sessionFree: async file => {
				waited.push(file);
				await released;
				return "free";
			},
		});
		try {
			const ready = waitForReady(sidecar);
			sidecar.restart(undefined, sessionPath);
			await new Promise(resolve => setTimeout(resolve, 300));
			expect(waited).toEqual([sessionPath]);
			await expect(fs.access(logPath)).rejects.toThrow();
			letGo();
			await ready;
			expect(JSON.parse(await fs.readFile(logPath, "utf8"))).toContain(sessionPath);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("opens nothing on a session another omp keeps owning, says why, and opens it by itself once that omp lets go", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-held-"));
		const logPath = path.join(tempDir, "argv.json");
		const sessionPath = path.join(tempDir, "s.jsonl");
		await fs.writeFile(sessionPath, "{}\n");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(logPath)}, JSON.stringify(process.argv.slice(2)));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		let held = true;
		const sidecar = createSidecar({
			omp: ompAt(binaryPath),
			cwd: tempDir,
			sessionFree: async () => {
				await new Promise(resolve => setTimeout(resolve, 50));
				return held ? "owned" : "free";
			},
			sessionOwnedText: () => "still open in another omp",
		});
		try {
			const failed = new Promise<{ status: SidecarStatus; message?: string }>(resolve =>
				sidecar.on("status", payload => {
					if (payload.status === "error") resolve(payload);
				}),
			);
			sidecar.restart(undefined, sessionPath);
			expect(await failed).toMatchObject({
				status: "error",
				message: "still open in another omp",
				sessionHeld: true,
			});
			await new Promise(resolve => setTimeout(resolve, 200));
			await expect(fs.access(logPath)).rejects.toThrow();
			// The other omp exits: the tab opens the session itself, with no Restart.
			const ready = waitForReady(sidecar);
			held = false;
			await ready;
			expect(JSON.parse(await fs.readFile(logPath, "utf8"))).toContain(sessionPath);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("routes prompt results, settled state, and text-mode command output as dedicated frames", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-output-"));
		const binaryPath = await writeFakeOmp(
			tempDir,
			`process.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\nprocess.stdout.write(JSON.stringify({ type: "prompt_result", id: "local-command", agentInvoked: false }) + "\\n");\nprocess.stdout.write(JSON.stringify({ type: "session_settled" }) + "\\n");\nprocess.stdout.write(JSON.stringify({ type: "command_output", text: "Enabled models" }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);

		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir });
		const received = Promise.withResolvers<CommandOutputFrame>();
		sidecar.once("commandOutput", frame => received.resolve(frame as CommandOutputFrame));
		const promptResult = Promise.withResolvers<PromptResultFrame>();
		sidecar.once("promptResult", frame => promptResult.resolve(frame as PromptResultFrame));
		const settled = Promise.withResolvers<SessionSettledFrame>();
		sidecar.once("sessionSettled", frame => settled.resolve(frame as SessionSettledFrame));
		try {
			sidecar.start();
			expect(await Promise.all([promptResult.promise, settled.promise, received.promise])).toEqual([
				{ type: "prompt_result", id: "local-command", agentInvoked: false },
				{ type: "session_settled" },
				{ type: "command_output", text: "Enabled models" },
			]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("keeps GUI and stock commands separate and delivers agent_end with its entry ids", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-local-"));
		const commandLog = path.join(tempDir, "commands.json");
		const titleLog = path.join(tempDir, "titles.json");
		const script = [
			'import * as fs from "node:fs";',
			'import { createInterface } from "node:readline";',
			'import * as net from "node:net";',
			"const out = (frame: unknown) => process.stdout.write(JSON.stringify(frame) + '\\n');",
			"const seen: string[] = [];",
			// ✨ requests as the bridge saw them: the one held for a call-off, and the call-off's id.
			"const titleEvents: string[] = [];",
			"let heldTitle: { socket: net.Socket; id: unknown; requestId: string } | undefined;",
			`const noteTitle = (event: string) => { titleEvents.push(event); fs.writeFileSync(${JSON.stringify(titleLog)}, JSON.stringify(titleEvents)); };`,
			'const userMessage = { role: "user", content: "hi", timestamp: 10 };',
			'const entries = [{ type: "message", id: "e1", parentId: null, timestamp: "2026-01-01T00:00:00.000Z", message: userMessage }];',
			// The bridge server would keep the fake alive after stdin closes; on Windows the live
			// process then locks tempDir (its cwd) and the cleanup rmdir fails with EBUSY.
			"let titles = 0;",
			"const localReply = (r, socket) => {",
			'  if (r.method === "regenerate_title_cancel") {',
			'    noteTitle("cancel " + r.params.requestId);',
			"    if (heldTitle && heldTitle.requestId === r.params.requestId) {",
			'      heldTitle.socket.write(JSON.stringify({ id: heldTitle.id, ok: true, result: { title: null, reason: "superseded" } }) + String.fromCharCode(10));',
			"      heldTitle = undefined;",
			"    }",
			"    return { ok: true, result: { cancelled: true } };",
			"  }",
			'  if (r.method === "advisor_stats") return { ok: true, result: Object.keys(r.params).length === 0 ? { calls: 3 } : null };',
			'  if (r.method === "checkout_peers.get") return { ok: true, result: Object.keys(r.params).length === 0 ? { peers: [] } : null };',
			'  if (r.method === "modes.autopilot_status") return { ok: true, result: Object.keys(r.params).length === 0 ? { active: false } : null };',
			'  if (r.method === "workspace.directories") return { ok: true, result: "params" in r ? null : { directories: [] } };',
			'  if (r.method === "composer.last_link") return { ok: true, result: "params" in r ? null : { url: "https://example.org/doc" } };',
			'  if (r.method === "next_prompt_state") return { ok: true, result: "params" in r ? null : { suggestions: true, inline: false } };',
			'  if (r.method === "worktree_lifecycle_settings") return { ok: true, result: "params" in r ? null : { onExit: "keep" } };',
			'  if (r.method !== "regenerate_title") return { ok: true, result: answer(r) };',
			"  switch (++titles) {",
			'    case 1: return { ok: true, result: { title: null, reason: typeof r.params?.requestId === "string" ? "none" : "no request id" } };',
			'    case 2: return { ok: true, result: { title: "Fresh title" } };',
			'    case 3: return { ok: false, code: "unsupported_omp", error: "Title unavailable" };',
			"    case 4:",
			"      heldTitle = { socket, id: r.id, requestId: r.params.requestId };",
			'      noteTitle("held " + r.params.requestId);',
			"      return undefined;",
			"    default: return undefined;",
			"  }",
			"};",
			'const answer = (request) => request.method === "sessions.transcript" ? { leafId: "e1", total: 1, messages: [{ ...userMessage, entryId: "e1" }] } : request.method === "sessions.attach_entry_ids" ? { messages: request.params.messages.map(message => ({ ...message, entryId: "e1" })) } : null;',
			'net.createServer(socket => { socket.setEncoding("utf8"); let buffer = ""; socket.on("data", chunk => { buffer += chunk; for (let i = buffer.indexOf("\\n"); i !== -1; i = buffer.indexOf("\\n")) { const request = JSON.parse(buffer.slice(0, i)); buffer = buffer.slice(i + 1); const reply = localReply(request, socket); if (reply) socket.write(JSON.stringify({ id: request.id, ...reply }) + "\\n"); } }); }).listen(process.env.MOMO_BRIDGE, () => out({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }));',
			"createInterface({ input: process.stdin }).on('line', line => {",
			"\tconst command = JSON.parse(line);",
			"\tseen.push(command.type);",
			`\tfs.writeFileSync(${JSON.stringify(commandLog)}, JSON.stringify(seen));`,
			'\tif (command.type === "get_state") return out({ type: "response", id: command.id, command: "get_state", success: true, data: { sessionId: "s1" } });',
			'\tout({ type: "response", id: command.id, command: command.type, success: true });',
			'\tif (command.type === "prompt") {',
			'\t\tout({ type: "agent_end", messages: [userMessage] });',
			'\t\tout({ type: "prompt_result", id: command.id, agentInvoked: true });',
			'\t\tout({ type: "session_settled" });',
			"\t}",
			"});",
			'process.stdin.on("end", () => process.exit(0));',
		].join("\n");
		const binaryPath = await writeFakeOmp(tempDir, script);

		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, bridgeDir: tempDir });
		const frames: Array<{ type: string; messages?: Array<{ entryId?: string }> }> = [];
		sidecar.on("frame", frame => frames.push(frame));
		// What listeners hear: agent events leave in batches, the run's settle frames on their own. A tab's status follows
		// the settle frames, so they must not overtake the batch that holds agent_end.
		const heard: string[] = [];
		sidecar.on("events", (events: Array<{ type: string }>) => heard.push(...events.map(event => event.type)));
		sidecar.on("promptResult", () => heard.push("promptResult"));
		sidecar.on("sessionSettled", () => heard.push("sessionSettled"));
		try {
			const ready = waitForReady(sidecar);
			sidecar.start();
			await ready;
			const client = sidecar.rpcClient;
			if (!client) throw new Error("no rpc client");

			const transcript = await client.command({ type: "get_transcript" });
			expect(transcript).toMatchObject({
				type: "response",
				command: "get_transcript",
				success: true,
				data: { messages: [{ role: "user", entryId: "e1" }] },
			});

			await client.command({ type: "prompt", message: "hi" });
			await expect
				.poll(() => frames.map(frame => frame.type))
				.toEqual(["agent_end", "prompt_result", "session_settled"]);
			expect(frames[0]?.messages?.[0]?.entryId).toBe("e1");
			expect(heard).toEqual(["agent_end", "promptResult", "sessionSettled"]);
			// Transcript and entry-id matching go through the bridge, never raw get_entries.
			const commands = JSON.parse(await fs.readFile(commandLog, "utf8")) as string[];
			expect(commands).not.toContain("get_transcript");
			expect(commands).toEqual(["get_state", "prompt"]);
			for (const [type, data] of [
				["get_advisor_stats", { calls: 3 }],
				["get_checkout_peers", { peers: [] }],
				["get_autopilot", { active: false }],
				["get_directories", { directories: [] }],
				["regenerate_session_title", { title: null, reason: "none" }],
				["get_last_link", { url: "https://example.org/doc" }],
				["get_next_prompt", { suggestions: true, inline: false }],
				["worktree_lifecycle_settings", { onExit: "keep" }],
			] as const) {
				const command = { type, id: "renderer-id" };
				await expect(client.command(command)).resolves.toEqual({
					id: expect.stringMatching(/^gui-\d+$/),
					type: "response",
					command: type,
					success: true,
					data,
				});
				const direct = await client.stock(command);
				expect(direct.success).toBe(true);
				expect(direct).not.toHaveProperty("data");
			}
			expect(JSON.parse(await fs.readFile(commandLog, "utf8"))).toEqual([
				...commands,
				"get_advisor_stats",
				"get_checkout_peers",
				"get_autopilot",
				"get_directories",
				"regenerate_session_title",
				"get_last_link",
				"get_next_prompt",
				"worktree_lifecycle_settings",
			]);
			await expect(client.command({ type: "regenerate_session_title" })).resolves.toMatchObject({
				success: true,
				data: { title: "Fresh title" },
			});
			await expect(client.command({ type: "regenerate_session_title" })).resolves.toMatchObject({
				command: "regenerate_session_title",
				success: false,
				code: "unsupported_omp",
				error: "Title unavailable",
			});
			// A caller that stops waiting (a paired device's dropped link) calls the bridge's ✨ off by its id.
			const caller = new AbortController();
			const calledOff = client.command(
				{ type: "regenerate_session_title" },
				Number.POSITIVE_INFINITY,
				caller.signal,
			);
			await expect
				.poll(async () => JSON.parse(await fs.readFile(titleLog, "utf8").catch(() => "[]")) as string[])
				.toHaveLength(1);
			caller.abort();
			await expect(calledOff).resolves.toMatchObject({ success: true, data: { title: null, reason: "superseded" } });
			const [held, cancelled] = JSON.parse(await fs.readFile(titleLog, "utf8")) as string[];
			expect(held).toMatch(/^held title-/);
			expect(cancelled).toBe(held?.replace("held", "cancel"));
			await expect(client.command({ type: "regenerate_session_title" }, 20)).rejects.toThrow(
				"RPC timeout (20ms): regenerate_session_title",
			);
			sidecar.kill();
			await expect(client.command({ type: "regenerate_session_title" })).resolves.toMatchObject({
				success: false,
				code: "bridge_unavailable",
			});
			await expect(client.stock({ type: "regenerate_session_title" })).rejects.toThrow("Sidecar disconnected");
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("tells its listeners the live session's new name when a rename succeeds, as stock's RPC rename does not", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-rename-"));
		const sessionFile = path.join(tempDir, "session.jsonl");
		// Stock 18.14: `set_session_name` answers success and sends no `session_info_update`.
		const script = [
			'import { createInterface } from "node:readline";',
			"const out = (frame: unknown) => process.stdout.write(JSON.stringify(frame) + '\\n');",
			'out({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] });',
			"createInterface({ input: process.stdin }).on('line', line => {",
			"\tconst command = JSON.parse(line);",
			`\tif (command.type === "get_state") return out({ type: "response", id: command.id, command: "get_state", success: true, data: { sessionId: "s1", sessionFile: ${JSON.stringify(sessionFile)}, sessionName: "Old name" } });`,
			'\tif (command.type === "set_session_name" && command.name === "Refused") return out({ type: "response", id: command.id, command: command.type, success: false, error: "no" });',
			'\tout({ type: "response", id: command.id, command: command.type, success: true });',
			"});",
			'process.stdin.on("end", () => process.exit(0));',
		].join("\n");
		const binaryPath = await writeFakeOmp(tempDir, script);
		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, bridgeDir: tempDir });
		const titles: unknown[] = [];
		sidecar.on("sessionInfoUpdate", frame => titles.push(frame));
		try {
			const ready = waitForReady(sidecar);
			sidecar.start();
			await ready;
			const client = sidecar.rpcClient;
			if (!client) throw new Error("no rpc client");
			// The sidebar's path (the session by its file) and the title bar's (the tab's own session).
			expect(
				await client.command({ type: "set_session_name", name: " Named by hand ", sessionPath: sessionFile }),
			).toMatchObject({ success: true });
			await expect.poll(() => titles).toEqual([{ type: "session_info_update", title: "Named by hand" }]);
			// A refused rename names nothing: the next one is the only title after the first.
			expect(await client.command({ type: "set_session_name", name: "Refused" })).toMatchObject({ success: false });
			expect(await client.command({ type: "set_session_name", name: "Again" })).toMatchObject({ success: true });
			await expect.poll(() => titles).toHaveLength(2);
			expect(titles[1]).toEqual({ type: "session_info_update", title: "Again" });
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("delivers the events omp sent before a response ahead of that response", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-order-"));
		const script = [
			'import { createInterface } from "node:readline";',
			'import * as net from "node:net";',
			"const out = (frame: unknown) => process.stdout.write(JSON.stringify(frame) + '\\n');",
			'const answer = (request) => request.method === "sessions.transcript" ? { leafId: "e1", total: 0, messages: [] } : null;',
			'net.createServer(socket => { socket.setEncoding("utf8"); let buffer = ""; socket.on("data", chunk => { buffer += chunk; for (let i = buffer.indexOf("\\n"); i !== -1; i = buffer.indexOf("\\n")) { const request = JSON.parse(buffer.slice(0, i)); buffer = buffer.slice(i + 1); socket.write(JSON.stringify({ id: request.id, ok: true, result: answer(request) }) + "\\n"); } }); }).listen(process.env.MOMO_BRIDGE, () => out({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }));',
			"createInterface({ input: process.stdin }).on('line', line => {",
			"\tconst command = JSON.parse(line);",
			// A step the agent took before this answer, as a run streams between commands.
			'\tif (command.type === "abort") out({ type: "tool_execution_start", toolCallId: "c1", toolName: "wait", args: {} });',
			'\tif (command.type === "abort") out({ type: "extension_ui_request", id: "question", method: "form", html: "<form></form>" });',
			'\tout({ type: "response", id: command.id, command: command.type, success: true, data: { sessionId: "s1" } });',
			// One it took right after: still batched when main answers the next command itself.
			'\tif (command.type === "abort") out({ type: "tool_execution_end", toolCallId: "c1", toolName: "wait", result: {}, isError: false });',
			"});",
			'process.stdin.on("end", () => process.exit(0));',
		].join("\n");
		const binaryPath = await writeFakeOmp(tempDir, script);

		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, bridgeDir: tempDir });
		const order: string[] = [];
		sidecar.on("events", (events: Array<{ type: string }>) => {
			for (const event of events) order.push(event.type);
		});
		sidecar.on("extensionUi", () => order.push("form"));
		try {
			const ready = waitForReady(sidecar);
			sidecar.start();
			await ready;
			const client = sidecar.rpcClient;
			if (!client) throw new Error("no rpc client");
			// Connects the bridge and learns the session, so the snapshot below is one quick bridge reply.
			await client.command({ type: "get_transcript" });

			// A response omp sends itself.
			await client.command({ type: "abort" });
			order.push("abort response");
			// A response main answers from a bridge snapshot.
			await client.command({ type: "get_transcript" });
			order.push("transcript response");
			expect(order).toEqual([
				"tool_execution_start",
				"form",
				"abort response",
				"tool_execution_end",
				"transcript response",
			]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("passes the bridge's goal time limit frame on with the agent events, so the window toasts it", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-goal-limit-"));
		const script = [
			'import { createInterface } from "node:readline";',
			'import * as net from "node:net";',
			"const out = (frame: unknown) => process.stdout.write(JSON.stringify(frame) + '\\n');",
			// The bridge answers the transcript read, then pushes the frame modes/goal.ts emits at the limit.
			'const answer = (request) => request.method === "sessions.transcript" ? { leafId: "e1", total: 0, messages: [] } : null;',
			'net.createServer(socket => { socket.setEncoding("utf8"); let buffer = ""; socket.on("data", chunk => { buffer += chunk; for (let i = buffer.indexOf("\\n"); i !== -1; i = buffer.indexOf("\\n")) { const request = JSON.parse(buffer.slice(0, i)); buffer = buffer.slice(i + 1); socket.write(JSON.stringify({ id: request.id, ok: true, result: answer(request) }) + "\\n"); socket.write(JSON.stringify({ event: { type: "goal_time_limit_reached", minutes: 1 } }) + "\\n"); } }); }).listen(process.env.MOMO_BRIDGE, () => out({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }));',
			"createInterface({ input: process.stdin }).on('line', line => {",
			"\tconst command = JSON.parse(line);",
			'\tout({ type: "response", id: command.id, command: command.type, success: true, data: { sessionId: "s1" } });',
			"});",
			'process.stdin.on("end", () => process.exit(0));',
		].join("\n");
		const binaryPath = await writeFakeOmp(tempDir, script);

		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, bridgeDir: tempDir });
		const events: unknown[] = [];
		sidecar.on("events", (batch: unknown[]) => events.push(...batch));
		try {
			const ready = waitForReady(sidecar);
			sidecar.start();
			await ready;
			const client = sidecar.rpcClient;
			if (!client) throw new Error("no rpc client");
			await client.command({ type: "get_transcript" });
			await expect
				.poll(() => events, { timeout: 5_000, interval: 25 })
				.toContainEqual({ type: "goal_time_limit_reached", minutes: 1 });
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("keeps every response behind an agent_end that waits for its entry ids", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-held-"));
		const answered = path.join(tempDir, "transcript-answered");
		const script = [
			'import * as fs from "node:fs";',
			'import { createInterface } from "node:readline";',
			'import * as net from "node:net";',
			"const line = (frame: unknown) => JSON.stringify(frame) + '\\n';",
			"const out = (frame: unknown) => process.stdout.write(line(frame));",
			'const message = { role: "assistant", content: [{ type: "text", text: "done" }], timestamp: 7 };',
			// The entry ids wait for the test's second abort: until then the agent_end stays held.
			"let aborts = 0;",
			"let pendingIds: (() => void) | undefined;",
			"let bridgeSocket;",
			'const reply = (socket, request) => socket.write(JSON.stringify({ id: request.id, ok: true, result: request.method === "sessions.attach_entry_ids" ? { messages: request.params.messages.map(m => ({ ...m, entryId: "e7" })) } : request.method === "sessions.transcript" ? { leafId: "e7", total: 1, messages: [{ ...message, entryId: "e7" }] } : null }) + "\\n");',
			"const answer = (socket, request) => {",
			'\tif (request.method === "sessions.attach_entry_ids") return void (pendingIds = () => reply(socket, request));',
			"\treply(socket, request);",
			`\tif (aborts === 1 && request.method === "sessions.transcript") fs.writeFileSync(${JSON.stringify(answered)}, "");`,
			"};",
			'net.createServer(socket => { bridgeSocket = socket; socket.setEncoding("utf8"); let buffer = ""; socket.on("data", chunk => { buffer += chunk; for (let i = buffer.indexOf("\\n"); i !== -1; i = buffer.indexOf("\\n")) { const request = JSON.parse(buffer.slice(0, i)); buffer = buffer.slice(i + 1); answer(socket, request); } }); }).listen(process.env.MOMO_BRIDGE, () => out({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }));',
			"createInterface({ input: process.stdin }).on('line', input => {",
			"\tconst command = JSON.parse(input);",
			'\tconst response = { type: "response", id: command.id, command: command.type, success: true, data: { sessionId: "s1" } };',
			'\tif (command.type !== "abort") return out(response);',
			"\taborts++;",
			// One write: main reads the run's end and the response behind it together.
			'\tif (aborts === 1) return process.stdout.write(line({ type: "agent_start" }) + line({ type: "message_end", message }) + line({ type: "agent_end", messages: [message] }) + line(response));',
			"\tpendingIds?.();",
			"\tout(response);",
			"});",
			'process.stdin.on("end", () => { bridgeSocket?.destroy(); process.exit(0); });',
		].join("\n");
		const binaryPath = await writeFakeOmp(tempDir, script);

		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, bridgeDir: tempDir });
		const order: string[] = [];
		sidecar.on("events", (events: Array<{ type: string; messages?: Array<{ entryId?: string }> }>) => {
			for (const event of events)
				order.push(event.messages ? `${event.type} ${event.messages[0]?.entryId}` : event.type);
		});
		try {
			const ready = waitForReady(sidecar);
			sidecar.start();
			await ready;
			const client = sidecar.rpcClient;
			if (!client) throw new Error("no rpc client");
			// Connects the bridge and learns the session.
			await client.command({ type: "get_transcript" });
			order.length = 0;

			const held = Promise.withResolvers<void>();
			sidecar.on("frame", (frame: { type: string }) => {
				if (frame.type === "message_end") held.resolve();
			});
			// omp's own response, sent right behind the run's end.
			const first = client.command({ type: "abort" }).then(() => order.push("abort response"));
			await held.promise;
			// One main answers from a bridge snapshot while the end still waits: the bridge has
			// answered it well before the entry ids are released below.
			const transcript = client.command({ type: "get_transcript" }).then(() => order.push("transcript response"));
			await expect
				.poll(() =>
					fs.stat(answered).then(
						() => true,
						() => false,
					),
				)
				.toBe(true);
			const second = client.command({ type: "abort" }).then(() => order.push("second abort response"));
			await Promise.all([first, transcript, second]);

			expect(order.slice(0, 4)).toEqual(["agent_start", "message_end", "agent_end e7", "abort response"]);
			expect(order.indexOf("transcript response")).toBeGreaterThan(order.indexOf("agent_end e7"));
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("commits every message a deferred or compacted agent_end left out, with entry ids, in stream order", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-run-"));
		// Stock's real order for "Use your todo tool …": run 1 (user prompt, todo/bash/todo/bash) ends,
		// a todo reminder continues it as run 2, and only run 2's deferred agent_end reaches the wire.
		const script = [
			'import { createInterface } from "node:readline";',
			'import * as net from "node:net";',
			"const out = (frame: unknown) => process.stdout.write(JSON.stringify(frame) + '\\n');",
			'const call = (timestamp: number, name: string) => ({ role: "assistant", content: [{ type: "toolCall", id: "c" + timestamp, name, arguments: {} }], stopReason: "toolUse", timestamp });',
			'const result = (timestamp: number, name: string) => ({ role: "toolResult", toolCallId: "c" + (timestamp - 1), toolName: name, content: [{ type: "text", text: name }], isError: false, timestamp });',
			'const run1 = [{ role: "user", content: "Use your todo tool", timestamp: 100 }, call(101, "todo"), result(102, "todo"), call(103, "bash"), result(104, "bash"), call(105, "todo"), result(106, "todo"), call(107, "bash"), result(108, "bash"), { role: "assistant", content: [{ type: "text", text: "done" }], stopReason: "stop", timestamp: 109 }];',
			'const run2 = [{ role: "custom", customType: "todo-reminder", content: "finish todos", display: false, timestamp: 110 }, call(111, "todo"), result(112, "todo"), call(113, "todo"), result(114, "todo"), { role: "assistant", content: [{ type: "text", text: "all done" }], stopReason: "stop", timestamp: 115 }];',
			'const deliver = (messages: unknown[]) => { for (const message of messages) { out({ type: "message_start", message }); out({ type: "message_end", message }); } };',
			'const answer = (request) => request.method === "sessions.attach_entry_ids" ? { messages: request.params.messages.map(message => ({ ...message, entryId: "e" + message.timestamp })) } : null;',
			'net.createServer(socket => { socket.setEncoding("utf8"); let buffer = ""; socket.on("data", chunk => { buffer += chunk; for (let i = buffer.indexOf("\\n"); i !== -1; i = buffer.indexOf("\\n")) { const request = JSON.parse(buffer.slice(0, i)); buffer = buffer.slice(i + 1); socket.write(JSON.stringify({ id: request.id, ok: true, result: answer(request) }) + "\\n"); } }); }).listen(process.env.MOMO_BRIDGE, () => out({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }));',
			"createInterface({ input: process.stdin }).on('line', line => {",
			"\tconst command = JSON.parse(line);",
			'\tout({ type: "response", id: command.id, command: command.type, success: true });',
			'\tif (command.type !== "prompt") return;',
			'\tout({ type: "agent_start" });',
			"\tdeliver(run1);",
			'\tout({ type: "agent_start" });',
			"\tdeliver(run2);",
			// Deferred: run 1's agent_end was replaced. Compacted: stock also drops run 2's delivered prefix.
			'\tout(command.message === "compact" ? { type: "agent_end", messages: run2.slice(3), messageCount: run2.length } : { type: "agent_end", messages: run2 });',
			'\tout({ type: "prompt_result", id: command.id, agentInvoked: true });',
			"});",
			'process.stdin.on("end", () => process.exit(0));',
		].join("\n");
		const binaryPath = await writeFakeOmp(tempDir, script);

		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, bridgeDir: tempDir });
		const ends: Array<Array<{ entryId?: string }>> = [];
		sidecar.on("frame", (frame: { type: string; messages?: Array<{ entryId?: string }> }) => {
			if (frame.type === "agent_end") ends.push(frame.messages ?? []);
		});
		const wholeRun = Array.from({ length: 16 }, (_, index) => `e${100 + index}`);
		try {
			const ready = waitForReady(sidecar);
			sidecar.start();
			await ready;
			const client = sidecar.rpcClient;
			if (!client) throw new Error("no rpc client");

			await client.command({ type: "prompt", message: "defer" });
			await expect.poll(() => ends.length).toBe(1);
			expect(ends[0]?.map(message => message.entryId)).toEqual(wholeRun);

			await client.command({ type: "prompt", message: "compact" });
			await expect.poll(() => ends.length).toBe(2);
			expect(ends[1]?.map(message => message.entryId)).toEqual(wholeRun);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("appends the workspace launch profile flags at spawn, denylist-proof", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-profile-"));
		const workspaceCwd = path.join(tempDir, "workspace");
		await fs.mkdir(workspaceCwd, { recursive: true });
		const logPath = path.join(tempDir, "argv.json");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(logPath)}, JSON.stringify(process.argv.slice(2)));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);
		// The app's prefs store, kept in tempDir: never the developer's own prefs.json.
		const prefs = new PrefsStore<Record<string, unknown>>(path.join(tempDir, "prefs", "prefs.json"));
		const sidecar = createSidecar({
			omp: ompAt(binaryPath),
			cwd: workspaceCwd,
			launchFlags: cwd => prefs.launchFlags(cwd),
		});
		try {
			// Written after construction: the profile is read at spawn.
			prefs.set("launchProfiles", {
				[workspaceCwd]: {
					appendSystemPrompt: "GUI injected",
					noRules: true,
					addDirs: ["/data/extra"],
					tools: ["read", "bash"],
					// Smuggled keys that could reach code-controlled flags: the core's
					// profile parse drops them before the mapping.
					"--session": "hijack",
					session: "hijack",
				},
			});

			const ready = waitForReady(sidecar);
			sidecar.start();
			await ready;

			const launch = isolatedOmpArgs(JSON.parse(await fs.readFile(logPath, "utf8")));
			expect(launch).toEqual([
				"--mode",
				"rpc-ui",
				"--append-system-prompt",
				"GUI injected",
				"--no-rules",
				"--add-dir",
				"/data/extra",
				"--tools",
				"read,bash",
			]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("adoptCwd re-roots the reported cwd and plain restarts spawn there", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-adopt-"));
		// realpath: the spawned process's process.cwd() resolves /var symlinks.
		const adoptedCwd = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-adopted-")));
		const logPath = path.join(tempDir, "spawn.json");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.writeFile(${JSON.stringify(logPath)}, JSON.stringify({ argv: process.argv.slice(2), cwd: process.cwd() }));\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);

		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir });
		try {
			// Same-cwd adoption is a no-op; a new cwd moves the reported cwd.
			expect(sidecar.adoptCwd(tempDir)).toBe(false);
			expect(sidecar.adoptCwd(adoptedCwd)).toBe(true);
			expect(sidecar.cwd).toBe(adoptedCwd);

			// A plain restart (crash recovery, manual session resume) respawns in
			// the ADOPTED cwd — the session's workspace, not the stale spawn cwd.
			const ready = waitForReady(sidecar);
			sidecar.restart();
			await ready;

			const spawn = JSON.parse(await fs.readFile(logPath, "utf8")) as { cwd: string };
			expect(spawn.cwd).toBe(adoptedCwd);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
			await fs.rm(adoptedCwd, RM_TEMP);
		}
	});

	it("keeps a boot-crashing sidecar in the restart loop instead of a false ready", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-boot-crash-"));
		// Advertises protocol v2 and never answers `negotiate_protocol`, then dies:
		// teardown rejects the pending negotiation on a generation that is already
		// gone, which is what used to report "ready" and zero the restart counter.
		const binaryPath = await writeFakeOmp(
			tempDir,
			`process.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 2, supportedProtocolVersions: [2], maxFrameBytes: 1048576, maxReassembledFrameBytes: 67108864 }) + "\\n");\nsetTimeout(() => process.exit(3), 120);\n`,
		);

		const statuses: SidecarStatusPayload[] = [];
		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir });
		sidecar.on("status", payload => statuses.push(payload));
		try {
			sidecar.start();
			await expect
				.poll(() => statuses.some(payload => payload.status === "restarting"), { timeout: 9_000, interval: 50 })
				.toBe(true);
			// The rejected negotiation settles as a microtask after the status push.
			await delay(20);

			expect(statuses.at(-1)).toMatchObject({
				status: "restarting",
				restart: { attempt: 1, maxAttempts: 3 },
			});
			expect(statuses.filter(payload => payload.status === "ready")).toEqual([]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	}, 15_000);

	it("drops a spawn whose env resolution was superseded by a restart", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-superseded-"));
		const pidPath = path.join(tempDir, "pids.txt");
		const binaryPath = await writeFakeOmp(
			tempDir,
			`import * as fs from "node:fs/promises";\nawait fs.appendFile(${JSON.stringify(pidPath)}, String(process.pid) + "\\n");\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\n${ANSWERS_COMMANDS}\n`,
		);

		const sidecar = createSidecar({
			omp: ompAt(binaryPath),
			cwd: tempDir,
			proxyEnv: async () => {
				await delay(200);
				return {};
			},
		});
		const readPids = async (): Promise<string[]> => {
			try {
				return (await fs.readFile(pidPath, "utf8")).trim().split("\n").filter(Boolean);
			} catch {
				return [];
			}
		};
		try {
			sidecar.start();
			// Inside the first env window: restart() has no child to kill yet, so
			// without the guard both pending resolutions would spawn.
			await delay(50);
			sidecar.restart();
			await expect.poll(readPids, { timeout: 9_000, interval: 50 }).toHaveLength(1);
			// Both resolutions are 50ms apart, so a superseded spawn that was going
			// to happen has long since written its pid by now.
			await delay(1_000);
			expect(await readPids()).toHaveLength(1);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	}, 15_000);

	it("waits for omp (missing or too old) instead of spawning, keeping the reason", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-noomp-"));
		const statuses: SidecarStatusPayload[] = [];
		const error = "omp 18.0.0 is too old; this GUI needs omp 18.6.0 or newer. Run `omp update`, then relaunch.";
		const sidecar = createSidecar({ omp: async () => ({ ok: false, error }), cwd: tempDir });
		sidecar.on("status", payload => statuses.push(payload));
		try {
			sidecar.start();
			await expect.poll(() => statuses.at(-1)?.status).toBe("waiting");
			expect(statuses.map(payload => payload.status)).toEqual(["starting", "waiting"]);
			expect(statuses.at(-1)?.message).toBe(error);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("resumes on the default model when the saved session model cannot be restored at boot", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-model-"));
		const logPath = path.join(tempDir, "argv.json");
		const sessionPath = path.join(tempDir, "session.jsonl");
		const binaryPath = await writeFakeOmp(
			tempDir,
			[
				'import * as fs from "node:fs/promises";',
				"const argv = process.argv.slice(2);",
				'if (!argv.includes("--model")) {',
				'\tprocess.stderr.write("error: Could not restore model gone/model-x\\n      at createAgentSession (omp)\\n");',
				"\tprocess.exit(1);",
				"}",
				`await fs.writeFile(${JSON.stringify(logPath)}, JSON.stringify(argv));`,
				'process.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");',
				ANSWERS_COMMANDS,
			].join("\n"),
		);
		await fs.writeFile(sessionPath, "");

		const reportFailure = vi.fn();
		const statuses: SidecarStatusPayload[] = [];
		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, reportFailure });
		sidecar.on("status", payload => statuses.push(payload));
		try {
			const firstReady = waitForReady(sidecar);
			sidecar.start();
			await firstReady;

			const restarted = waitForReady(sidecar);
			sidecar.restart(undefined, sessionPath);
			await restarted;

			const launch = isolatedOmpArgs(JSON.parse(await fs.readFile(logPath, "utf8")));
			expect(launch).toEqual(["--mode", "rpc-ui", "--session", sessionPath, "--model", "@default"]);
			const ready = statuses.filter(payload => payload.status === "ready");
			expect(ready.at(-1)?.modelFallback).toBe("gone/model-x");
			// A recoverable boot failure is not a crash: no restart backoff, no crash report.
			expect(statuses.some(payload => payload.status === "restarting")).toBe(false);
			expect(reportFailure).not.toHaveBeenCalled();
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	});

	it("falls back to the crash loop when the default-model respawn fails the same way", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-model-loop-"));
		const binaryPath = await writeFakeOmp(
			tempDir,
			`process.stderr.write("error: Could not restore model gone/model-x\\n");\nprocess.exit(1);\n`,
		);

		const statuses: SidecarStatusPayload[] = [];
		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir });
		sidecar.on("status", payload => statuses.push(payload));
		try {
			sidecar.start();
			await expect
				.poll(() => statuses.some(payload => payload.status === "restarting"), { timeout: 9_000, interval: 50 })
				.toBe(true);
			expect(statuses.find(payload => payload.status === "restarting")?.message).toContain(
				"Could not restore model gone/model-x",
			);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	}, 15_000);

	// Red/yellow, as stock prints them when color is forced (CI): the parser must see through ANSI codes.
	it.each([
		[
			"18.6",
			"\\x1b[31mNo models available. Use /login or set an API key environment variable. Then use /model to select a model.\\x1b[39m\\n",
		],
		[
			"18.7",
			"\\x1b[31mNo default model selected. Use /login, set an API key environment variable, or select a local model with /model or --model.\\x1b[39m\\n\\x1b[33m\\nSet an API key environment variable:\\x1b[39m\\n  ANTHROPIC_API_KEY, OPENAI_API_KEY, GEMINI_API_KEY, etc.\\n",
		],
	])(
		"boots on a catalog model when omp %s has no usable model, then drops it once ready",
		async (_version, stderr) => {
			const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-no-model-"));
			const logPath = path.join(tempDir, "argv.jsonl");
			const binaryPath = await writeFakeOmp(
				tempDir,
				[
					'import * as fs from "node:fs/promises";',
					"const argv = process.argv.slice(2);",
					`await fs.appendFile(${JSON.stringify(logPath)}, JSON.stringify(argv) + "\\n");`,
					'if (!argv.includes("--model")) {',
					`\tprocess.stderr.write("${stderr}");`,
					"\tprocess.exit(1);",
					"}",
					'process.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");',
					ANSWERS_COMMANDS,
				].join("\n"),
			);

			const reportFailure = vi.fn();
			const bootModel = vi.fn(async () => "catalog/model-a");
			const statuses: SidecarStatusPayload[] = [];
			const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, reportFailure, bootModel });
			sidecar.on("status", payload => statuses.push(payload));
			const launches = async () =>
				(await fs.readFile(logPath, "utf8"))
					.split("\n")
					.filter(Boolean)
					.map(line => isolatedOmpArgs(JSON.parse(line)));
			try {
				const ready = waitForReady(sidecar);
				sidecar.start();
				await ready;
				expect(await launches()).toEqual([
					["--mode", "rpc-ui"],
					["--mode", "rpc-ui", "--model", "catalog/model-a"],
				]);
				expect(bootModel).toHaveBeenCalledTimes(1);
				// A recoverable boot failure is not a crash: no restart backoff, no crash report.
				expect(statuses.some(payload => payload.status === "restarting")).toBe(false);
				expect(reportFailure).not.toHaveBeenCalled();

				// Once booted, a restart (e.g. after the user connects a provider) asks
				// omp for its own default model again instead of pinning the placeholder.
				sidecar.restart();
				await expect
					.poll(async () => (await launches())[2], { timeout: 5_000, interval: 25 })
					.toEqual(["--mode", "rpc-ui"]);
			} finally {
				sidecar.dispose();
				await fs.rm(tempDir, RM_TEMP);
			}
		},
	);

	// Windows CI: the fake's grandchild never got its write out after the fake
	// exited (the respawn loop never saw it), so the late-stderr setup only holds on POSIX.
	it.skipIf(process.platform === "win32")(
		"diagnoses a boot failure whose stderr lands after the process exited",
		async () => {
			const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-late-stderr-"));
			const binaryPath = await writeFakeOmp(
				tempDir,
				[
					'if (process.argv.includes("--model")) {',
					'\tprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");',
					`\t${ANSWERS_COMMANDS}`,
					"} else {",
					"\t// A grandchild holding stderr (as under a cmd.exe shim) writes after this process exits;",
					"\t// the real delay is the point: the write must land after `exit`.",
					'\tBun.spawn(["bun", "-e", \'await Bun.sleep(300); process.stderr.write("No models available.\\\\n")\'], {',
					'\t\tstdio: ["ignore", "ignore", "inherit"],',
					"\t}).unref();",
					"\tprocess.exit(1);",
					"}",
				].join("\n"),
			);

			const bootModel = vi.fn(async () => "catalog/model-a");
			const statuses: SidecarStatusPayload[] = [];
			const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, bootModel });
			sidecar.on("status", payload => statuses.push(payload));
			try {
				const ready = waitForReady(sidecar);
				sidecar.start();
				await ready;
				expect(bootModel).toHaveBeenCalledTimes(1);
				expect(statuses.some(payload => payload.status === "restarting")).toBe(false);
			} finally {
				sidecar.dispose();
				await fs.rm(tempDir, RM_TEMP);
			}
		},
		15_000,
	);

	it("falls back to the crash loop when the catalog-model respawn has no model either", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-no-model-loop-"));
		const binaryPath = await writeFakeOmp(
			tempDir,
			`process.stderr.write("No models available.\\n");\nprocess.exit(1);\n`,
		);

		const bootModel = vi.fn(async () => "catalog/model-a");
		const statuses: SidecarStatusPayload[] = [];
		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, bootModel });
		sidecar.on("status", payload => statuses.push(payload));
		try {
			sidecar.start();
			await expect
				.poll(() => statuses.some(payload => payload.status === "restarting"), { timeout: 9_000, interval: 50 })
				.toBe(true);
			expect(bootModel).toHaveBeenCalledTimes(1);
			expect(statuses.find(payload => payload.status === "restarting")?.message).toContain("No models available");
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	}, 15_000);

	it("carries the crashed spawn's stderr into the restart reason and the crash report", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-stderr-"));
		const binaryPath = await writeFakeOmp(
			tempDir,
			`process.stderr.write("dyld: Library not loaded: pi_natives\\n  Referenced by: omp\\n");\nsetTimeout(() => process.exit(4), 120);\n`,
		);

		const reportFailure = vi.fn();
		const statuses: SidecarStatusPayload[] = [];
		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, reportFailure });
		sidecar.on("status", payload => statuses.push(payload));
		try {
			sidecar.start();
			await expect
				.poll(() => statuses.some(payload => payload.status === "restarting"), { timeout: 9_000, interval: 50 })
				.toBe(true);

			const reason = statuses[statuses.length - 1].message ?? "";
			expect(reason).toContain("Exit code 4");
			expect(reason).toContain("dyld: Library not loaded: pi_natives");
			// Stack-ish continuation lines stay out of the one-line reason.
			expect(reason).not.toContain("Referenced by");

			const report = reportFailure.mock.calls[0]?.[0] as SidecarFailureReport;
			expect(report).toMatchObject({ attempt: 1, maxAttempts: 3, cwd: tempDir });
			expect(report.stderr).toEqual(["dyld: Library not loaded: pi_natives", "  Referenced by: omp"]);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
		}
	}, 15_000);

	// POSIX only: the fake child closes fd 0 to break the pipe, which the Windows
	// .cmd shim and named-pipe semantics don't reproduce. The stdin error handler
	// under test is platform-independent.
	it.skipIf(process.platform === "win32")(
		"survives writes to a child that stopped reading stdin (EPIPE)",
		async () => {
			const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-epipe-"));
			const binaryPath = await writeFakeOmp(
				tempDir,
				`import * as fs from "node:fs";\nprocess.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");\nfs.closeSync(0);\nsetInterval(() => {}, 1000);\n`,
			);
			const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir });
			const uncaught: unknown[] = [];
			const onUncaught = (error: unknown) => uncaught.push(error);
			process.on("uncaughtException", onUncaught);
			try {
				// The pipe is broken before omp answers anything: it never reads `ready`, only spawns.
				const spawned = Promise.withResolvers<void>();
				sidecar.once("spawned", () => spawned.resolve());
				sidecar.start();
				await spawned.promise;
				await delay(200);
				// Every write after the read end closed fails on the stream, not the call.
				for (let index = 0; index < 50; index++)
					sidecar.sendSideChannel({ type: "extension_ui_response", id: `${index}` });
				await delay(200);
				expect(uncaught).toEqual([]);
			} finally {
				process.off("uncaughtException", onUncaught);
				sidecar.dispose();
				await fs.rm(tempDir, RM_TEMP);
			}
		},
	);

	it("holds a fresh tab at starting until its start gate settles, then restarts fresh in the gate's cwd", async () => {
		const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-gate-"));
		const gatedCwd = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-gated-")));
		const logPath = path.join(tempDir, "spawns.jsonl");
		// Listens on the bridge address like the real extension, then reports ready.
		const binaryPath = await writeFakeOmp(
			tempDir,
			[
				`import * as fs from "node:fs";`,
				`import * as net from "node:net";`,
				`fs.appendFileSync(${JSON.stringify(logPath)}, JSON.stringify({ argv: process.argv.slice(2), cwd: process.cwd() }) + "\\n");`,
				`const server = net.createServer(() => {});`,
				`server.listen(process.env.MOMO_BRIDGE, () => process.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n"));`,
				`server.unref();`,
				ANSWERS_COMMANDS,
			].join("\n"),
		);
		const gate = Promise.withResolvers<string | null>();
		// Resolved by the gate itself: the first spawn is a real child (cold exec of a
		// just-written script, then the bridge connect), so no fixed window fits it.
		const gateCalled = Promise.withResolvers<{ connected: boolean; cwd: string }>();
		const gateCalls: string[] = [];
		const statuses: SidecarStatus[] = [];
		const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, fresh: true, bridgeDir: tempDir });
		sidecar.on("status", ({ status }: SidecarStatusPayload) => statuses.push(status));
		sidecar.setStartGate(async (bridge, cwd) => {
			gateCalls.push(cwd);
			gateCalled.resolve({ connected: bridge.connected, cwd });
			return gate.promise;
		});
		try {
			sidecar.start();
			expect(await gateCalled.promise).toEqual({ connected: true, cwd: tempDir });
			await delay(100);
			expect(statuses).not.toContain("ready");

			const ready = waitForReady(sidecar);
			gate.resolve(gatedCwd);
			await ready;
			expect(sidecar.cwd).toBe(gatedCwd);
			const spawns = (await fs.readFile(logPath, "utf8"))
				.trim()
				.split("\n")
				.map(line => JSON.parse(line) as { argv: string[]; cwd: string });
			expect(spawns).toHaveLength(2);
			expect(spawns[1]?.cwd).toBe(gatedCwd);
			// Still a fresh session there: no autoResume of an older one.
			expect(spawns[1]?.argv).toContain(path.join(tempDir, "fresh-launch.yml"));
			// One-shot: a later restart reports ready without asking again.
			const again = waitForReady(sidecar);
			sidecar.restart();
			await again;
			expect(gateCalls).toHaveLength(1);
		} finally {
			sidecar.dispose();
			await fs.rm(tempDir, RM_TEMP);
			await fs.rm(gatedCwd, RM_TEMP);
		}
	}, 15_000);

	describe("dispose with a grace period (stock omp emits session_shutdown only when stdin ends)", () => {
		/**
		 * A fake omp that logs `stdin-end` and `sigterm` lines and records its pid; `exitOnEnd` is whether closing stdin
		 * ends it. Windows has no signals (a stop is a tree kill that runs no handler), so there the proof of a stop is the
		 * pid being gone.
		 */
		async function gracefulOmp(exitOnEnd: boolean) {
			const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-grace-"));
			const logPath = path.join(tempDir, "signals.log");
			const pidPath = path.join(tempDir, "pid");
			const binaryPath = await writeFakeOmp(
				tempDir,
				[
					'import * as fs from "node:fs";',
					`fs.writeFileSync(${JSON.stringify(pidPath)}, String(process.pid));`,
					`process.on("SIGTERM", () => { fs.appendFileSync(${JSON.stringify(logPath)}, "sigterm\\n"); process.exit(0); });`,
					`process.stdin.on("end", () => { fs.appendFileSync(${JSON.stringify(logPath)}, "stdin-end\\n"); if (${exitOnEnd}) process.exit(0); });`,
					'process.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");',
					ANSWERS_COMMANDS,
					"setInterval(() => {}, 1000);",
				].join("\n"),
			);
			const read = () =>
				fs.readFile(logPath, "utf8").then(
					text => text.split("\n").filter(Boolean),
					() => [] as string[],
				);
			const pid = async () => Number(await fs.readFile(pidPath, "utf8"));
			const running = async () => {
				try {
					process.kill(await pid(), 0);
					return true;
				} catch {
					return false;
				}
			};
			/** The omp was stopped: its SIGTERM handler ran (POSIX), or the process is gone (Windows). */
			const stopped = async (before: string[]) =>
				process.platform === "win32"
					? expect(await running()).toBe(false)
					: expect(await read()).toEqual([...before, "sigterm"]);
			return { tempDir, binaryPath, read, stopped, running };
		}

		it("closes stdin first and sends no SIGTERM to an omp that shuts down by itself", async () => {
			const { tempDir, binaryPath, read } = await gracefulOmp(true);
			const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, gracefulStopMs: () => 60_000 });
			try {
				const ready = waitForReady(sidecar);
				sidecar.start();
				await ready;
				sidecar.dispose();
				await vi.waitFor(async () => expect(await read()).toEqual(["stdin-end"]));
				// It exited on its own, which cleared the 60 s escalation timer: nothing keeps the test process alive.
				expect(await read()).toEqual(["stdin-end"]);
			} finally {
				await fs.rm(tempDir, RM_TEMP);
			}
		});

		it("stops an omp that ignores the closed stdin only after the grace period", async () => {
			const { tempDir, binaryPath, read, stopped } = await gracefulOmp(false);
			// A real, short grace period: the escalation is a timer in front of a real child's stop.
			const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, gracefulStopMs: () => 400 });
			try {
				const ready = waitForReady(sidecar);
				sidecar.start();
				await ready;
				const disposedAt = Date.now();
				sidecar.dispose();
				await vi.waitFor(async () => expect(await read()).toContain("stdin-end"));
				await vi.waitFor(async () => stopped(["stdin-end"]), { timeout: 10_000 });
				expect(Date.now() - disposedAt).toBeGreaterThanOrEqual(350);
			} finally {
				await fs.rm(tempDir, RM_TEMP);
			}
		});

		it.skipIf(process.platform === "win32")(
			"stops the omp at once when the grace period is 0 or absent",
			async () => {
				for (const options of [{ gracefulStopMs: () => 0 }, {}]) {
					const { tempDir, binaryPath, stopped } = await gracefulOmp(false);
					const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, ...options });
					try {
						const ready = waitForReady(sidecar);
						sidecar.start();
						await ready;
						sidecar.dispose();
						await vi.waitFor(async () => stopped([]), { timeout: 10_000 });
					} finally {
						await fs.rm(tempDir, RM_TEMP);
					}
				}
			},
		);

		// A tree kill runs no handler, so the omp would journal no exit and a relaunch could not date the stop (a
		// subagent cut by a restart was revived hours later). Its stdin ends first, as SIGTERM's handler would dispose it.
		it.skipIf(process.platform !== "win32")(
			"ends the omp's stdin first on Windows and kills its tree only once the stop grace has run out",
			async () => {
				for (const options of [{ gracefulStopMs: () => 0 }, {}]) {
					const { tempDir, binaryPath, read, stopped, running } = await gracefulOmp(false);
					const sidecar = createSidecar({
						omp: ompAt(binaryPath),
						cwd: tempDir,
						...options,
						// The grace runs in the core, on its own clock: a short one the test waits out for real.
						tuning: { stopGraceMs: STOP_GRACE_MS },
					});
					try {
						const ready = waitForReady(sidecar);
						sidecar.start();
						await ready;
						sidecar.dispose();
						await vi.waitFor(async () => expect(await read()).toEqual(["stdin-end"]), { timeout: 10_000 });
						// A negative check, so it waits (no event says nothing happened): a quarter of the grace, the shortest
						// time that is still inside it however loaded the machine.
						await delay(STOP_GRACE_MS / 4);
						expect(await running()).toBe(true);
						await vi.waitFor(async () => stopped(["stdin-end"]), { timeout: 10_000 });
					} finally {
						await fs.rm(tempDir, RM_TEMP);
					}
				}
			},
		);

		it.skipIf(process.platform !== "win32")(
			"still stops the omp when taskkill fails, as it does while WMI, which it walks the process tree through, is down",
			async () => {
				const { tempDir, binaryPath, stopped } = await gracefulOmp(true);
				const fakeBin = await fs.mkdtemp(path.join(os.tmpdir(), "momo-taskkill-"));
				// ping.exe under taskkill's name: `/pid` is a bad option, so it exits 1 and kills nothing.
				await fs.copyFile(
					path.join(process.env.SystemRoot ?? "C:\\Windows", "System32", "ping.exe"),
					path.join(fakeBin, "taskkill.exe"),
				);
				const realPath = process.env.PATH;
				process.env.PATH = `${fakeBin}${path.delimiter}${realPath}`;
				const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir });
				try {
					const ready = waitForReady(sidecar);
					sidecar.start();
					await ready;
					sidecar.dispose();
					await vi.waitFor(async () => stopped([]), { timeout: 10_000 });
				} finally {
					process.env.PATH = realPath;
					await fs.rm(fakeBin, RM_TEMP);
					await fs.rm(tempDir, RM_TEMP);
				}
			},
		);

		it.skipIf(process.platform !== "win32")(
			"reports the omp exited only once the omp itself is gone, not its shim, when taskkill fails",
			async () => {
				const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-late-"));
				const pidPath = path.join(tempDir, "pid");
				const binaryPath = await writeFakeOmp(
					tempDir,
					[
						'import * as fs from "node:fs";',
						`fs.writeFileSync(${JSON.stringify(pidPath)}, String(process.pid));`,
						// The graceful shutdown of a real omp: it still writes its session file after stdin ended.
						'process.stdin.on("end", () => setTimeout(() => process.exit(0), 1500));',
						'process.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");',
						ANSWERS_COMMANDS,
						"setInterval(() => {}, 1000);",
					].join("\n"),
				);
				const fakeBin = await fs.mkdtemp(path.join(os.tmpdir(), "momo-taskkill-"));
				await fs.copyFile(
					path.join(process.env.SystemRoot ?? "C:\\Windows", "System32", "ping.exe"),
					path.join(fakeBin, "taskkill.exe"),
				);
				const realPath = process.env.PATH;
				process.env.PATH = `${fakeBin}${path.delimiter}${realPath}`;
				const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir });
				try {
					const ready = waitForReady(sidecar);
					sidecar.start();
					await ready;
					const pid = Number(await fs.readFile(pidPath, "utf8"));
					const exited = sidecar.whenExited();
					sidecar.dispose();
					await exited;
					expect(await ompRuns(pid, Date.now())).toBe(false);
				} finally {
					process.env.PATH = realPath;
					await fs.rm(fakeBin, RM_TEMP);
					await fs.rm(tempDir, RM_TEMP);
				}
			},
		);
	});

	describe("one stop, one start at a time (8 Nov 2026: stuck omps outlived the app and stalled every new one)", () => {
		type OnTerm = "exit" | "exit-late" | "ignore";
		/**
		 * A fake omp that logs `spawn <pid> <ms>` and `exit <pid> <ms>` lines, takes SIGTERM as `onTerm` says, and answers
		 * commands: always, never (`silent`), or once `gate` exists (each command waits for it, and a `fixture_held`
		 * frame names it first).
		 */
		async function loggedOmp(options: { onTerm: OnTerm; answers: "always" | "never" | { gate: string } }) {
			const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-life-"));
			const logPath = path.join(tempDir, "life.log");
			const config = JSON.stringify({ logPath, ...options });
			const binaryPath = await writeFakeOmp(
				tempDir,
				[
					'import * as fs from "node:fs";',
					'import { createInterface } from "node:readline";',
					`const config = ${config};`,
					'const log = (word: string) => fs.appendFileSync(config.logPath, word + " " + process.pid + " " + Date.now() + "\\n");',
					'log("spawn");',
					"const onTerm = () => {",
					'\tif (config.onTerm === "ignore") return log("sigterm");',
					'\tsetTimeout(() => { log("exit"); process.exit(0); }, config.onTerm === "exit-late" ? 300 : 0);',
					"};",
					'process.on("SIGTERM", onTerm);',
					"// Stock disposes its session and exits when its stdin ends (a stop on Windows, which has no signals).",
					'if (config.onTerm !== "ignore") process.stdin.on("end", onTerm);',
					'process.stdout.write(JSON.stringify({ type: "ready", protocolVersion: 1, supportedProtocolVersions: [1] }) + "\\n");',
					"createInterface({ input: process.stdin }).on('line', line => {",
					"\tconst command = JSON.parse(line);",
					'\tconst answer = () => process.stdout.write(JSON.stringify({ type: "response", id: command.id, command: command.type, success: true, data: {} }) + "\\n");',
					'\tif (config.answers === "never") return;',
					'\tif (config.answers === "always") return answer();',
					'\tprocess.stdout.write(JSON.stringify({ type: "fixture_held", command: command.type }) + "\\n");',
					"\tconst wait = setInterval(() => { if (fs.existsSync(config.answers.gate)) { clearInterval(wait); answer(); } }, 20);",
					"});",
					"setInterval(() => {}, 1000);",
				].join("\n"),
			);
			const lines = async () =>
				(await fs.readFile(logPath, "utf8").catch(() => ""))
					.split("\n")
					.filter(Boolean)
					.map(line => {
						const [word, pid, at] = line.split(" ");
						return { word, pid: Number(pid), at: Number(at) };
					});
			return { tempDir, binaryPath, lines };
		}

		/** Resolves once the gated fake omp of `sidecar` says it holds `command`, which is after it printed `ready`. */
		function holds(sidecar: SidecarManager, command: string): Promise<void> {
			const held = Promise.withResolvers<void>();
			const onFrame = (frame: { type?: unknown; command?: unknown }) => {
				if (frame.type !== "fixture_held" || frame.command !== command) return;
				sidecar.off("frame", onFrame);
				held.resolve();
			};
			sidecar.on("frame", onFrame);
			return held.promise;
		}

		/** Resolves at the first status of `sidecar` that `matches`. */
		function statusThat(sidecar: SidecarManager, matches: (payload: SidecarStatusPayload) => boolean): Promise<void> {
			const seen = Promise.withResolvers<void>();
			const onStatus = (payload: SidecarStatusPayload) => {
				if (!matches(payload)) return;
				sidecar.off("status", onStatus);
				seen.resolve();
			};
			sidecar.on("status", onStatus);
			return seen.promise;
		}

		const alive = (pid: number) => {
			try {
				process.kill(pid, 0);
				return true;
			} catch {
				return false;
			}
		};

		// POSIX: SIGTERM is the polite stop. A Bun omp whose main thread is blocked runs its handler only once the thread
		// frees, and a stopped one (`kill -STOP`, how the smoke stands in for a stuck omp) never does.
		it.skipIf(process.platform === "win32")(
			"kills an omp that ignores SIGTERM, or is stopped, once the stop's bound ran out, and reports its exit only then",
			async () => {
				for (const stuck of ["ignores SIGTERM", "stopped"] as const) {
					const { tempDir, binaryPath, lines } = await loggedOmp({ onTerm: "ignore", answers: "always" });
					const sidecar = createSidecar({
						omp: ompAt(binaryPath),
						cwd: tempDir,
						tuning: { stopGraceMs: STOP_GRACE_MS },
					});
					try {
						const ready = waitForReady(sidecar);
						sidecar.start();
						await ready;
						const pid = sidecar.pid ?? 0;
						if (stuck === "stopped") process.kill(pid, "SIGSTOP");
						let exited = false;
						const exit = sidecar.whenExited().then(() => {
							exited = true;
						});
						sidecar.dispose();
						if (stuck === "ignores SIGTERM")
							await vi.waitFor(async () => expect((await lines()).map(line => line.word)).toContain("sigterm"));
						// The grace runs in the core, on a clock that cannot be moved: well inside it nothing was killed yet.
						// A negative check, so it waits (no event says nothing happened): a quarter of the grace, the shortest
						// time that is still inside it however loaded the machine.
						await delay(STOP_GRACE_MS / 4);
						expect([alive(pid), exited]).toEqual([true, false]);
						await exit;
						expect(alive(pid)).toBe(false);
					} finally {
						await fs.rm(tempDir, RM_TEMP);
					}
				}
			},
			20_000,
		);

		it("starts a replacement only once its predecessor has exited", async () => {
			const { tempDir, binaryPath, lines } = await loggedOmp({ onTerm: "exit-late", answers: "always" });
			const sidecar = createSidecar({ omp: ompAt(binaryPath), cwd: tempDir });
			try {
				const ready = waitForReady(sidecar);
				sidecar.start();
				await ready;
				const again = waitForReady(sidecar);
				sidecar.restart();
				await again;
				const log = await lines();
				const [first, second] = log.filter(line => line.word === "spawn");
				const firstExit = log.find(line => line.word === "exit" && line.pid === first?.pid);
				expect(firstExit).toBeDefined();
				expect(second?.at).toBeGreaterThanOrEqual(firstExit?.at ?? Number.POSITIVE_INFINITY);
			} finally {
				sidecar.dispose();
				await sidecar.whenExited();
				await fs.rm(tempDir, RM_TEMP);
			}
		}, 15_000);

		it("never has more omps starting at once than the start queue allows", async () => {
			const gate = path.join(os.tmpdir(), `momo-sidecar-gate-${process.pid}-${Date.now()}`);
			const { tempDir, binaryPath, lines } = await loggedOmp({ onTerm: "exit", answers: { gate } });
			const queue = { startsAtOnce: 2, startSlotCapMs: 60_000 };
			const tabs = [0, 1, 2, 3].map(() =>
				createSidecar({ omp: ompAt(binaryPath), cwd: tempDir, startQueue: queue }),
			);
			let starting = 0;
			let most = 0;
			for (const tab of tabs) {
				tab.on("spawned", () => {
					starting++;
					most = Math.max(most, starting);
				});
				tab.on("status", ({ status }: SidecarStatusPayload) => {
					if (status === "ready") starting--;
				});
			}
			try {
				const ready = Promise.all(tabs.map(tab => waitForReady(tab)));
				const twoUp = Promise.withResolvers<void>();
				let up = 0;
				for (const tab of tabs) {
					void holds(tab, "get_state").then(() => {
						if (++up === 2) twoUp.resolve();
					});
				}
				for (const tab of tabs) tab.start();
				// Two omps are up and waiting for their first answer: the other two have not been started.
				await twoUp.promise;
				expect((await lines()).filter(line => line.word === "spawn")).toHaveLength(2);
				expect(most).toBe(2);
				await fs.writeFile(gate, "");
				await ready;
				expect((await lines()).filter(line => line.word === "spawn")).toHaveLength(4);
				expect(most).toBe(2);
			} finally {
				for (const tab of tabs) tab.dispose();
				await Promise.all(tabs.map(tab => tab.whenExited()));
				await fs.rm(gate, { force: true });
				await fs.rm(tempDir, RM_TEMP);
			}
		}, 20_000);

		it("waits for an omp slow to answer, however long: never stopped, never error, its start place goes to the next tab", async () => {
			const gate = path.join(os.tmpdir(), `momo-sidecar-slow-${process.pid}-${Date.now()}`);
			const slow = await loggedOmp({ onTerm: "exit", answers: { gate } });
			const quick = await loggedOmp({ onTerm: "exit", answers: "always" });
			// One start at a time, with no cap of the queue's own: only the slow bound lets the second tab start.
			const queue = { startsAtOnce: 1, startSlotCapMs: 60_000 };
			const late = createSidecar({
				omp: ompAt(slow.binaryPath),
				cwd: slow.tempDir,
				startQueue: queue,
				startSlowMs: 1_000,
			});
			const next = createSidecar({ omp: ompAt(quick.binaryPath), cwd: quick.tempDir, startQueue: queue });
			const statuses: SidecarStatusPayload[] = [];
			late.on("status", (payload: SidecarStatusPayload) => statuses.push(payload));
			try {
				const lateHeld = holds(late, "get_state");
				const lateSlow = statusThat(late, payload => payload.slow === true);
				const nextQueued = statusThat(next, payload => payload.queued === true);
				const nextReady = waitForReady(next);
				// The slow bound runs in the core, on a clock that cannot be moved: the second tab waits for it (1 s).
				late.start();
				await lateHeld;
				next.start();
				await nextQueued;
				expect(next.statusPayload).toMatchObject({ status: "starting", queued: true });
				await nextReady;
				await lateSlow;
				// The second tab is up and the first omp still runs, waited for: one spawn, its tab slow.
				expect((await slow.lines()).map(line => line.word)).toEqual(["spawn"]);
				expect(late.statusPayload).toMatchObject({ status: "starting", slow: true });
				const lateReady = waitForReady(late);
				await fs.writeFile(gate, "");
				await lateReady;
				expect((await slow.lines()).map(line => line.word)).toEqual(["spawn"]);
				expect(statuses.map(payload => payload.status)).toEqual(["starting", "starting", "ready"]);
				expect(late.statusPayload).not.toHaveProperty("slow");
			} finally {
				late.dispose();
				next.dispose();
				await Promise.all([late.whenExited(), next.whenExited()]);
				await fs.rm(gate, { force: true });
				await fs.rm(slow.tempDir, RM_TEMP);
				await fs.rm(quick.tempDir, RM_TEMP);
			}
		}, 20_000);

		it("a slow start with nothing on stderr shows the omp's own log, and its log line says it printed ready and holds get_state", async () => {
			const gate = path.join(os.tmpdir(), `momo-sidecar-slowlog-${process.pid}-${Date.now()}`);
			const slow = await loggedOmp({ onTerm: "exit", answers: { gate } });
			const logLine = "14:15:30 warn model discovery failed for provider provider=llama.cpp";
			const asked: number[] = [];
			const reports: SlowStartReport[] = [];
			const sidecar = createSidecar({
				omp: ompAt(slow.binaryPath),
				cwd: slow.tempDir,
				startSlowMs: 3_000,
				readOmpLog: async pid => {
					asked.push(pid);
					return [logLine];
				},
				reportSlowStart: report => reports.push(report),
			});
			try {
				const held = holds(sidecar, "get_state");
				const slowShown = statusThat(sidecar, payload => payload.slow === true);
				// The slow bound runs in the core, on a clock that cannot be moved: it is long enough for the omp to have
				// printed ready and to hold get_state by then.
				sidecar.start();
				await held;
				expect(asked).toEqual([]);
				await slowShown;
				// The spawned process's pid: on Windows the fake runs behind a `.cmd` shell, so it is not the fake's own.
				expect(asked).toEqual([sidecar.pid]);
				await slowShown;
				expect(sidecar.statusPayload.message).toBe(logLine);
				expect(reports).toEqual([
					{
						waitedMs: 3_000,
						stderr: [],
						ompLog: [logLine],
						ready: true,
						unanswered: ["get_state"],
						cwd: slow.tempDir,
					},
				]);
				const ready = waitForReady(sidecar);
				await fs.writeFile(gate, "");
				await ready;
			} finally {
				sidecar.dispose();
				await sidecar.whenExited();
				await fs.rm(gate, { force: true });
				await fs.rm(slow.tempDir, RM_TEMP);
			}
		}, 20_000);

		it("says a start waits for its place in the start queue, then starts it", async () => {
			const gate = path.join(os.tmpdir(), `momo-sidecar-queued-${process.pid}-${Date.now()}`);
			const held = await loggedOmp({ onTerm: "exit", answers: { gate } });
			const quick = await loggedOmp({ onTerm: "exit", answers: "always" });
			const queue = { startsAtOnce: 1, startSlotCapMs: 60_000 };
			const first = createSidecar({ omp: ompAt(held.binaryPath), cwd: held.tempDir, startQueue: queue });
			const second = createSidecar({ omp: ompAt(quick.binaryPath), cwd: quick.tempDir, startQueue: queue });
			const seen: SidecarStatusPayload[] = [];
			second.on("status", (payload: SidecarStatusPayload) => seen.push(payload));
			try {
				const firstHeld = holds(first, "get_state");
				first.start();
				await firstHeld;
				const ready = waitForReady(second);
				const queued = statusThat(second, payload => payload.queued === true);
				second.start();
				await queued;
				await fs.writeFile(gate, "");
				await ready;
				expect(seen.map(payload => [payload.status, payload.queued === true])).toEqual([
					["starting", false],
					["starting", true],
					["starting", false],
					["ready", false],
				]);
			} finally {
				first.dispose();
				second.dispose();
				await Promise.all([first.whenExited(), second.whenExited()]);
				await fs.rm(gate, { force: true });
				await fs.rm(held.tempDir, RM_TEMP);
				await fs.rm(quick.tempDir, RM_TEMP);
			}
		}, 20_000);

		it("fails closed with needs_account and spawns nothing when no accountId is bound", async () => {
			const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sidecar-unbound-"));
			const omp = vi.fn(async () => ({
				ok: true as const,
				runtime: {
					bin: "/never-spawned",
					version: "18.6.1",
					run: async () => ({ code: 0, stdout: "", stderr: "" }),
				},
			}));
			const sidecar = new SidecarManager({ omp, cwd: tempDir });
			try {
				const errored = new Promise<SidecarStatusPayload>(resolve => {
					const onStatus = (payload: SidecarStatusPayload) => {
						if (payload.status === "error") {
							sidecar.off("status", onStatus);
							resolve(payload);
						}
					};
					sidecar.on("status", onStatus);
				});
				sidecar.start();
				expect(await errored).toMatchObject({
					status: "error",
					code: "needs_account",
					needsAccount: true,
				});
				expect(omp).not.toHaveBeenCalled();
			} finally {
				sidecar.dispose();
				await sidecar.whenExited();
				await fs.rm(tempDir, RM_TEMP);
			}
		});
	});
});

describe("R16 B2a × B5 through the core", () => {
	it("a worker mail answered in a removed isolated OMP account reaches the Direct API journal with its conversation", async () => {
		// Ask the real binary where it would look without an explicit journal directory.
		// Verify the worker isolation before the account switch can create a journal there.
		const usage = await core().call<{ rows: { source: string; paths: string[] }[] }>("disk.historyUsage", {
			home: testAccountsDir,
		});
		const fallback = usage.result.rows.find(row => row.source === "direct-api")?.paths[0];
		const workerHome = path.dirname(testAccountsDir);
		if (!fallback) throw new Error("Missing default journal path");
		expect(path.dirname(workerHome)).toBe(os.tmpdir());
		expect(fallback.startsWith(workerHome + path.sep)).toBe(true);

		// Stock journals the mail that woke the tab (carrying handoff A, R16 B5) as a top-level `custom_message`
		// `momo.mail` row; the core must read it as the user turn it was live, after the account's profile is deleted.
		const added = await core().call<{ ok: boolean; account?: { id: string } }>("accounts.addOmp", {
			label: "B2a×B5 isolated",
			mode: "isolated",
		});
		const isolated = added.result?.account?.id ?? "";
		expect(isolated).not.toBe("");
		const resolved = await core().call<{ isolatedEnv: Record<string, string> }>("accounts.resolveSession", {
			accountId: isolated,
		});
		const sessions = path.join(resolved.result.isolatedEnv.PI_CODING_AGENT_DIR ?? "", "sessions", "--repo--");
		await fs.mkdir(sessions, { recursive: true });
		const file = path.join(sessions, "2026-12-01_b2a-b5.jsonl");
		const context =
			"Continue this conversation seamlessly.\nUser: ALPHA-A58\nAssistant: noted\n\nCurrent user message:\n";
		const rows = [
			{ type: "session", version: 3, id: "b2a-b5", cwd: "/repo" },
			{
				type: "custom_message",
				id: "m1",
				parentId: null,
				timestamp: "2026-12-01T00:00:00.000Z",
				customType: "momo.mail",
				content: [
					{ type: "text", text: context },
					{ type: "text", text: "<momo-mail from=worker>QUESTION-Q58</momo-mail>" },
				],
				display: true,
				details: { id: "mail-q58", kind: "question" },
			},
			{
				type: "message",
				id: "m2",
				parentId: "m1",
				timestamp: "2026-12-01T00:00:01.000Z",
				message: { role: "assistant", content: [{ type: "text", text: "REPLY-R58" }] },
			},
		];
		await fs.writeFile(file, rows.map(row => `${JSON.stringify(row)}\n`).join(""));

		const cwd = await fs.mkdtemp(path.join(os.tmpdir(), "momo-b2a-b5-"));
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd,
			fresh: false,
			accountId: isolated,
		});
		try {
			sidecar.rememberSessionFile(file);
			// What `rememberSessionFile` sends without waiting; repeated here so the removal below cannot pass it.
			await core().call("agent.keepSavedSession", { sessionPath: file });
			const removed = await core().call<{ ok: boolean }>("accounts.remove", { id: isolated });
			expect(removed.result?.ok).toBe(true);
			await expect(fs.stat(file)).rejects.toThrow();
			expect(sidecar.invalidateAccount(isolated)).toBe(true);

			const api = await core().call<{ ok: boolean; account?: { id: string } }>("accounts.addApi", {
				backend: { kind: "direct_api", provider: "anthropic" },
				label: "B2a×B5 direct",
				apiKey: "sk-ant-test-b2a-b5",
			});
			const direct = api.result?.account?.id ?? "";
			expect(direct).not.toBe("");
			const handle = new Promise<{ nativeId: string }>(resolve => sidecar.once("resumeHandle", resolve));
			const { applyTabAccountSelection } = await import("./tab-account-selection");
			const pool = {
				sidecarForTab: () => sidecar as never,
				setTabBackend: () => true,
				tabInventory: () => [],
				resumeFacts: () => [],
				recordTabSelection: () => true,
			};
			const selected = await applyTabAccountSelection(
				{ win: { id: 1 } as never },
				{
					tabId: "tab-b2a-b5",
					accountId: direct,
					modelId: "claude-sonnet-4-6",
					backend: { kind: "direct_api", provider: "anthropic" },
				},
				{ sidecarPool: pool as never },
			);
			expect(selected).toEqual({ ok: true, error: null });

			const resumeHandle = await handle;
			expect(resumeHandle.nativeId).toMatch(/^direct:[\w-]+$/);
			const filename = `${resumeHandle.nativeId.slice("direct:".length)}.jsonl`;
			const saved = await fs.readFile(path.join(testAccountsDir, "agent-journals", filename), "utf8");
			expect(saved).toContain("QUESTION-Q58");
			await expect(fs.stat(fallback)).rejects.toMatchObject({ code: "ENOENT" });
			if (process.platform === "darwin") {
				// Check only this run's journal ID, even when a live desktop is using the same Mac.
				const realJournals = path.join(
					os.userInfo().homedir,
					"Library",
					"Application Support",
					"momo",
					"agent-journals",
				);
				await expect(fs.stat(path.join(realJournals, filename))).rejects.toMatchObject({ code: "ENOENT" });
			}
			const journal = await core().call<{ messages: Array<{ role: string; content: unknown }> }>(
				"agent.persistedHistory",
				{ resumeHandle },
			);
			const text = JSON.stringify(journal.result.messages);
			const count = (marker: string) => text.split(marker).length - 1;
			expect({ a: count("ALPHA-A58"), question: count("QUESTION-Q58"), reply: count("REPLY-R58") }).toEqual({
				a: 1,
				question: 1,
				reply: 1,
			});
			const roles = journal.result.messages.map(message => message.role);
			expect(roles).toEqual(["user", "assistant"]);
		} finally {
			sidecar.dispose();
			await sidecar.whenExited();
			await fs.rm(cwd, RM_TEMP);
		}
	});
});
