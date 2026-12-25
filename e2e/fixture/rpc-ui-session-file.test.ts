/**
 * The fake omp keeps writing the stored session it opened, as stock's SessionManager does. It once wrote a
 * resumed journal to a second file named after its own pid: a relaunch that continued a cut-off turn on
 * `--session <file>` then left the original file unanswered and a second session with the same prompt, so the
 * sidebar listed the one conversation twice (the README resume scene).
 */
import { type ChildProcess, execFile, spawn } from "node:child_process";
import { once } from "node:events";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { promisify } from "node:util";
import { afterEach, describe, expect, it } from "vitest";
import { createSettingsStore } from "../../src/renderer/stores/settings";
import type { RpcCommand, RpcResponse } from "../../src/shared/rpc-types";
import { fixtureOmp } from "../harness";
import { bridgeRequest, newBridgeAddress, removeBridgeAddress } from "./bridge";

const FIXTURE = path.resolve("e2e/sidecar-fixture.ts");

interface Frame {
	type?: string;
	id?: string;
	success?: boolean;
}

interface Fake {
	send(command: Record<string, unknown>): void;
	next(match: (frame: Frame) => boolean): Promise<Frame>;
}

const children: ChildProcess[] = [];
const dirs: string[] = [];

afterEach(async () => {
	// Windows holds each child's working directory until exit.
	await Promise.all(
		children.splice(0).map(async child => {
			if (child.exitCode !== null || child.signalCode !== null) return;
			const exited = once(child, "exit");
			child.kill();
			await exited;
		}),
	);
	await Promise.all(
		dirs.splice(0).map(dir => fs.rm(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 })),
	);
});

async function profile(): Promise<{ agent: string; cwd: string; stored: string }> {
	const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-fixture-session-")));
	dirs.push(root);
	const agent = path.join(root, "agent");
	const cwd = path.join(root, "project");
	const stored = path.join(agent, "sessions", "fixture", "stored-1.jsonl");
	await fs.mkdir(path.dirname(stored), { recursive: true });
	await fs.mkdir(cwd);
	// A first turn cut off after its prompt: what a relaunch reopens.
	const lines = [
		{ type: "title", v: 1, title: "", updatedAt: "2026-10-17T00:00:00.000Z" },
		{ type: "session", version: 3, id: "stored-1", timestamp: "2026-10-17T00:00:00.000Z", cwd },
		{
			type: "message",
			id: "entry-1",
			parentId: null,
			timestamp: "2026-10-17T00:00:01.000Z",
			message: { role: "user", content: "Move the checkout page", timestamp: 1792195201000 },
		},
	];
	await fs.writeFile(stored, `${lines.map(line => JSON.stringify(line)).join("\n")}\n`);
	return { agent, cwd, stored };
}

async function start(agent: string, cwd: string, args: string[], bridge?: string): Promise<Fake> {
	const env: Record<string, string> = {};
	for (const [key, value] of Object.entries(process.env)) if (value !== undefined) env[key] = value;
	Object.assign(env, { PI_CODING_AGENT_DIR: agent, MOMO_TEST_SESSION_FILES: "1" });
	for (const key of ["MOMO_BRIDGE", "MOMO_TEST_RECORD", "MOMO_README_SCENE"]) Reflect.deleteProperty(env, key);
	if (bridge) env.MOMO_BRIDGE = bridge;
	const child = spawn("bun", [FIXTURE, "--mode", "rpc-ui", ...args], { cwd, env, stdio: ["pipe", "pipe", "inherit"] });
	children.push(child);
	const frames: Frame[] = [];
	const waiters: Array<{ match: (frame: Frame) => boolean; resolve: (frame: Frame) => void }> = [];
	createInterface({ input: child.stdout }).on("line", line => {
		const frame = JSON.parse(line) as Frame;
		frames.push(frame);
		for (const waiter of waiters.splice(0)) {
			if (waiter.match(frame)) waiter.resolve(frame);
			else waiters.push(waiter);
		}
	});
	const fake: Fake = {
		send: command => child.stdin.write(`${JSON.stringify(command)}\n`),
		next: match => {
			const seen = frames.find(match);
			if (seen) return Promise.resolve(seen);
			const { promise, resolve } = Promise.withResolvers<Frame>();
			waiters.push({ match, resolve });
			return promise;
		},
	};
	await fake.next(frame => frame.type === "ready");
	return fake;
}

/** One prompt answered: its `agent_end` is out once the answer is in the journal. */
async function answer(fake: Fake): Promise<void> {
	fake.send({ type: "prompt", message: "hello", id: "p1" });
	await fake.next(frame => frame.type === "agent_end");
}

/** The session files, not the fake's `<file>.<pid>.tmp` of a journal write still under way. */
async function sessionFiles(agent: string): Promise<string[]> {
	return (await fs.readdir(path.join(agent, "sessions", "fixture"))).filter(name => name.endsWith(".jsonl")).sort();
}

/** One line of a session file, as the fake writes it. */
interface JournalLine {
	type?: string;
	message?: { role?: string };
	[key: string]: unknown;
}

async function journal(file: string): Promise<JournalLine[]> {
	const lines: JournalLine[] = [];
	for (const line of (await fs.readFile(file, "utf8")).split("\n")) if (line) lines.push(JSON.parse(line));
	return lines;
}

/** The roles of the journal's messages, in order. */
async function roles(file: string): Promise<Array<string | undefined>> {
	return (await journal(file)).flatMap(line => (line.type === "message" ? [line.message?.role] : []));
}

describe("fake omp session file", () => {
	it("lets the stock helper probe the ownership of a journal with the fixture's title slot", async () => {
		const { agent, cwd, stored } = await profile();
		const bin = await fixtureOmp(agent);
		await answer(await start(agent, cwd, ["--session", stored]));
		const root = path.join(path.dirname(bin), "node_modules", "@oh-my-pi", "pi-coding-agent");
		const { stdout } = await promisify(execFile)(
			"bun",
			[
				"-e",
				`import { methods } from "./resources/gui-bridge/stock-helper/sessions.ts";
				import { loadOmpModule } from "./resources/gui-bridge/omp-package.ts";
				const params = ${JSON.stringify({ sessionsRoot: path.join(agent, "sessions"), sessionPath: stored })};
				const owned = await methods["sessions.owned"](params);
				const { parseTitleSlotFromContent: parse } = await loadOmpModule("pi-coding-agent/session/session-title-slot");
				const text = await Bun.file(params.sessionPath).text();
				console.log(JSON.stringify([owned, parse(text)?.type, parse(text.slice(text.indexOf("\\n") + 1))]));`,
			],
			{ env: { ...process.env, OMP_PACKAGE_ROOT: root } },
		);
		expect(JSON.parse(stdout)).toEqual([false, "title", null]);
	});

	// #1040: a bot's home chat never opened (the strict probe read "in use"), and a bot's folder never moved with its name
	// (no plan for its closed chats), because the fake install lacked the stock exports both read.
	it("lets the stock helper open a free journal strictly and plan its move to where stock puts it", async () => {
		const { agent, cwd, stored } = await profile();
		const bin = await fixtureOmp(agent);
		await answer(await start(agent, cwd, ["--session", stored]));
		const root = path.join(path.dirname(bin), "node_modules", "@oh-my-pi", "pi-coding-agent");
		const moved = path.join(path.dirname(cwd), "renamed");
		await fs.mkdir(moved);
		const { stdout } = await promisify(execFile)(
			"bun",
			[
				"-e",
				`import { methods } from "./resources/gui-bridge/stock-helper/sessions.ts";
				const params = ${JSON.stringify({ sessionsRoot: path.join(agent, "sessions"), sessionPath: stored, cwd: moved })};
				const owned = await methods["sessions.owned"]({ ...params, requireFreeLease: true });
				const plan = await methods["sessions.planMove"](params);
				console.log(JSON.stringify([owned, plan, (await methods["sessions.move"](params)).sessionPath]));`,
			],
			{ env: { ...process.env, OMP_PACKAGE_ROOT: root, PI_CODING_AGENT_DIR: agent } },
		);
		const [owned, plan, file] = JSON.parse(stdout);
		expect(owned).toBe(false);
		expect(plan).not.toBe(stored);
		expect(file).toBe(plan);
		expect(await fs.readFile(file, "utf8")).toContain("Move the checkout page");
	});

	it("returns the active conversation for an account switch, including a fresh sign-in tab", async () => {
		const { agent, cwd, stored } = await profile();
		const fake = await start(agent, cwd, []);
		fake.send({ type: "get_messages", id: "empty" });
		expect(await fake.next(frame => frame.id === "empty")).toMatchObject({
			success: true,
			data: { messages: [] },
		});

		fake.send({ type: "switch_session", sessionPath: stored, id: "resume" });
		expect(await fake.next(frame => frame.id === "resume")).toMatchObject({ success: true });
		fake.send({ type: "get_messages", id: "history" });
		expect(await fake.next(frame => frame.id === "history")).toMatchObject({
			success: true,
			data: { messages: [{ role: "user", content: "Move the checkout page" }] },
		});
	});

	it("writes a turn on a session opened with --session into that file, under its own header", async () => {
		const { agent, cwd, stored } = await profile();
		const fake = await start(agent, cwd, ["--session", stored]);
		await answer(fake);

		expect(await sessionFiles(agent)).toEqual(["stored-1.jsonl"]);
		expect((await journal(stored)).find(line => line.type === "session")).toEqual({
			type: "session",
			version: 3,
			id: "stored-1",
			timestamp: "2026-10-17T00:00:00.000Z",
			cwd,
		});
		expect(await roles(stored)).toEqual(["user", "user", "assistant"]);
	});

	it("writes a turn after switch_session into the stored file", async () => {
		const { agent, cwd, stored } = await profile();
		const fake = await start(agent, cwd, []);
		fake.send({ type: "switch_session", sessionPath: stored, id: "s1" });
		expect(await fake.next(frame => frame.id === "s1")).toMatchObject({ success: true });
		await answer(fake);

		expect(await sessionFiles(agent)).toEqual(["stored-1.jsonl"]);
		expect(await roles(stored)).toEqual(["user", "user", "assistant"]);
	});
});

describe("fake omp settings", () => {
	it("provides the authoritative display and approval values required by recovery", async () => {
		const { agent, cwd } = await profile();
		const address = newBridgeAddress();
		try {
			await start(agent, cwd, ["-e", FIXTURE], address);
			const command = async (request: RpcCommand): Promise<RpcResponse> => {
				if (request.type !== "get_settings") throw new Error(`Unexpected command ${request.type}`);
				return {
					type: "response",
					command: request.type,
					success: true,
					data: await bridgeRequest(address, "settings_get", { paths: request.paths }),
				};
			};
			const store = createSettingsStore(command);
			store.setState({ approvalMode: "always-ask", hideThinkingBlock: true, pasteMenuThreshold: 1 });
			expect(await store.getState().syncDisplaySettings()).toBe(true);
			expect(await store.getState().syncApproval()).toBe(true);
			expect(store.getState()).toMatchObject({
				approvalMode: "yolo",
				hideThinkingBlock: false,
				pasteMenuThreshold: 100,
			});
		} finally {
			removeBridgeAddress(address);
		}
	});

	it("takes an item's notice for its own chat file only, once, and the list of opened sessions", async () => {
		const { agent, cwd, stored } = await profile();
		const address = newBridgeAddress();
		try {
			await start(agent, cwd, ["-e", FIXTURE, "--session", stored], address);
			const notice = (itemSession: string) =>
				bridgeRequest(address, "agent_control.item_notice", {
					content: "Item 4 is ready",
					details: { id: "notice-1", kind: "note", from: "Momo", itemSession },
				});
			await expect(notice(path.join(path.dirname(stored), "other.jsonl"))).rejects.toThrow(
				"The item's chat changed before delivery.",
			);
			expect(await roles(stored)).toEqual(["user"]);
			expect(await notice(stored)).toEqual({});
			// The core drops a notice from its outbox only on an answer that names the chat it was sent to.
			expect(await notice(stored)).toEqual({ duplicate: true, journaled: true, itemSession: stored });
			expect(await roles(stored)).toEqual(["user", "custom"]);

			expect(await bridgeRequest(address, "next_prompt_children", { children: [{ title: "Review" }] })).toEqual({
				children: 1,
			});
			await expect(bridgeRequest(address, "next_prompt_children", {})).rejects.toThrow("next_prompt_children needs");
		} finally {
			removeBridgeAddress(address);
		}
	});

	// What bot-first-run.e2e.ts needs of the fake omp: the core sends the kickoff as mail bound to the home chat.
	it("greets on a first-run bot's kickoff once, then shows one piece of work, writes SOUL.md and ends the first run", async () => {
		const { agent, cwd } = await profile();
		const soul = path.join(cwd, "SOUL.md");
		await fs.writeFile(soul, "Keeps the README honest.\n");
		const address = newBridgeAddress();
		try {
			const fake = await start(agent, cwd, ["-e", FIXTURE], address);
			const ask = async (id: string, command: Record<string, unknown>) => {
				fake.send({ ...command, id });
				return (await fake.next(frame => frame.id === id)) as Frame & { data?: Record<string, unknown> };
			};
			const home = String((await ask("state", { type: "get_state" })).data?.sessionFile);
			const kickoff = "kickoff-0123456789abcdef-1";
			const tell = (firstRun: boolean) =>
				bridgeRequest(address, "agent_control.bot", {
					bot: { id: "bot-1", name: "Scout", folder: cwd, home, paused: false, firstRun },
					kickoff,
				});
			const send = () =>
				bridgeRequest(address, "agent_control.item_notice", {
					content: "Say hello",
					details: { id: kickoff, kind: "question", from: "Momo", itemSession: home },
					triggerTurn: true,
				});
			const lastAnswer = async (id: string) => (await ask(id, { type: "get_last_assistant_text" })).data?.text;

			expect(await tell(true)).toMatchObject({ ownerTurns: 0, kickoff: "none" });
			expect(await send()).toEqual({});
			expect(await lastAnswer("greeting")).toBe("Hi! What should I start on?");
			expect(await tell(true)).toMatchObject({ ownerTurns: 0, streaming: false, kickoff: "spoke" });
			expect(await send()).toEqual({ duplicate: true, journaled: true, itemSession: home });
			expect(await roles(home)).toEqual(["custom", "assistant"]);

			await ask("task", { type: "prompt", message: "Check the README" });
			await expect
				.poll(() => lastAnswer(`task-${Math.random()}`))
				.toContain('One small piece of "Check the README", done');
			expect(await fs.readFile(soul, "utf8")).toContain("## How I work");
			expect(await tell(false)).toMatchObject({ changed: true, ownerTurns: 1 });
			await ask("next", { type: "prompt", message: "And the CHANGELOG" });
			await expect.poll(() => lastAnswer(`next-${Math.random()}`)).toBe("Local fixture reply");
		} finally {
			removeBridgeAddress(address);
		}
	});
});
