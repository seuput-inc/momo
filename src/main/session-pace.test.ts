import { appendFile, mkdtemp, rename, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { pace, paceLine, readPace, unionSeconds, waste } from "./session-pace";

const T0 = 1_700_000_000_000;
const user = (atS: number) =>
	JSON.stringify({ type: "message", message: { role: "user", timestamp: T0 + atS * 1000 } });
const assistant = (atS: number, calls: (string | { id: string; name: string; path?: string })[]) =>
	JSON.stringify({
		type: "message",
		message: {
			role: "assistant",
			timestamp: T0 + atS * 1000,
			usage: { output: 10 },
			content: calls.map(call =>
				typeof call === "string"
					? { type: "toolCall", id: call, name: "bash" }
					: { type: "toolCall", id: call.id, name: call.name, arguments: { path: call.path } },
			),
		},
	});
const start = (atS: number, id: string) =>
	JSON.stringify({
		type: "custom",
		customType: "tool_execution_start",
		timestamp: new Date(T0 + atS * 1000).toISOString(),
		data: { toolCallId: id },
	});
const result = (atS: number, id: string, toolName = "bash", isError = false) =>
	JSON.stringify({
		type: "message",
		message: { role: "toolResult", timestamp: T0 + atS * 1000, toolCallId: id, toolName, isError },
	});

/** One model call per tool call, each tool 10 s, each generation 5 s. */
function steady(calls: number, name = "bash", path?: string): string[] {
	const lines = [user(0)];
	for (let i = 0; i < calls; i++) {
		const at = i * 15;
		const id = `c${i}`;
		lines.push(assistant(at + 5, [{ id, name, path }]), start(at + 5, id), result(at + 15, id, name));
	}
	return lines;
}

describe("session-pace", () => {
	it("counts two parallel tools once: wall 15 = model 5 + tools 10", () => {
		const lines = [user(0), assistant(5, ["a", "b"]), start(5, "a"), start(5, "b"), result(15, "a"), result(15, "b")];
		const p = pace(lines);
		expect(p.wallS).toBe(15);
		expect(p.toolS).toBe(10);
		expect(p.modelS).toBe(5);
		expect(p.idleS).toBe(0);
		// Per-tool rows still sum each call's own duration.
		expect(p.tools.bash).toEqual({ seconds: 20, calls: 2, errors: 0 });
	});

	it("a long gap a tool ran through is that tool's time, not idle; one without a tool is idle", () => {
		const lines = [
			user(0),
			assistant(5, ["w"]),
			start(5, "w"),
			result(1205, "w", "wait"), // 20 min inside `wait`
			assistant(1210, []),
			user(2500), // 21.5 min with nothing running: the person was away
			assistant(2505, []),
		];
		const p = pace(lines);
		expect(p.toolS).toBe(1200);
		expect(p.idleS).toBe(2500 - 1210);
		expect(p.modelS).toBe(2505 - 1200 - (2500 - 1210));
	});

	it("unions overlapping, touching and disjoint intervals", () => {
		expect(unionSeconds([])).toBe(0);
		expect(
			unionSeconds([
				[0, 10],
				[5, 15],
				[15, 20],
				[30, 35],
			]),
		).toBe(25);
	});

	it("names the file read ten times as waste, ranges and all; nine reads are none", () => {
		const nine = pace(steady(9, "read", "src/x.ts"));
		expect(nine.repeatRead).toEqual({ path: "src/x.ts", count: 9 });
		expect(waste(nine)).toBeUndefined();
		const lines = steady(10, "read", "src/x.ts:50-80");
		lines.push(
			assistant(200, [{ id: "r", name: "read", path: "C:\\work\\y.ts" }]),
			start(200, "r"),
			result(210, "r", "read"),
		);
		const p = pace(lines);
		expect(p.repeatRead).toEqual({ path: "src/x.ts", count: 10 });
		expect(waste(p)).toBe("read src/x.ts ×10");
		expect(paceLine(p)).toBe(
			"Pace: wall 4 min · model+between-calls 2 min (11 calls, median 5.0 s) · tools 2 min · errors 0 · waste: read src/x.ts ×10",
		);
	});

	it("names model calls far above tool calls as waste past ten tool calls; one per tool call, or a short session, is none", () => {
		const steadyPace = pace(steady(12));
		expect(waste(steadyPace)).toBeUndefined();
		// Two thinking-only calls before each of ten tool calls: 30 model calls over 10 tool calls.
		const lines = [user(0)];
		for (let i = 0; i < 10; i++) {
			const at = i * 30;
			lines.push(assistant(at + 5, []), assistant(at + 10, []));
			lines.push(assistant(at + 20, [`c${i}`]), start(at + 20, `c${i}`), result(at + 30, `c${i}`, "bash", i === 9));
		}
		const p = pace(lines);
		expect(waste(p)).toBe("3.0 model calls per tool call");
		expect(paceLine(p)).toBe(
			"Pace: wall 5 min · model+between-calls 3 min (30 calls, median 5.0 s) · tools 2 min · errors 1 · waste: 3.0 model calls per tool call",
		);
		// A two-call child reads 2.0 by shape alone (its answer past the last tool call), never waste.
		expect(waste(pace([...steady(1), assistant(20, [])]))).toBeUndefined();
	});

	describe("polls are repeated looks", () => {
		const call = (atS: number, id: string, name: string, args: Record<string, unknown>) =>
			JSON.stringify({
				type: "message",
				message: {
					role: "assistant",
					timestamp: T0 + atS * 1000,
					usage: { output: 1 },
					content: [{ type: "toolCall", id, name, arguments: args }],
				},
			});
		/** One tool call each, five seconds of tool time apiece. */
		const session = (...calls: [name: string, args: Record<string, unknown>][]): string[] => {
			const lines = [user(0)];
			calls.forEach(([name, args], i) => {
				const at = 5 + i * 10;
				lines.push(call(at, `c${i}`, name, args), start(at, `c${i}`), result(at + 5, `c${i}`, name));
			});
			return lines;
		};
		const bash = (command: string, extra: Record<string, unknown> = {}): [string, Record<string, unknown>] => [
			"bash",
			{ command, ...extra },
		];
		const proc = (path: string): [string, Record<string, unknown>] => ["read", { path }];

		it("counts a lone look at a failed run's log, status or list as none", () => {
			expect(pace(session(bash("gh run view 41866157920 --log-failed"))).polls).toBe(0);
			expect(pace(session(bash("gh run view 41866157920 --json jobs,headSha -q '.jobs[] | .name'"))).polls).toBe(0);
			expect(pace(session(bash("gh run list --limit 3"), bash("pgrep -f vitest"), proc("proc://bg_1"))).polls).toBe(
				0,
			);
		});

		it("counts the second look at one target, and no look at another run", () => {
			expect(pace(session(bash("gh run view 1 --json status"), bash("gh run view 1 --json status"))).polls).toBe(1);
			expect(pace(session(bash("gh run view 1"), bash("gh run view 2"))).polls).toBe(0);
			expect(pace(session(proc("proc://bg_1"), proc("proc://bg_1"))).polls).toBe(1);
			expect(pace(session(proc("proc://bg_1"), proc("proc://bg_1/streams/0"), proc("proc://bg_2"))).polls).toBe(1);
		});

		it("counts sleeping to wait and a foreground watch at first sight, an async watch never", () => {
			expect(pace(session(bash("sleep 30; gh run list"))).polls).toBe(1);
			expect(pace(session(bash("while true; do sleep 5; done"))).polls).toBe(1);
			expect(pace(session(bash("gh run watch 1 --exit-status"))).polls).toBe(1);
			expect(pace(session(bash("gh run watch 1 --exit-status", { async: true }))).polls).toBe(0);
		});

		it("counts nothing a backgrounded bash does, however it loops", () => {
			const loop = "for i in 1 2 3; do gh run list --commit abc; sleep 5; done; gh run watch 1";
			expect(pace(session(bash(loop, { async: true }), bash(loop, { async: true }))).polls).toBe(0);
		});

		it("counts a wait that came back with its jobs still running, not one that brought news", () => {
			const waitResult = (atS: number, id: string, extra: Record<string, unknown>) =>
				JSON.stringify({
					type: "message",
					message: { role: "toolResult", timestamp: T0 + atS * 1000, toolCallId: id, toolName: "wait", ...extra },
				});
			const running = { id: "bg_1", type: "bash", status: "running" };
			const lines = [
				user(0),
				call(1, "w1", "wait", {}),
				waitResult(6, "w1", { useless: true, details: { op: "wait", jobs: [running] } }),
				call(7, "w2", "wait", {}),
				waitResult(17, "w2", { useless: true, details: { op: "wait", jobs: [running] } }),
				call(18, "w3", "wait", {}),
				waitResult(20, "w3", { details: { op: "wait", jobs: [{ ...running, status: "completed" }] } }),
			];
			expect(pace(lines).polls).toBe(2);
		});

		it("names waste from five polls, four are none", () => {
			const four = pace(
				session(
					bash("sleep 25; gh run list --limit 1"),
					bash("gh run view 123 --json status"),
					bash("while true; do sleep 5; done"),
					proc("proc://bg_1"),
					bash("ls -la"),
					bash("gh run view 123 --json status"),
					proc("proc://bg_1"),
				),
			);
			expect(four.polls).toBe(4);
			expect(waste(four)).toBeUndefined();
			const five = pace(
				session(
					bash("sleep 25; gh run list --limit 1"),
					bash("gh run view 123 --json status"),
					bash("while true; do sleep 5; done"),
					proc("proc://bg_1"),
					bash("ls -la"),
					bash("gh run view 123 --json status"),
					proc("proc://bg_1"),
					bash("tail -f t.log"),
				),
			);
			expect(five.polls).toBe(5);
			expect(waste(five)).toBe("polled ×5 (sleep ×2, gh-run ×1, proc ×1, tail-f ×1)");
		});
	});

	describe("checks", () => {
		const call = (atS: number, id: string, name: string, args: Record<string, unknown>) => [
			JSON.stringify({
				type: "message",
				message: {
					role: "assistant",
					timestamp: T0 + atS * 1000,
					usage: { output: 1 },
					content: [{ type: "toolCall", id, name, arguments: args }],
				},
			}),
			start(atS, id),
		];
		const done = (atS: number, id: string, toolName: string, details: Record<string, unknown>) =>
			JSON.stringify({
				type: "message",
				message: { role: "toolResult", timestamp: T0 + atS * 1000, toolCallId: id, toolName, details },
			});

		it("counts a check's own call and a wait for a CI run's verdict, and no other command", () => {
			const p = pace([
				user(0),
				...call(5, "a", "bash", { command: "bunx vitest run src/a.test.ts 2>&1 | tail -5" }),
				result(35, "a"),
				...call(40, "b", "bash", { command: "git status --short" }),
				result(50, "b"),
				...call(55, "c", "bash", { command: "bun scripts/watch-run.ts 43150951448" }),
				result(75, "c"),
			]);
			expect(p.toolS).toBe(60);
			expect(p.checks).toEqual({ runs: 2, seconds: 50 });
			expect(paceLine(p)).toContain(" · tools 60 s · checks ×2 50 s (83% of tools) · errors 0");
		});

		it("counts a wait for as long as a backgrounded check ran through it, not another job or a subagent", () => {
			const lines = [
				user(0),
				...call(5, "a", "bash", { command: "bun run check:changed --no-e2e", async: true }),
				done(6, "a", "bash", { async: { jobId: "bg_1" } }),
				...call(10, "b", "bash", { command: "bun scripts/parity.ts --help", async: true }),
				done(11, "b", "bash", { async: { jobId: "bg_2" } }),
				...call(15, "w", "wait", {}),
				done(115, "w", "wait", {
					op: "wait",
					jobs: [
						// Started at 5, ended at 75: 60 of the wait's 100 seconds.
						{ id: "bg_1", type: "bash", status: "completed", durationMs: 70_000, settledAtMs: T0 + 75_000 },
						{ id: "bg_2", type: "bash", status: "running", durationMs: 105_000 },
						{ id: "Scout", type: "task", status: "running", durationMs: 100_000 },
					],
				}),
			];
			expect(pace(lines).checks).toEqual({ runs: 1, seconds: 61 });
			// A restarted omp numbers its jobs from one again: bg_1 is no check any more.
			lines.push(
				...call(120, "c", "bash", { command: "bun scripts/parity.ts --help", async: true }),
				done(121, "c", "bash", { async: { jobId: "bg_1" } }),
				...call(125, "x", "wait", {}),
				done(225, "x", "wait", {
					op: "wait",
					jobs: [{ id: "bg_1", type: "bash", status: "running", durationMs: 104_000 }],
				}),
			);
			const p = pace(lines);
			expect(p.checks).toEqual({ runs: 1, seconds: 61 });
			expect(paceLine(p)).toContain(" · tools 3 min · checks ×1 61 s (30% of tools) · ");
		});

		it("adds what `momo check` runs saved by reuse, each run once", () => {
			const tail = (id: string, saved: number) =>
				`momo check: ${id}: passed in 3s — 40 results: 38 reused, 2 run now (2 passed, 0 failed) — reuse saved about ${saved}s (${saved} s) — verdict /tmp/v.txt`;
			const said = (atS: number, id: string, text: string) =>
				JSON.stringify({
					type: "message",
					message: {
						role: "toolResult",
						timestamp: T0 + atS * 1000,
						toolCallId: id,
						toolName: "bash",
						content: [{ type: "text", text }],
					},
				});
			const p = pace([
				user(0),
				...call(5, "a", "bash", { command: "momo check -- bunx vitest run" }),
				said(10, "a", `x\n${tail("20261113-021507-ab12", 50)}\n`),
				...call(20, "b", "bash", { command: "momo check --full -- bunx playwright test" }),
				said(30, "b", tail("20261113-021600-cd34", 70)),
				// The same run's line read again from its log counts once.
				...call(40, "c", "bash", { command: "momo check attach 20261113-021600-cd34" }),
				said(41, "c", tail("20261113-021600-cd34", 70)),
			]);
			expect(p.checks).toEqual({ runs: 2, seconds: 15, savedS: 120 });
			expect(paceLine(p)).toContain("checks ×2 15 s (");
			expect(paceLine(p)).toContain("of tools, 2 min saved by reuse)");
		});

		it("says nothing of checks in a session that ran none", () => {
			const p = pace(steady(3));
			expect(p.checks).toBeUndefined();
			expect(paceLine(p)).not.toContain("checks");
		});
	});

	it("reads a session file once per change and answers undefined for a missing one", async () => {
		const dir = await mkdtemp(join(tmpdir(), "pace-"));
		const file = join(dir, "s.jsonl");
		await writeFile(file, steady(2).join("\n"));
		expect((await readPace(file))?.modelCalls).toBe(2);
		expect(await readPace(file)).toBe(await readPace(file));
		await writeFile(file, steady(3).join("\n"));
		expect((await readPace(file))?.modelCalls).toBe(3);
		expect(await readPace(join(dir, "missing.jsonl"))).toBeUndefined();
	});

	describe("a journal read again", () => {
		const lines = steady(6);
		const fresh = async (content: string) => {
			const dir = await mkdtemp(join(tmpdir(), "pace-"));
			const file = join(dir, "s.jsonl");
			await writeFile(file, content);
			return { dir, file };
		};

		it("answers what a whole read answers after lines were appended, a line still being written left for later", async () => {
			const { file } = await fresh(`${lines.slice(0, 4).join("\n")}\n`);
			expect(await readPace(file)).toEqual(pace(lines.slice(0, 4)));
			const half = Math.floor(lines[4].length / 2);
			await appendFile(file, lines[4].slice(0, half));
			expect(await readPace(file)).toEqual(pace(lines.slice(0, 4)));
			await appendFile(file, `${lines[4].slice(half)}\n${lines.slice(5).join("\n")}\n`);
			expect(await readPace(file)).toEqual(pace(lines));
		});

		it("reads a file put in its place from the start", async () => {
			const { dir, file } = await fresh(`${lines.join("\n")}\n`);
			expect((await readPace(file))?.modelCalls).toBe(6);
			// Longer than the first, so only the file's identity tells it from an append.
			const other = join(dir, "other.jsonl");
			const replaced = steady(8, "read", "x.ts");
			await writeFile(other, `${replaced.join("\n")}\n`);
			await rename(other, file);
			expect(await readPace(file)).toEqual(pace(replaced));
		});

		it("rejects an append cursor on a replacement even when its seam bytes match", async () => {
			const original = assistant(1, []);
			const tail = JSON.stringify({ ignored: "x".repeat(400) });
			const { dir, file } = await fresh(`${original}\n${tail}\n`);
			expect((await readPace(file))?.modelCalls).toBe(1);
			const other = join(dir, "rotated.jsonl");
			await writeFile(other, `${user(1).padEnd(original.length)}\n${tail}\n${user(2)}\n`);
			await rename(other, file);
			expect((await readPace(file))?.modelCalls).toBe(0);
		});

		it("discards the old fold when a longer rewrite changes the seam on the same inode", async () => {
			const { file } = await fresh(`${steady(2).join("\n")}\n`);
			expect((await readPace(file))?.modelCalls).toBe(2);
			const replacement = steady(5, "read", "replaced.ts");
			await writeFile(file, `${replacement.join("\n")}\n`);
			expect(await readPace(file)).toEqual(pace(replacement));
		});

		it("folds the stock guard inputs in order across reads and counts only the check's part of a wait", async () => {
			const msg = (s: number, body: Record<string, unknown>) =>
				JSON.stringify({ type: "message", message: { timestamp: T0 + s * 1000, ...body } });
			const call = (id: string, name: string, args: Record<string, unknown>) => ({
				type: "toolCall",
				id,
				name,
				arguments: args,
			});
			const look = call("p", "read", { path: "proc://bg_1/streams/0" });
			const begun = [
				user(0),
				msg(1, {
					role: "assistant",
					content: [look, call("b", "bash", { command: "bunx vitest run", async: true })],
				}),
				start(1, "b"),
				msg(2, { role: "toolResult", toolName: "bash", toolCallId: "b", details: { async: { jobId: "bg_1" } } }),
			];
			const { file } = await fresh(`${begun.join("\n")}\n`);
			expect((await readPace(file))?.checks).toEqual({ runs: 1, seconds: 1 });
			const rest = [
				msg(3, { role: "assistant", content: [look, call("w", "wait", {})] }),
				start(3, "w"),
				msg(8, {
					role: "toolResult",
					toolName: "wait",
					toolCallId: "w",
					useless: true,
					details: { op: "wait", jobs: [{ id: "bg_1", type: "bash", status: "running", durationMs: 2_000 }] },
					content: [{ text: "log\nmomo check: 20261113-021600-cd34: passed in 3s — reuse saved about 1m (60 s)" }],
				}),
			];
			await appendFile(file, rest.join("\n"));
			const read = await readPace(file);
			expect(read).toEqual(pace([...begun, ...rest]));
			expect(read?.checks).toEqual({ runs: 1, seconds: 3, savedS: 60 });
			expect(read?.pollKinds).toEqual({ proc: 1, wait: 1 });
		});

		it("counts appended lines once when two reads ask at once", async () => {
			const { file } = await fresh(`${lines.slice(0, 3).join("\n")}\n`);
			await readPace(file);
			await appendFile(file, `${lines.slice(3).join("\n")}\n`);
			const [a, b] = await Promise.all([readPace(file), readPace(file)]);
			expect(a).toEqual(pace(lines));
			expect(b).toEqual(pace(lines));
		});
	});
});
