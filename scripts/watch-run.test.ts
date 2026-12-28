import { describe, expect, it } from "vitest";
import { WATCH_MIN_INTERVAL_S } from "../resources/gui-bridge/gh-guard-core";
import { changedLines, errorLines, jobState, parseArgs, releasePace, type WatchedJob } from "./watch-run";

const job = (name: string, status: string, conclusion = ""): WatchedJob => ({
	databaseId: 1,
	name,
	status,
	conclusion,
	startedAt: "",
	completedAt: "",
	steps: [],
});

describe("watch-run: one line per job state change", () => {
	it("names a finished job by its conclusion and a running one by its status", () => {
		expect(jobState(job("a", "completed", "failure"))).toBe("failure");
		expect(jobState(job("a", "in_progress"))).toBe("in_progress");
		// completed with no conclusion yet is not a state of its own
		expect(jobState(job("a", "completed"))).toBe("completed");
	});

	it("prints every job the first time, then only the ones that moved", () => {
		const jobs = [job("static", "queued"), job("win-platform (1/2)", "queued")];
		expect(changedLines(new Map(), jobs)).toEqual(["static: queued", "win-platform (1/2): queued"]);

		const seen = new Map([
			["static", "queued"],
			["win-platform (1/2)", "queued"],
		]);
		const next = [job("static", "in_progress"), job("win-platform (1/2)", "queued")];
		expect(changedLines(seen, next)).toEqual(["static: in_progress"]);
		expect(changedLines(new Map(next.map(j => [j.name, jobState(j)])), next)).toEqual([]);
	});
});

describe("watch-run: the first error lines of a job log", () => {
	it("keeps biome's file:line:col diagnostics and drops timestamps and colour", () => {
		const log = [
			"2026-11-04T14:19:35.7992037Z \u001b[36;1mbunx biome check src\u001b[0m",
			"2026-11-04T14:19:41.6559978Z e2e/composer-keys.e2e.ts:260:36 lint/style/useTemplate  FIXABLE  ━━━",
			"2026-11-04T14:19:41.6560499Z ",
			"2026-11-04T14:19:41.6560655Z   i Template literals are preferred over string concatenation.",
			"2026-11-04T14:19:42.0000000Z ##[error]Process completed with exit code 1.",
		].join("\n");
		expect(errorLines(log)).toEqual([
			"e2e/composer-keys.e2e.ts:260:36 lint/style/useTemplate  FIXABLE  ━━━",
			"##[error]Process completed with exit code 1.",
		]);
	});

	it("puts a vitest verdict ahead of the chatter that also says error:", () => {
		const chatter = Array.from({ length: 20 }, () => "[sidecar stderr] error: Could not restore model gone/model-x");
		const log = [
			...chatter,
			"   × a quit that aborted a tool > goes on with the turn 3870ms",
			"AssertionError: expected 'toolUse' to be 'aborted' // Object.is equality",
		].join("\n");
		expect(errorLines(log)).toEqual([
			"   × a quit that aborted a tool > goes on with the turn 3870ms",
			"AssertionError: expected 'toolUse' to be 'aborted' // Object.is equality",
		]);
	});

	it("caps the lines, and falls back to the log's tail when nothing looks like an error", () => {
		const many = Array.from({ length: 40 }, (_, i) => `FAIL test ${i}`).join("\n");
		expect(errorLines(many, 15)).toHaveLength(15);
		expect(errorLines("one\ntwo\nthree", 2)).toEqual(["two", "three"]);
	});
});

describe("watch-run: how long a release took", () => {
	const createdAt = "2026-12-23T11:23:53Z";
	const at = (seconds: number) => new Date(Date.parse(createdAt) + seconds * 1_000).toISOString();
	const ran = (name: string, start: number, end: number, conclusion = "success"): WatchedJob => ({
		...job(name, "completed", conclusion),
		startedAt: at(start),
		completedAt: at(end),
	});
	// v0.18.38 (run 51320136942), whose Windows core was built a second time.
	const slow = [
		ran("prepare", 8, 18),
		ran("static", 19, 19, "skipped"),
		ran("bins-mac", 21, 230),
		ran("bins-win (windows, core)", 21, 398),
		ran("win-update-real (feed)", 84, 582),
		ran("publish", 589, 614),
		ran("prune", 621, 628),
	];

	it("says SLOW past the target, with the last gate and the producers it waited for", () => {
		expect(releasePace({ createdAt, attempt: 1, jobs: slow })).toEqual([
			"SLOW published in 10m14s, 0m14s over the 10-minute target",
			"  last gate: win-update-real (feed) 8m18s; producers: bins-win (windows, core) 6m17s, bins-mac 3m29s",
		]);
	});

	it("warns above 9m30s while preserving the ten-minute SLOW alert", () => {
		const pace = (end: number) => releasePace({ createdAt, attempt: 1, jobs: [ran("publish", 540, end)] });
		expect(pace(570).join(" ")).not.toMatch(/WARNING|SLOW/);
		expect(pace(571)).toContain("  WARNING 0m01s over the 9m30s release budget");
		expect(pace(600)).toContain("  WARNING 0m30s over the 9m30s release budget");
		expect(pace(601)[0]).toMatch(/^SLOW /);
	});

	it("measures to the end of publish, or of the last gate when a rehearsal has none", () => {
		const fast = [ran("bins-mac", 21, 222), ran("win-update-real (feed)", 87, 439), ran("publish", 445, 459)];
		expect(releasePace({ createdAt, attempt: 1, jobs: fast })[0]).toBe(
			"published in 7m39s, 2m21s under the 10-minute target",
		);
		const rehearsal = [...fast.slice(0, 2), ran("publish", 445, 445, "skipped")];
		expect(releasePace({ createdAt, attempt: 1, jobs: rehearsal })[0]).toBe(
			"rehearsed (no publish job) in 7m19s, 2m41s under the 10-minute target",
		);
		expect(releasePace({ createdAt, attempt: 2, jobs: fast })[0]).toContain("attempt 2");
		expect(releasePace({ createdAt, attempt: 1, jobs: [] })).toEqual([]);
	});

	it("gives no time for a run that released nothing", () => {
		const noop = [ran("prepare", 8, 18), ran("build", 19, 19, "skipped"), ran("publish", 19, 19, "skipped")];
		expect(releasePace({ createdAt, attempt: 1, jobs: noop })).toEqual([
			"nothing released: only prepare ran, see its notice",
		]);
	});
});

describe("watch-run: the command line", () => {
	it("takes a run id, or --release with an optional --sha, each with --interval", () => {
		expect(parseArgs(["49679378404"])).toEqual({ runId: 49679378404, intervalS: WATCH_MIN_INTERVAL_S });
		expect(parseArgs(["--release"])).toEqual({ release: true, sha: undefined, intervalS: WATCH_MIN_INTERVAL_S });
		expect(parseArgs(["--release", "--sha", "d70482d"])).toEqual({
			release: true,
			sha: "d70482d",
			intervalS: WATCH_MIN_INTERVAL_S,
		});
		expect(parseArgs(["--sha", "d70482d", "--release", "--interval", "600"])).toEqual({
			release: true,
			sha: "d70482d",
			intervalS: 600,
		});
		// Never faster than the shared quota allows.
		expect(parseArgs(["49679378404", "--interval", "5"])).toEqual({
			runId: 49679378404,
			intervalS: WATCH_MIN_INTERVAL_S,
		});
	});

	it("refuses a run id with --release, the call the release steps once led to (run 49679378404)", () => {
		const both = "give a run id or --release, not both or neither";
		expect(parseArgs(["49679378404", "--release", "--sha", "d70482d"])).toBe(both);
		expect(parseArgs(["--release", "49679378404"])).toBe(both);
		expect(parseArgs([])).toBe(both);
		expect(parseArgs(["49679378404", "--sha", "d70482d"])).toBe("--sha goes with --release");
		expect(parseArgs(["--release", "--sha"])).toBe("--sha needs a commit");
		expect(parseArgs(["--interval", "0", "1"])).toBe("--interval needs seconds above 0");
		expect(parseArgs(["--run", "1"])).toBe("unknown argument --run");
	});
});
