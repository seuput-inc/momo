import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, type ExpectStatic, it } from "vitest";
import {
	type Frame,
	fakeAgent,
	type Omp,
	onCleanup,
	sse,
	startOmp,
	startProvider,
	toolCall,
} from "./bridge-todo-stock-rig";
import { INSTALLED_OMP as omp } from "./test-bridge-probe";

/**
 * The waste guards (waste-guards.ts) on the installed omp with a scripted provider, no spend:
 * a service start whose `ready.log` cannot match is refused before it runs (it would wait `ready.timeout`), and the
 * first poll gets the hint in the request after its result, the second poll none.
 *
 * Every case owns its omp, provider and folders and runs beside the others, with its own `expect`.
 */

const REFUSED = "ready.log can never match";
const HINT = "Momo: this polled.";
const EDIT_HINT_START = "Momo: this edit was refused.";

function occurrences(text: string, needle: string): number {
	return text.split(needle).length - 1;
}

/**
 * A job that runs until the test lets it go, so no test here waits for a clock to run out. The output is computed
 * by the command that follows, so the job's label (the command) never contains it.
 */
const HOLD = "while [ ! -e release ]; do sleep 0.1; done";

/** Stock's first `wait` window is 5 s (`WAIT_LADDER_MS` in omp's tools/wait.ts); twice that has outlived it. */
const PAST_FIRST_WINDOW_MS = 10_000;

/**
 * Lets the session's held jobs go now, and again when the test ends whatever way it ends: a job still running when
 * omp exits keeps its folder open on Windows (the cleanup's EBUSY).
 */
function releaseJobs(session: Omp): () => void {
	const release = () => writeFileSync(join(session.root, "release"), "");
	onCleanup(release);
	return release;
}

/**
 * Moves the turn's held `bash` call to the background at once, as a message does (stock's steering signal: the call
 * ends with `[backgrounded as <id> (incoming message), …]` and the job keeps running). omp 19.4.10 took bash `async`
 * away, and the 60 s window is the only other way a command reaches the background in an rpc-ui session (a `cmd &`
 * job there is observe-only).
 */
async function backgroundHeldShell(expect: ExpectStatic, session: Omp, from: number): Promise<void> {
	await expect
		.poll(() => session.frames.slice(from).some(f => f.type === "tool_execution_start" && f.toolName === "bash"), {
			timeout: 60_000,
		})
		.toBe(true);
	await session.send({ type: "steer", message: "Carry on while it runs" });
	await expect
		.poll(() => session.frames.slice(from).some(f => f.type === "tool_execution_end" && f.toolName === "bash"), {
			timeout: 30_000,
		})
		.toBe(true);
}

/** The longest a job has run while the `wait` tool watched it, from the progress the tool streams. */
function watchedRunningMs(frames: readonly Frame[]): number {
	let longest = 0;
	for (const frame of frames) {
		if (frame.type !== "tool_execution_update" || frame.toolName !== "wait") continue;
		const partial = frame.partialResult as { details?: { jobs?: Array<{ status?: string; durationMs?: number }> } };
		for (const job of partial?.details?.jobs ?? [])
			if (job.status === "running") longest = Math.max(longest, job.durationMs ?? 0);
	}
	return longest;
}
describe.skipIf(!existsSync(omp)).concurrent("waste guards, on stock omp", () => {
	it("sends a listing excerpt and only shortens the second identical bash read", async ({ expect }) => {
		const read = { command: "cat rows.txt | nl -ba" };
		const script = [
			toolCall("bash", { command: "find sample -maxdepth 1 | sort" }),
			toolCall("bash", read),
			toolCall("bash", read),
		];
		const provider = await startProvider(step =>
			step <= script.length ? sse(script[step - 1], "tool_calls") : sse([{ content: "DONE" }], "stop"),
		);
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
			assert: expect,
		});
		const rows = Array.from({ length: 100 }, (_, i) => `row-${i}-${"example".repeat(6)}`);
		mkdirSync(join(session.root, "sample"));
		for (const row of rows) writeFileSync(join(session.root, "sample", row), "");
		writeFileSync(join(session.root, "rows.txt"), rows.join("\n"));
		const frames = await session.turn("List files and read twice");
		const texts = frames
			.filter(frame => frame.type === "tool_execution_end")
			.map(frame => (frame.result as { content: { text: string }[] }).content[0].text);
		expect(texts).toHaveLength(3);
		expect(texts[0]).toContain("[Momo excerpt");
		expect(texts[1]).toContain(rows[50]);
		expect(texts[2]).toMatch(/^\[Same output as earlier in this session; 100 lines\]/);
		for (const [index, text] of texts.entries())
			expect(provider.bodies[index + 1]).toContain(JSON.stringify(text).slice(1, -1));
	}, 180_000);

	it("sends large read and grep excerpts to the model and keeps the requested range", async ({ expect }) => {
		const path = "sample.txt";
		const script = [
			toolCall("read", { path }),
			toolCall("grep", { pattern: "needle", path: "part-*.txt" }),
			toolCall("read", { path: `${path}:1-140` }),
		];
		const provider = await startProvider(step =>
			step <= script.length ? sse(script[step - 1], "tool_calls") : sse([{ content: "DONE" }], "stop"),
		);
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
			env: { PI_EDIT_VARIANT: "hashline" },
			assert: expect,
		});
		const rows = Array.from({ length: 140 }, (_, i) => `needle-${i} ${"한글🌿".repeat(30)}`);
		writeFileSync(join(session.root, path), rows.join("\n"));
		for (let i = 0; i < rows.length; i += 10) {
			writeFileSync(join(session.root, `part-${i}.txt`), rows.slice(i, i + 10).join("\n"));
		}
		const frames = await session.turn("Read and search, then request the range");
		const results = frames
			.filter(frame => frame.type === "tool_execution_end")
			.map(frame => {
				const result = frame.result as { content: { text: string }[] };
				return result.content[0].text;
			});
		expect(results).toHaveLength(3);
		for (const [index, text] of results.slice(0, 2).entries()) {
			expect(Buffer.byteLength(text)).toBeLessThanOrEqual(1792);
			expect(text).toContain("[Momo excerpt");
			expect(provider.bodies[index + 1]).toContain(JSON.stringify(text).slice(1, -1));
		}
		expect(results[0]).toMatch(/^\[sample\.txt#\w+\]\n1:needle-0 /);
		expect(results[1]).toMatch(/^# part-\d+\.txt#\w+\n\*1:needle-/);
		expect(Buffer.byteLength(results[2])).toBeGreaterThan(40 * 1024);
		expect(results[2]).toContain("needle-139");
		expect(provider.bodies[2]).not.toContain("needle-139");
		expect(provider.bodies[3]).toContain("needle-139");
	}, 180_000);

	it("refuses a ready.log that cannot match at once, without running the command", async ({ expect }) => {
		const script = [
			toolCall("bash", {
				command: "sleep 120 > x.log 2>&1",
				name: "tests",
				ready: { log: "Running \\d+ tests", timeout: 600 },
			}),
		];
		const provider = await startProvider(step =>
			step <= script.length ? sse(script[step - 1], "tool_calls") : sse([{ content: "DONE" }], "stop"),
		);
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
			assert: expect,
		});
		const started = Date.now();
		await session.turn("Run the tests as a service");
		// Without the guard this call waits the whole 600 s.
		expect(Date.now() - started).toBeLessThan(60_000);
		expect(provider.bodies[1]).toContain(REFUSED);
		expect(existsSync(join(session.root, "x.log"))).toBe(false);
	}, 180_000);

	it("hints at the first poll of a kind only", async ({ expect }) => {
		const poll = { command: "sleep 0.1; echo POLLRESULT" };
		const script = [toolCall("bash", poll), toolCall("bash", poll)];
		const provider = await startProvider(step =>
			step <= script.length ? sse(script[step - 1], "tool_calls") : sse([{ content: "DONE" }], "stop"),
		);
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
			assert: expect,
		});
		const frames = await session.turn("Look twice");
		// The first result carries the hint at its end; the second is the command's output alone.
		const results = frames
			.filter(frame => frame.type === "tool_execution_end" && frame.toolName === "bash")
			.map(frame => JSON.stringify(frame.result));
		expect(results).toHaveLength(2);
		expect(results[0]).toContain(HINT);
		expect(results[0]?.indexOf(HINT)).toBeGreaterThan(results[0]?.indexOf("POLLRESULT") ?? Number.POSITIVE_INFINITY);
		expect(results[1]).toContain("POLLRESULT");
		expect(results[1]).not.toContain(HINT);
		const [, afterFirst, afterSecond] = provider.bodies;
		expect(occurrences(afterFirst, HINT)).toBe(1);
		// The first hint stays in the history; the second call adds none.
		expect(occurrences(afterSecond, HINT)).toBe(1);
	}, 180_000);

	// Hashline edits anchor to a read's tags. omp 19.4 made `sloppy` (`@@:open` / `@@:find` / `@@:rep`, text-matched,
	// no read needed) the default `edit.mode`, so the hashline variant is pinned here as a user's `edit.mode: hashline`
	// (or a model `edit.modelVariants` maps to it) runs it.
	it("hints once at an edit anchored to lines the session never read", async ({ expect }) => {
		const blind = { input: "[notes.txt#0000]\nPUT 2.=2:\n+changed" };
		const script = [
			toolCall("bash", { command: "printf 'one\\ntwo\\nthree\\n' > notes.txt" }),
			toolCall("edit", blind),
			toolCall("edit", blind),
		];
		const provider = await startProvider(step =>
			step <= script.length ? sse(script[step - 1], "tool_calls") : sse([{ content: "DONE" }], "stop"),
		);
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
			env: { PI_EDIT_VARIANT: "hashline" },
			assert: expect,
		});
		const frames = await session.turn("Edit without reading");
		const results = frames
			.filter(frame => frame.type === "tool_execution_end" && frame.toolName === "edit")
			.map(frame => JSON.stringify(frame.result));
		expect(results).toHaveLength(2);
		expect(results[0]).toContain(EDIT_HINT_START);
		expect(results[1]).not.toContain(EDIT_HINT_START);
	}, 180_000);

	it("blocks a wait until the job it watches finishes, past stock's first windows", async ({ expect }) => {
		const script = [toolCall("bash", { command: `${HOLD}; echo JOB_$((40 + 2))` }), toolCall("wait", {})];
		const provider = await startProvider(step =>
			step <= script.length ? sse(script[step - 1], "tool_calls") : sse([{ content: "DONE" }], "stop"),
		);
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
			assert: expect,
		});
		const release = releaseJobs(session);
		const from = session.frames.length;
		const done = session.turn("Start a job and wait for it", 90_000);
		done.catch(() => undefined);
		await backgroundHeldShell(expect, session, from);
		// Stock's wait returns after its first window with the job still running, and the model would be asked again for
		// nothing: the job is let go only once the wait has watched it run past that window.
		try {
			await expect
				.poll(() => watchedRunningMs(session.frames), { timeout: 60_000 })
				.toBeGreaterThan(PAST_FIRST_WINDOW_MS);
		} catch (error) {
			throw new Error(`the wait never watched the job past stock's first window\n${session.diagnose()}`, {
				cause: error,
			});
		}
		release();
		const frames = await done;
		const waits = frames
			.filter(frame => frame.type === "tool_execution_end" && frame.toolName === "wait")
			.map(frame => JSON.stringify(frame.result));
		expect(waits).toHaveLength(1);
		expect(waits[0]).toContain("JOB_42");
		expect(provider.bodies[2]).toContain("JOB_42");
		expect(provider.bodies[2]).not.toContain("Still Running");
	}, 180_000);

	it("still ends a blocked wait at once when a message comes in", async ({ expect }) => {
		const script = [toolCall("bash", { command: `${HOLD}; echo LATE` }), toolCall("wait", {})];
		const provider = await startProvider(step =>
			step <= script.length ? sse(script[step - 1], "tool_calls") : sse([{ content: "DONE" }], "stop"),
		);
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
			assert: expect,
		});
		const release = releaseJobs(session);
		const from = session.frames.length;
		const done = session.turn("Start a long job and wait for it", 90_000);
		done.catch(() => undefined);
		await backgroundHeldShell(expect, session, from);
		await expect
			.poll(() => session.frames.slice(from).some(f => f.type === "tool_execution_start" && f.toolName === "wait"), {
				timeout: 60_000,
			})
			.toBe(true);
		await session.send({ type: "steer", message: "Stop waiting and answer" });
		// The job holds until released: only the message can have ended the wait.
		await expect
			.poll(() => session.frames.slice(from).find(f => f.type === "tool_execution_end" && f.toolName === "wait"), {
				timeout: 30_000,
			})
			.toBeDefined();
		const ended = session.frames
			.slice(from)
			.find(frame => frame.type === "tool_execution_end" && frame.toolName === "wait");
		expect(JSON.stringify(ended?.result)).toContain("interrupted by message");
		// The session settles once the job's result has been delivered: its process is gone before the folder is removed.
		release();
		await done;
	}, 180_000);
});
