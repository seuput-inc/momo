import { existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { BOT_HOME_OBSERVATION, BOT_HOME_PERSIST, BOT_METHOD } from "../../resources/gui-bridge/modes/bots-contracts";
import {
	atEnd,
	CLEANUP_MS,
	type Frame,
	HOLD,
	journaledMail,
	mail,
	type Omp,
	PARALLEL,
	type Provider,
	runCleanups,
	shown,
	startOmp,
	startProvider,
	WAIT,
} from "./bridge-agent-mail-stock-harness";
import { INSTALLED_OMP as omp, runBridgeProbe } from "./test-bridge-probe";

afterAll(runCleanups, CLEANUP_MS);

describe.skipIf(!existsSync(omp))("bot chat run continuity on stock omp", () => {
	it("allows preview writes and copies only inside this session's artifact directory", () => {
		const temp = mkdtempSync(join(tmpdir(), "RUNNER~1-bot-preview-"));
		try {
			const bot = join(temp, "bot");
			const active = join(temp, "sessions", "one");
			const sibling = join(temp, "sessions", "two");
			for (const dir of [bot, active, sibling]) mkdirSync(dir, { recursive: true });
			const preview = join(active, "preview.png");
			const outside = join(sibling, "preview.png");
			// Use stock's syscall target resolver, as omp does when it serves the bridge's import.
			const actual = runBridgeProbe(
				`
			import { botWriteRefusal } from "./modes/bot-write-guard";
			export default function(pi) {
				pi.on("session_start", async () => {
					const session = { sessionManager: {getArtifactsDir: () => ${JSON.stringify(active)}} };
					const check = (toolName, input) => botWriteRefusal(${JSON.stringify(bot)}, {toolName, input}, session);
					const checks = await Promise.all([
						check("write", {path: ${JSON.stringify(preview)}}),
						check("write", {path: ${JSON.stringify(outside)}}),
						check("bash", {command: ${JSON.stringify(`cp source.png "${preview.replaceAll("\\", "/")}"`)}}),
						check("bash", {command: ${JSON.stringify(`cp source.png "${outside.replaceAll("\\", "/")}"`)}}),
					]);
					process.stderr.write("BOT_PREVIEW=" + JSON.stringify({checks}) + "\\n");
				});
			}`,
				"BOT_PREVIEW",
			);
			expect(actual.checks).toEqual([null, expect.any(String), null, expect.any(String)]);
		} finally {
			rmSync(temp, { force: true, recursive: true });
		}
	}, 120_000);

	it("invalidates a run after stock replaces its session without replacing its process", async () => {
		const provider = await startProvider();
		atEnd(() => provider.close());
		const session = await startOmp(provider);
		expect(await session.bridge.request("bot_session_unchanged")).toBe(true);
		expect(await session.send({ type: "new_session" })).toMatchObject({ success: true });
		expect(await session.bridge.request("bot_session_unchanged")).toBe(false);
		expect(provider.turns).toBe(0);
	}, 120_000);
});

/**
 * A report another session sends (`momo_report`) reaches a busy receiver between its steps, not after its turn:
 * the delivery frames from the core's mailbox through `agent_control.mail` on the installed omp, with a scripted
 * OpenAI-compatible provider on loopback (no model spend).
 *
 * Reported on 21 Oct 2026: an orchestrating session sat in a long `wait` on a background job while four child reports
 * waited for its turn to end ("이 턴이 끝나면 보여요"). `done`/`review` went as stock `followUp` (read only after the
 * turn) and progress/note were held by the bridge until it ended. Every kind now goes as stock's `aside`: injected at
 * the next step boundary without cutting the tool batch (a `steer` would skip the batch's remaining calls), and an
 * interruptible `wait` returns on it.
 */
async function idleOmp(provider: Provider): Promise<Omp> {
	const session = await startOmp(provider);
	// Stock writes the session file with its first reply.
	await session.send({ type: "prompt", message: "first" });
	await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(1);
	return session;
}

const ended = (frames: readonly Frame[]) => frames.filter(frame => frame.type === "agent_end").length;
const toolEnds = (frames: readonly Frame[]) => frames.filter(frame => frame.type === "tool_execution_end");

/** The first main-agent request that carries the report (its id is the report's text). */
const firstWith = (provider: Provider, id: string) => provider.bodies.findIndex(body => body.includes(id));

describe.skipIf(!existsSync(omp))("a report to a busy receiver on stock omp", () => {
	it("reopens a creator's blank bot home with its journaled context and no model turn", async () => {
		const provider = await startProvider();
		atEnd(() => provider.close());
		const first = await startOmp(provider);
		const home = await first.bridge.request<{ cwd: string; sessionId: string; sessionPath: string }>(
			BOT_HOME_OBSERVATION,
		);
		const context = {
			bot: { id: "blank", name: "Blank", folder: home.cwd, firstRun: false },
			items: [],
			needsYou: [],
			live: [],
		};
		await first.bridge.request(BOT_HOME_PERSIST, home);
		await expect(first.bridge.request(BOT_METHOD, { ...context, expectedHome: home })).resolves.toMatchObject({
			changed: true,
		});
		await first.kill();
		const again = await startOmp(provider, { root: first.root, isolated: first.isolated, session: home.sessionPath });
		await expect(again.bridge.request(BOT_HOME_OBSERVATION)).resolves.toEqual(home);
		await expect(again.bridge.request(BOT_METHOD, { ...context, expectedHome: home })).resolves.toMatchObject({
			changed: false,
		});
		expect(provider.turns).toBe(0);
	}, 120_000);

	it("reaches the model at the next step boundary of the same turn, and every call of the batch runs", async () => {
		const provider = await startProvider();
		provider.release();
		atEnd(() => provider.close());
		const session = await idleOmp(provider);
		await session.send({ type: "prompt", message: PARALLEL });
		await expect
			.poll(() => session.frames.filter(frame => frame.type === "tool_execution_start").length, { timeout: 30_000 })
			.toBe(2);
		expect(await session.bridge.request("agent_control.mail", mail("done", "batch-done"))).toEqual({});
		expect(await session.bridge.request("agent_control.mail", mail("note", "batch-note"))).toEqual({});
		await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(2);

		// Both calls ran to the end: none skipped for a queued message.
		const ends = toolEnds(session.frames);
		expect(ends.map(frame => frame.toolCallId).sort()).toEqual(["call_a", "call_b"]);
		expect(ends.map(frame => frame.isError)).toEqual([false, false]);
		expect(JSON.stringify(ends.map(frame => frame.result))).not.toMatch(/Skipped/);
		// The request that carries the batch's results carries both reports: read within the turn, no extra request.
		const afterBatch = provider.bodies.findIndex(body => body.includes('"role":"tool"'));
		expect(afterBatch).toBe(2);
		expect(firstWith(provider, "batch-done")).toBe(afterBatch);
		expect(firstWith(provider, "batch-note")).toBe(afterBatch);
		expect(provider.turns).toBe(3);
		expect(journaledMail(session.isolated)).toEqual(["batch-done", "batch-note"]);
	}, 180_000);

	it("ends a wait on a background job: the wait returns on the report and the model reads it", async () => {
		const provider = await startProvider();
		provider.release();
		atEnd(() => provider.close());
		const session = await idleOmp(provider);
		await session.send({ type: "prompt", message: WAIT });
		await expect
			.poll(
				() =>
					session.frames.some(frame => frame.type === "tool_execution_start" && frame.toolCallId === "call_wait"),
				{ timeout: 30_000 },
			)
			.toBe(true);
		const sent = Date.now();
		expect(await session.bridge.request("agent_control.mail", mail("done", "wait-done"))).toEqual({});
		await expect
			.poll(() => toolEnds(session.frames).some(frame => frame.toolCallId === "call_wait"), { timeout: 15_000 })
			.toBe(true);
		// The job sleeps 300 s; the wait returned on the report.
		expect(Date.now() - sent).toBeLessThan(15_000);
		await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(2);
		const afterWait = provider.bodies.findIndex(body => body.split('"role":"tool"').length - 1 === 2);
		expect(afterWait).toBeGreaterThan(0);
		expect(firstWith(provider, "wait-done")).toBe(afterWait);
		expect(journaledMail(session.isolated)).toEqual(["wait-done"]);
	}, 180_000);

	it("costs one more model request for a note that lands while the turn's last reply streams", async () => {
		const provider = await startProvider();
		atEnd(() => provider.close());
		const session = await startOmp(provider);
		await session.send({ type: "prompt", message: HOLD });
		await provider.held;
		const turns = provider.turns;
		expect(await session.bridge.request("agent_control.mail", mail("note", "tail-note"))).toEqual({});
		provider.release();
		await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(1);
		// Stock's stop boundary drains the aside into one more request of the same run, then the turn ends.
		expect(provider.turns).toBe(turns + 1);
		expect(firstWith(provider, "tail-note")).toBe(provider.bodies.length - 1);
		expect(shown(session.frames, "tail-note")).toBe(true);
		expect(journaledMail(session.isolated)).toEqual(["tail-note"]);
	}, 180_000);
});

describe.skipIf(!existsSync(omp))("a report to an idle receiver on stock omp", () => {
	it("starts a turn on a done report", async () => {
		const provider = await startProvider();
		provider.release();
		atEnd(() => provider.close());
		const session = await idleOmp(provider);
		const turns = provider.turns;
		await session.bridge.request("agent_control.mail", mail("done", "idle-done"));
		await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(2);
		expect(provider.turns).toBe(turns + 1);
		expect(firstWith(provider, "idle-done")).toBe(provider.bodies.length - 1);
		expect(journaledMail(session.isolated)).toEqual(["idle-done"]);
	}, 180_000);

	it("shows a progress at once, without a turn", async () => {
		const provider = await startProvider();
		provider.release();
		atEnd(() => provider.close());
		const session = await idleOmp(provider);
		const turns = provider.turns;
		await session.bridge.request("agent_control.mail", mail("progress", "idle-progress"));
		await expect.poll(() => shown(session.frames, "idle-progress"), { timeout: 3_000 }).toBe(true);
		expect(journaledMail(session.isolated)).toEqual(["idle-progress"]);
		expect(provider.turns).toBe(turns);
	}, 180_000);
});
