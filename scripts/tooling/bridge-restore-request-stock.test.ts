import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, it } from "vitest";
import { KEEP_CLI_ENV } from "../../resources/gui-bridge/kept-jobs-core";
import { QUIT_COMMAND_DRAIN_ENV } from "../../resources/gui-bridge/quit-journal-core";
import {
	type Entry,
	journal,
	journalFile,
	type Step,
	serveCompletions,
	startTestOmp,
	type RestoreTest as T,
	testFolders,
	textOf,
} from "./bridge-restore-fixture";
import { nativeBinPath } from "./native-bin";
import { INSTALLED_OMP as omp, runStock, stockSource } from "./test-bridge-probe";

/**
 * A relaunch continues a turn that Momo's quit cut while omp was preparing its next model request (bridge
 * `composer.restore_interrupted` → stock `restoreSession`), on the installed omp with a scripted OpenAI-compatible
 * provider on loopback (no model spend).
 *
 * Reported on v0.41.0 (19 Oct 2026): "Restart to update" ended a session ~140 ms after its bash result came back,
 * while stock was still building the next request over a 600k-token context. Stock disposed the session and journaled
 * `session_exit` with kind `normal` and no pending tool call; the abort landed before the model call, where stock's
 * agent loop stops without an assistant message (pi-agent-core `agent-loop.ts`, the `beforeModelCall` gate), so no
 * aborted reply reached the journal. Stock's `findUnfinishedTurn` reads a normal exit with nothing pending as a turn
 * that ended, and `/retry` finds no failed reply: the relaunch logged `restored: nothing, retried: false` and the turn
 * was dropped. A prompt cut the same way in a session that already had a reply is dropped alike.
 *
 * The test widens that window with a second extension whose `context` handler (awaited before every model request)
 * waits until the abort, then quits the way Momo does: stdin closes.
 *
 * Run these cases in sequence. Simultaneous stock startups on Ubuntu starve the command drain and journal
 * writes even with this file alone on the runner (#887). Each case still owns its provider, folders and omps.
 */
const FIRST = "FIRST-MARK say hello";
const SECOND = "SECOND-MARK go on";

const failures = {
	overloaded_error: "Server overloaded, please retry",
	context_length_exceeded:
		"This model's maximum context length is 8192 tokens. However, your messages resulted in 16000 tokens.",
};

interface Provider {
	url: string;
	holdReply?: Promise<void>;
	failure?: () => { type: string; message: string } | undefined;
	systems: string[];
	/** Second-turn requests past `secondTurn`'s steps, answered `CONTINUED`: the continued turn. */
	continued: number;
	/** Every request body, in order. */
	requests: string[];
}

/** The first prompt is answered in text; the second runs `secondTurn` (one step per tool result since it), then `CONTINUED`. */
async function startProvider(t: T, secondTurn: readonly Step[]): Promise<Provider> {
	const provider: Provider = { url: "", continued: 0, requests: [], systems: [] };
	const server = await serveCompletions((messages, tools) => {
		// Side requests (the next-prompt suggestion, a title) offer no bash tool.
		if (!tools.some(tool => tool.endsWith("bash"))) return { text: "side" };
		const second = messages.findIndex(message => message.role === "user" && textOf(message.content).includes(SECOND));
		if (second === -1) return { text: "FIRST-DONE" };
		provider.systems.push(
			messages
				.filter(message => message.role === "system" || message.role === "developer")
				.map(message => textOf(message.content))
				.join("\n"),
		);
		const error = provider.failure?.();
		if (error) return { error };
		const step = messages.slice(second).filter(message => message.role === "tool").length;
		const scripted = secondTurn[step];
		if (scripted) return { ...scripted, callId: `call_${step}` };
		provider.continued++;
		const reply = { text: "CONTINUED" };
		return provider.holdReply ? provider.holdReply.then(() => reply) : reply;
	}, provider.requests);
	provider.url = server.url;
	t.onTestFinished(() => server.close());
	return provider;
}

/**
 * While `hold` exists, the request after `holdAfter` (the second prompt, or its bash result) waits in a `context`
 * handler until the session aborts, after writing `held`: the slow request preparation of the report.
 */
function writeHoldExtension(dir: string, holdAfter: "user" | "toolResult"): { hold: string; held: string } {
	const hold = join(dir, "hold");
	const held = join(dir, "held");
	writeFileSync(hold, "");
	writeFileSync(
		join(dir, "hold-extension.ts"),
		`import { existsSync, writeFileSync } from "node:fs";
export default function (pi: { on(event: string, handler: (event: { messages: Array<{ role: string; content: unknown }> }, ctx: unknown, signal?: AbortSignal) => unknown): void }) {
	pi.on("context", async (event, _ctx, signal) => {
		if (!existsSync(${JSON.stringify(hold)})) return undefined;
		const text = JSON.stringify(event.messages);
		const last = event.messages.findLast(message => message.role === "user" || message.role === "toolResult" || message.role === "assistant");
		if (!text.includes(${JSON.stringify(SECOND)}) || last?.role !== ${JSON.stringify(holdAfter)}) return undefined;
		writeFileSync(${JSON.stringify(held)}, "");
		await new Promise<void>(done => {
			if (signal?.aborted) done();
			signal?.addEventListener("abort", () => done());
		});
		return undefined;
	});
}
`,
	);
	return { hold, held };
}

async function startOmp(
	t: T,
	provider: Provider,
	isolated: string,
	root: string,
	resume: boolean,
	extraEnv: Record<string, string> = {},
) {
	return startTestOmp(t, {
		url: provider.url,
		isolated,
		root,
		resume,
		extraEnv,
		extraArgs: ["-e", join(isolated, "hold-extension.ts")],
	});
}

const messagesOf = (entries: readonly Entry[]) => entries.filter(entry => entry.type === "message");

/**
 * One omp life that answers a first prompt, then quits while the second turn prepares its next model request.
 * `lostAfterExit`: the tail message (`holdAfter`) is journaled before the quit, and stock's own abort record, written
 * after its `session_exit`, never reaches the journal (the report: omp's stdout write failed EPIPE as the app went and
 * stock's graceful quit ended the process first; a race this test cannot time, so it removes what followed the exit).
 */
async function quitBeforeRequest(
	t: T,
	secondTurn: readonly Step[],
	holdAfter: "user" | "toolResult",
	options: { lostAfterExit?: boolean; failure?: keyof typeof failures; holdReply?: Promise<void> } = {},
) {
	const { expect } = t;
	const { isolated, root } = testFolders(t, "request");
	const provider = await startProvider(t, secondTurn);
	const { hold, held } = writeHoldExtension(isolated, holdAfter);
	const first = await startOmp(t, provider, isolated, root, false);
	// Leave enough old history to compact. Stock skips a rewrite when it would save nothing.
	const history = options.failure === "context_length_exceeded" ? " history".repeat(24_000) : "";
	await first.send({ type: "prompt", message: FIRST + history });
	await expect.poll(() => first.frames.some(frame => frame.type === "agent_end"), { timeout: 60_000 }).toBe(true);
	await first.send({ type: "prompt", message: SECOND });
	await expect.poll(() => existsSync(held), { timeout: 60_000 }).toBe(true);
	if (options.lostAfterExit) {
		await expect.poll(() => messagesOf(journal(isolated)).at(-1)?.message?.role, { timeout: 30_000 }).toBe(holdAfter);
	}
	await first.stop("EOF");
	const lines = readFileSync(journalFile(isolated), "utf8").split("\n").filter(Boolean);
	const exitAt = lines.findLastIndex(line => (JSON.parse(line) as Entry).customType === "session_exit");
	if (options.lostAfterExit) {
		writeFileSync(journalFile(isolated), `${lines.slice(0, exitAt + 1).join("\n")}\n`);
		// What the relaunch finds: a clean exit with nothing pending after the cut-off tail, and no reply after it.
		const before = journal(isolated);
		expect(before.at(-1)).toMatchObject({ customType: "session_exit", data: { kind: "normal" } });
		expect(before.at(-1)?.data?.pendingToolCalls).toBeUndefined();
		expect(messagesOf(before).at(-1)?.message?.role).toBe(holdAfter);
	}
	const before = journal(isolated);
	rmSync(hold);
	const second = await startOmp(t, provider, isolated, root, true);
	if (options.holdReply) {
		provider.holdReply = options.holdReply;
		await second.bridge.request("user_profile_set", { name: "OLDPROFILE", experience: null });
	}
	const failure = options.failure;
	if (failure) {
		// Fail transport-level retries too. Only session recovery starts a new agent loop.
		const recovery = failure === "overloaded_error" ? "auto_retry_start" : "auto_compaction_start";
		provider.failure = () =>
			second.frames.some(frame => frame.type === recovery)
				? undefined
				: { type: failure, message: failures[failure] };
	}
	const outcome = await second.bridge.request<{ turn: boolean }>("composer.restore_interrupted", {});
	return { provider, isolated, outcome, before, second };
}

describe.skipIf(!existsSync(omp))("a quit while omp prepares the next model request, on stock omp", () => {
	it("keeps a queued message separate from the restored prompt", async t => {
		const { expect } = t;
		const release = Promise.withResolvers<void>();
		const { provider, second } = await quitBeforeRequest(t, [], "user", { holdReply: release.promise });
		try {
			await expect.poll(() => provider.continued, { timeout: 60_000 }).toBe(1);
			await second.bridge.request("user_profile_set", { name: "NEWPROFILE", experience: null });
			expect(
				(await second.send({ type: "prompt", message: "QUEUED-MESSAGE", streamingBehavior: "followUp" })).success,
			).toBe(true);
		} finally {
			release.resolve();
		}
		await expect.poll(() => provider.continued, { timeout: 60_000 }).toBe(2);
		expect(provider.requests.some(body => body.includes("QUEUED-MESSAGE"))).toBe(true);
		expect(provider.systems.map(prompt => prompt.includes("OLDPROFILE"))).toEqual([true, false]);
		expect(provider.systems.map(prompt => prompt.includes("NEWPROFILE"))).toEqual([false, true]);
		expect(provider.systems[1]?.includes("<background-checks>")).toBe(true);
	}, 240_000);

	it.for(["overloaded_error", "context_length_exceeded"] as const)(
		"keeps restored instructions through %s",
		async (failure, t) => {
			const { expect } = t;
			const { provider, outcome, second } = await quitBeforeRequest(t, [], "user", { failure });
			expect(outcome.turn).toBe(true);
			await expect.poll(() => provider.continued, { timeout: 60_000 }).toBe(1);
			const recovery =
				failure === "overloaded_error"
					? { type: "auto_retry_start" }
					: { type: "auto_compaction_end", willRetry: true };
			await expect
				.poll(() => second.frames.filter(frame => frame.type === "agent_start"), { timeout: 30_000 })
				.toHaveLength(2);
			expect(second.frames).toContainEqual(expect.objectContaining(recovery));
			expect(provider.systems.length).toBeGreaterThan(1);
			for (const prompt of provider.systems) expect(prompt.match(/<background-checks>/g)).toHaveLength(1);
		},
		240_000,
	);

	it("continues the turn whose bash result the model had not answered yet, without running bash again", async t => {
		const { expect } = t;
		const { provider, isolated, outcome } = await quitBeforeRequest(
			t,
			[{ tool: "bash", args: { command: "echo probe", i: "probing" } }],
			"toolResult",
			{ lostAfterExit: true },
		);
		expect(outcome).toMatchObject({ turn: true });
		await expect.poll(() => provider.continued, { timeout: 60_000 }).toBe(1);
		await expect
			.poll(() => messagesOf(journal(isolated)).at(-1)?.message?.content, { timeout: 30_000 })
			.toEqual([expect.objectContaining({ text: "CONTINUED" })]);
		expect(messagesOf(journal(isolated)).filter(entry => entry.message?.role === "toolResult")).toHaveLength(1);
	}, 240_000);

	it("answers a prompt whose first request was being prepared, with the prompt in the journal once", async t => {
		const { expect } = t;
		const { provider, isolated, outcome, before } = await quitBeforeRequest(t, [], "user");
		// Stock journals an unanswered prompt only as its process ends, after the exit record: its own restore sees it.
		// From omp 18.18.2 it also writes the aborted reply there ("Request was aborted"), the record this relaunch would
		// otherwise make itself (`requestCutAtExit` then declines: a message follows the exit); older omps write the prompt alone.
		const exitAt = before.findLastIndex(entry => entry.customType === "session_exit");
		const afterExit = messagesOf(before.slice(exitAt)).map(entry => [entry.message?.role, entry.message?.stopReason]);
		expect([
			[["user", undefined]],
			[
				["user", undefined],
				["assistant", "aborted"],
			],
		]).toContainEqual(afterExit);
		expect(outcome).toMatchObject({ turn: true });
		await expect.poll(() => provider.continued, { timeout: 60_000 }).toBe(1);
		await expect
			.poll(() => messagesOf(journal(isolated)).at(-1)?.message?.content, { timeout: 30_000 })
			.toEqual([expect.objectContaining({ text: "CONTINUED" })]);
		const prompts = messagesOf(journal(isolated)).filter(entry => textOf(entry.message?.content).includes(SECOND));
		expect(prompts).toHaveLength(1);
	}, 240_000);
});

/**
 * The v0.48.0 → v0.49.0 update restart (21 Oct 2026): the quit aborted two turns mid-tool (a `wait`, a long bash), stock
 * journaled the aborted tool result and the aborted reply, and then a custom message landed after them: in the parent
 * a report the bridge handed the session once the abort left it idle (`momo.mail`), in a child a follow-up stock had
 * queued since an earlier relaunch. Stock's `retry` reads the conversation's end past its eval snapshots only, so the
 * custom message hid the aborted reply: the relaunch logged `restored: nothing, retried: false` and both sat idle.
 */
describe.skipIf(!existsSync(omp))(
	"a quit that aborted a tool, with a note journaled after the abort, on stock omp",
	() => {
		it("goes on with the turn after the relaunch", async t => {
			const { expect } = t;
			const { isolated, root } = testFolders(t, "noted");
			const provider = await startProvider(t, [{ tool: "bash", args: { command: "sleep 120", i: "long check" } }]);
			const { hold } = writeHoldExtension(isolated, "user");
			rmSync(hold);
			// The quit cuts `sleep 120` whatever the stop's wait for a running command (quit-journal.ts, 20 s): a second of
			// it is enough for the same abort.
			const first = await startOmp(t, provider, isolated, root, false, { [QUIT_COMMAND_DRAIN_ENV]: "1000" });
			await first.send({ type: "prompt", message: FIRST });
			await expect
				.poll(() => first.frames.some(frame => frame.type === "agent_end"), { timeout: 60_000 })
				.toBe(true);
			await first.send({ type: "prompt", message: SECOND });
			await expect
				.poll(() => first.frames.some(frame => frame.type === "tool_execution_start"), { timeout: 60_000 })
				.toBe(true);
			await first.stop("EOF");
			const lines = readFileSync(journalFile(isolated), "utf8").split("\n").filter(Boolean);
			const last = JSON.parse(lines.at(-1) ?? "{}") as { id?: string };
			// Stock journals the aborted reply after the aborted tool result, unless its graceful exit ends the process first
			// (1 run in about 8 here): then the tool result is last and stock's own restore takes the turn up.
			const end = messagesOf(journal(isolated)).at(-1)?.message;
			const replyJournaled = end?.role === "assistant";
			if (replyJournaled) expect(end?.stopReason).toBe("aborted");
			else expect(end?.role).toBe("toolResult");
			// What v0.49.0's bridge journaled after the abort: a session report, displayed, in the model's context.
			const note = {
				type: "custom_message",
				id: "n0te0001",
				parentId: last.id,
				timestamp: new Date().toISOString(),
				customType: "momo.mail",
				content: '<momo-mail from="child" kind="progress">still working</momo-mail>',
				display: true,
				details: { id: "m1", from: "child", kind: "progress", text: "still working" },
			};
			writeFileSync(journalFile(isolated), `${[...lines, JSON.stringify(note)].join("\n")}\n`);
			const second = await startOmp(t, provider, isolated, root, true);
			const outcome = await second.bridge.request<{ turn: boolean; followUp: boolean }>(
				"composer.restore_interrupted",
				{},
			);
			expect(outcome).toMatchObject(replyJournaled ? { turn: false, followUp: true } : { turn: true });
			await expect.poll(() => provider.continued, { timeout: 60_000 }).toBe(1);
			await expect
				.poll(() => messagesOf(journal(isolated)).at(-1)?.message?.content, { timeout: 30_000 })
				.toEqual([expect.objectContaining({ text: "CONTINUED" })]);
		}, 240_000);
	},
);

/**
 * A relaunch never cuts a short command nor runs one a second time (quit-journal.ts). Stock aborts a running command
 * when its stdin closes, and its restore before omp 19.4.1 replayed a batch whose every result is an error with the
 * same call id and arguments: a cut `git commit` was made twice after an update restart (19 Nov 2026), and
 * quit-journal.ts refuses such a replay ("Not run again"). Since 19.4.1 stock runs no started call again: the model
 * answers from what the cut command returned, and the bridge lets only a call that landed nothing run again
 * (`replayableBranch`), which a command that reached the shell never is. Each command appends a line to a counter
 * file, so the counter says how often it ran.
 */
describe.skipIf(!existsSync(omp))("a command a stop or a crash cuts, on stock omp", () => {
	function checkFailedBatch(t: T, results: Entry[]) {
		const diagnostics = stockSource("pi-coding-agent", "session/exit-diagnostics.ts");
		const replay = !runStock<boolean>(
			`console.log(typeof (await import(${JSON.stringify(diagnostics)})).lastBatchStarted === "function");`,
		);
		t.expect(results).toHaveLength(replay ? 2 : 1);
		if (replay) t.expect(textOf(results[1]?.message?.content)).toContain("Not run again: this bash call");
	}

	async function cutCommand(t: T, script: (counter: string) => string, end: "quit" | "kill") {
		const { expect } = t;
		const { isolated, root } = testFolders(t, "once");
		const counter = join(root, "counter").replaceAll("\\", "/");
		const provider = await startProvider(t, [{ tool: "bash", args: { command: script(counter), i: "counted" } }]);
		const { hold } = writeHoldExtension(isolated, "user");
		rmSync(hold);
		const first = await startOmp(t, provider, isolated, root, false);
		await first.send({ type: "prompt", message: FIRST });
		await expect.poll(() => first.frames.some(frame => frame.type === "agent_end"), { timeout: 60_000 }).toBe(true);
		await first.send({ type: "prompt", message: SECOND });
		await expect.poll(() => existsSync(counter), { timeout: 60_000 }).toBe(true);
		await first.stop(end === "quit" ? "EOF" : "SIGKILL");
		const runs = () => readFileSync(counter, "utf8").split("\n").filter(Boolean).length;
		const results = () => messagesOf(journal(isolated)).filter(entry => entry.message?.role === "toolResult");
		const cut = results();
		const second = await startOmp(t, provider, isolated, root, true);
		const outcome = await second.bridge.request<{ turn: boolean }>("composer.restore_interrupted", {});
		expect(outcome).toMatchObject({ turn: true });
		await expect.poll(() => provider.continued, { timeout: 60_000 }).toBe(1);
		return { cut, results, runs };
	}

	it("lets the stop finish a running command, and the relaunch goes on from its whole output", async t => {
		const { expect } = t;
		const { cut, results, runs } = await cutCommand(
			t,
			counter => `echo ran >> "${counter}"; sleep 3; echo WHOLE-OUTPUT`,
			"quit",
		);
		expect(cut).toHaveLength(1);
		expect(textOf(cut[0]?.message?.content)).toContain("WHOLE-OUTPUT");
		expect(results()).toHaveLength(1);
		expect(runs()).toBe(1);
	}, 240_000);

	it("never runs a command again that failed while the stop waited for it", async t => {
		const { expect } = t;
		const { results, runs } = await cutCommand(t, counter => `echo ran >> "${counter}"; sleep 2; exit 3`, "quit");
		checkFailedBatch(t, results());
		const bash = stockSource("pi-coding-agent", "tools/details/bash.ts");
		const notice = runStock<string>(
			`console.log(JSON.stringify((await import(${JSON.stringify(bash)})).formatExitCodeNotice(3)));`,
		);
		expect(textOf(results()[0]?.message?.content)).toContain(notice);
		expect(runs()).toBe(1);
	}, 240_000);

	it("never runs a command again that a crash cut", async t => {
		const { expect } = t;
		// The killed omp leaves its command running on Windows: a short one, so it lets the test's folders go.
		const { results, runs } = await cutCommand(t, counter => `echo ran >> "${counter}"; sleep 8`, "kill");
		checkFailedBatch(t, results());
		expect(textOf(results()[0]?.message?.content)).toContain("its outcome is unknown");
		expect(runs()).toBe(1);
	}, 240_000);
});

/**
 * Whether the installed omp's bash tool takes `async`: an omp before 19.4.10. Only there is a background job kept
 * running through a relaunch (kept-jobs.ts, `momo keep`); from 19.4.10 (the tested omp) the relaunch names each
 * background job it ended, with its command (the owner's decision on #603, 14 Dec 2026).
 */
const bashTakesAsync = (() => {
	const bash = stockSource("pi-coding-agent", "tools/bash.ts");
	return bash !== null && /"async\?":\s*"boolean"/.test(readFileSync(bash, "utf8"));
})();

/**
 * A background job across a relaunch. The command logs its start and its end to a counter file; the relaunch comes
 * while it sleeps. One of the two tests is registered, by the installed omp: a skipped stock test fails CI's omp runs
 * unless it names a reason (`EXPECTED_STOCK_SKIPS`), and each omp has one behavior.
 */
const withoutKeepCli = !existsSync(omp) || !existsSync(nativeBinPath("momo"));
describe.skipIf(withoutKeepCli)("a background job on stock omp", () => {
	const keep = { [KEEP_CLI_ENV]: nativeBinPath("momo") };
	const lines = (counter: string) => readFileSync(counter, "utf8").split("\n").filter(Boolean);

	if (bashTakesAsync) {
		// Stock ran a job (`async: true`) in omp's own shell, so the relaunch ended it and the agent was told to start
		// it again: kept-jobs.ts runs it under `momo keep` and registers it again after the relaunch.
		it("keeps running through a relaunch, once, and its result reaches the agent after it", async t => {
			const { expect } = t;
			const { isolated, root } = testFolders(t, "kept");
			const counter = join(root, "counter").replaceAll("\\", "/");
			// The output is computed, so it reaches a request only from the job's result, never from the call's command.
			const command = `echo started >> "${counter}"; sleep 8; echo KEPT-$((40 + 2)); echo finished >> "${counter}"`;
			const provider = await startProvider(t, [{ tool: "bash", args: { command, async: true, i: "kept" } }]);
			const { hold } = writeHoldExtension(isolated, "user");
			rmSync(hold);
			const first = await startOmp(t, provider, isolated, root, false, keep);
			await first.send({ type: "prompt", message: FIRST });
			await expect
				.poll(() => first.frames.filter(frame => frame.type === "agent_end").length, { timeout: 60_000 })
				.toBe(1);
			await first.send({ type: "prompt", message: SECOND });
			await expect.poll(() => existsSync(counter), { timeout: 60_000 }).toBe(true);
			await expect.poll(() => provider.continued, { timeout: 60_000 }).toBe(1);
			await first.stop("EOF");
			expect(lines(counter)).toEqual(["started"]);
			const second = await startOmp(t, provider, isolated, root, true, keep);
			const outcome = await second.bridge.request<{ jobs: string[]; followUp: boolean }>(
				"composer.restore_interrupted",
				{},
			);
			expect(outcome).toMatchObject({ jobs: [], followUp: false });
			await expect
				.poll(() => provider.requests.some(body => body.includes("KEPT-42")), { timeout: 60_000 })
				.toBe(true);
			expect(lines(counter)).toEqual(["started", "finished"]);
			expect(journal(isolated).some(entry => entry.customType === "momo-restart-jobs")).toBe(false);
		}, 240_000);
	} else {
		// The tested omp's bash has no `async`: a command reaches the background by itself (its 60 s window, or a
		// message that arrives while it runs) in omp's own shell, the relaunch ends it, and nothing is kept. The
		// relaunch names it once, by id, intent and command; neither Momo nor stock runs it again.
		it("is named once, with its command, by the relaunch that ended it, and never runs again", async t => {
			const { expect } = t;
			const { isolated, root } = testFolders(t, "named");
			const counter = join(root, "counter").replaceAll("\\", "/");
			const command = `echo started >> "${counter}"; sleep 30; echo finished >> "${counter}"`;
			const provider = await startProvider(t, [{ tool: "bash", args: { command, i: "slow suite" } }]);
			const { hold } = writeHoldExtension(isolated, "user");
			rmSync(hold);
			const first = await startOmp(t, provider, isolated, root, false, keep);
			await first.send({ type: "prompt", message: FIRST });
			await expect
				.poll(() => first.frames.filter(frame => frame.type === "agent_end").length, { timeout: 60_000 })
				.toBe(1);
			await first.send({ type: "prompt", message: SECOND });
			await expect.poll(() => existsSync(counter), { timeout: 60_000 }).toBe(true);
			// A message while the command runs moves it to the background; the turn goes on without its result.
			await first.send({ type: "steer", message: "carry on while it runs" });
			await expect.poll(() => provider.continued, { timeout: 60_000 }).toBeGreaterThanOrEqual(1);
			await first.stop("EOF");
			expect(lines(counter)).toEqual(["started"]);
			const second = await startOmp(t, provider, isolated, root, true, keep);
			const outcome = await second.bridge.request<{ jobs: string[]; followUp: boolean }>(
				"composer.restore_interrupted",
				{},
			);
			expect(outcome.followUp).toBe(true);
			expect(outcome.jobs).toHaveLength(1);
			const [job] = outcome.jobs;
			const line = `- ${job}: slow suite — \`${command}\``;
			const notices = () => journal(isolated).filter(entry => entry.customType === "momo-restart-jobs");
			await expect.poll(() => notices().length, { timeout: 60_000 }).toBe(1);
			expect(textOf(notices()[0]?.content)).toContain(line);
			await expect
				.poll(() => provider.requests.some(body => body.includes(JSON.stringify(line).slice(1, -1))), {
					timeout: 60_000,
				})
				.toBe(true);
			// The model answered the notice; the command was not started again: the agent decides what still runs.
			await expect.poll(() => provider.continued, { timeout: 60_000 }).toBeGreaterThanOrEqual(2);
			expect(notices()).toHaveLength(1);
			expect(lines(counter)).toEqual(["started"]);
		}, 240_000);
	}
});
