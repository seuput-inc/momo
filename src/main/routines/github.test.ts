import { describe, expect, it } from "vitest";
import type { GithubEventKind, GithubRunConclusion } from "../../shared/schedules";
import type { CoreRunner } from "../local/git/exec";
import { fakeGh, fixture, gate, until } from "./test-context";

type Tool = { home: string; runner: CoreRunner | null };
async function github(kinds: GithubEventKind[], initial: Record<string, unknown>, repo = "o/r") {
	let reads = gate<Tool>();
	const f = await fixture({ ports: { github: () => reads.ask() } });
	const gh = fakeGh(f.dir, initial);
	const id = await f.add({ source: "github", repo, events: kinds });
	const poll = async () => {
		for (let i = 0; i < kinds.length; i++) await reads.allow(gh.tool);
		await reads.waiting();
	};
	return {
		f,
		gh,
		id,
		poll,
		reopen: async () => {
			await f.close();
			reads = gate<Tool>();
			await f.reopen();
		},
	};
}

const pull = (number: number, title: string, login: string) => ({
	number,
	title,
	user: { login },
	html_url: `https://github.com/o/r/pull/${number}`,
});

describe("GitHub sources through the real core and fixture gh", () => {
	it("baselines, catches up offline exactly once and publishes new PRs oldest first", async () => {
		const { f, gh, id, poll, reopen } = await github(["pull_request"], {
			"repos/o/r/pulls": [pull(1, "Old", "bob")],
		});
		await poll();
		expect(f.fired).toEqual([]);
		await f.close();
		expect(f.marks()[id]?.mark).toEqual({ seen: { pull_request: [1] } });
		gh.answers["repos/o/r/pulls"] = [pull(3, "Three", "c"), pull(2, "Two", "b"), pull(1, "Old", "bob")];
		await reopen();
		await poll();
		await until(() =>
			expect(f.fired).toEqual([
				'PR #2 "Two" opened by b: https://github.com/o/r/pull/2',
				'PR #3 "Three" opened by c: https://github.com/o/r/pull/3',
			]),
		);
		await reopen();
		await poll();
		expect(gh.calls).toHaveLength(3);
		expect(f.fired).toHaveLength(2);
	});

	it("follows selected kinds in the shared order, ignoring PRs on issues and draft releases", async () => {
		const commit = (sha: string, message: string) => ({ sha, commit: { message: `${message}\n\nbody` } });
		const run = (id: number, branch: string) => ({
			id,
			name: "CI",
			display_title: "Fix login",
			head_branch: branch,
			conclusion: "failure",
			html_url: `https://github.com/o/r/actions/runs/${id}`,
		});
		const { f, gh, poll } = await github(["push", "release", "ci_failure", "issue"], {
			"repos/o/r/issues": [],
			"repos/o/r/actions/runs": { workflow_runs: [run(100, "main")] },
			"repos/o/r/releases": [{ id: 1, tag_name: "v1", html_url: "u1" }],
			"repos/o/r/commits": [commit("aaaaaaa1111", "Start")],
			"repos/o/r": { default_branch: "main" },
		});
		await poll();
		expect(f.fired).toEqual([]);
		expect(gh.calls[0]).toMatch(/^repos\/o\/r\/issues\?/);
		expect(gh.calls[1]).toBe("repos/o/r/actions/runs?status=failure&per_page=20");
		expect(gh.calls).toContain("repos/o/r/commits?sha=main&per_page=20");
		gh.answers["repos/o/r/issues"] = [
			{ ...pull(9, "PR", "p"), pull_request: {} },
			{ number: 8, title: "Crash on start", user: { login: "bob" }, html_url: "https://github.com/o/r/issues/8" },
		];
		gh.answers["repos/o/r/actions/runs"] = { workflow_runs: [run(101, "feature"), run(100, "main")] };
		gh.answers["repos/o/r/releases"] = [
			{ id: 3, tag_name: "v1.2", draft: true },
			{ id: 2, tag_name: "v1.1.0", name: "Spring", author: { login: "alice" }, html_url: "u2" },
		];
		gh.answers["repos/o/r/commits"] = [
			commit("ccccccc3333", "Fix it"),
			commit("bbbbbbb2222", "Add it"),
			commit("aaaaaaa1111", "Start"),
		];
		await poll();
		await until(() =>
			expect(f.fired).toEqual([
				'Issue #8 "Crash on start" opened by bob: https://github.com/o/r/issues/8',
				'CI failure: workflow "CI" on feature ("Fix login"): https://github.com/o/r/actions/runs/101',
				'Release v1.1.0 "Spring" published by alice: u2',
				"2 new commits on main (o/r): ccccccc Fix it; bbbbbbb Add it",
			]),
		);
		await poll();
		expect(f.fired).toHaveLength(4);
	});

	it("baselines on first success, keeps the last good cursor through failures and reports distinct failures once", async () => {
		const { f, gh, id, poll } = await github(["pull_request"], { "repos/o/r/pulls": new Error("offline") });
		await poll();
		gh.answers["repos/o/r/pulls"] = [pull(1, "Old", "a")];
		await poll();
		expect(f.fired).toEqual([]);
		gh.answers["repos/o/r/pulls"] = new Error("offline");
		await poll();
		await poll();
		gh.answers["repos/o/r/pulls"] = new Error("HTTP 404");
		await poll();
		expect(f.log).toEqual([
			"Routine: github o/r: pull_request: offline",
			"Routine: github o/r: pull_request: offline",
			"Routine: github o/r: pull_request: HTTP 404",
		]);
		expect(f.marks()[id]?.mark).toEqual({ seen: { pull_request: [1] } });
		gh.answers["repos/o/r/pulls"] = [pull(2, "Two", "b"), pull(1, "Old", "a")];
		await poll();
		expect(f.fired).toEqual(['PR #2 "Two" opened by b: https://github.com/o/r/pull/2']);
		await f.close();
		expect(f.marks()[id]?.mark).toEqual({ seen: { pull_request: [1, 2] } });
		const calls = gh.calls.length;
		expect(calls).toBe(6);
	});

	it("never starts gh for a dot path", async () => {
		const { f, gh } = await github(["push"], {}, "o/..");
		await until(() => expect(f.log).toEqual(["Routine: github o/..: not an owner/name repository"]));
		expect(gh.calls).toEqual([]);
		expect(f.launched).toEqual([]);
	});
});

/** An Actions run as GitHub's `actions/runs/<id>` answers it. */
const actionsRun = (id: number, repoId: number, status: string, conclusion: string | null, attempt = 1) => ({
	id,
	name: "CI",
	status,
	conclusion,
	run_attempt: attempt,
	updated_at: new Date(0).toISOString(),
	html_url: `https://github.com/o/r/actions/runs/${id}`,
	repository: { id: repoId, full_name: "o/r" },
});

/** A wait on run 7 of o/r (repository id 42 when bound), reading GitHub without a gate. */
async function runWait(
	initial: Record<string, unknown>,
	extra: { conclusion?: GithubRunConclusion; repoId?: number; by?: string; now?: () => number } = {},
) {
	let tool: Tool | null = null;
	const f = await fixture({
		ports: { github: async () => tool as Tool },
		timing: { githubPollMs: extra.by ? 3_600_000 : 15 },
		...(extra.now ? { now: extra.now, tickMs: 20 } : {}),
	});
	const gh = fakeGh(f.dir, initial);
	tool = gh.tool;
	const event = {
		source: "github" as const,
		repo: "o/r",
		events: ["workflow_finished" as const],
		run: { id: 7, ...(extra.repoId ? { repoId: extra.repoId } : {}) },
		...(extra.conclusion ? { conclusion: extra.conclusion } : {}),
	};
	const id = await f.add(event, extra.by ? { frequency: { kind: "event", event, by: extra.by } } : {});
	const schedule = () => f.service.latest.schedules.find(schedule => schedule.id === id);
	return { f, gh, id, schedule };
}

describe("a GitHub run wait through the real core and fixture gh", () => {
	it("reads only its own run bound to the repository id, keeps waiting past a finish it does not want, and fires once on a rerun", async () => {
		const { f, gh, id, schedule } = await runWait(
			{
				"repos/o/r/actions/runs/7": actionsRun(7, 42, "in_progress", null),
				"repositories/42/actions/runs/7": actionsRun(7, 42, "in_progress", null),
				// Another run of the same workflow ("CI") that already failed: never this wait's event.
				"repos/o/r/actions/runs/8": actionsRun(8, 42, "completed", "failure"),
				"repos/o/r/actions/runs": { workflow_runs: [actionsRun(8, 42, "completed", "failure")] },
			},
			{ conclusion: "failure" },
		);
		const reads = (count: number) => until(() => expect(gh.calls.length).toBeGreaterThanOrEqual(count));
		await reads(2);
		// Asked once by name, then only by the repository id GitHub answered.
		expect(gh.calls[0]).toBe("repos/o/r/actions/runs/7");
		expect(new Set(gh.calls.slice(1))).toEqual(new Set(["repositories/42/actions/runs/7"]));
		// It finished, but not as the wait wants: still waiting.
		gh.answers["repositories/42/actions/runs/7"] = actionsRun(7, 42, "completed", "success", 1);
		await reads(gh.calls.length + 2);
		expect(f.launched).toEqual([]);
		expect(schedule()?.enabled).toBe(true);
		// A rerun (attempt 2 of the same run id) that failed: the wait's event, once.
		gh.answers["repositories/42/actions/runs/7"] = actionsRun(7, 42, "completed", "FAILURE", 2);
		await until(() => expect(f.launched).toHaveLength(1));
		expect(f.fired).toEqual([
			'GitHub Actions run 7 of workflow "CI" (attempt 2) in o/r (repository id 42) completed: failure: https://github.com/o/r/actions/runs/7',
		]);
		await until(() => expect(schedule()?.fired?.outcome).toBe("event_matched"));
		expect(schedule()?.enabled).toBe(false);
		const run = f.service.latest.runs.find(run => run.scheduleId === id);
		expect(run?.outcome).toBe("event_matched");
		expect(gh.calls.some(call => call.includes("/runs/8") || call.includes("runs?"))).toBe(false);
		// Spent: a relaunch starts no read and no run again.
		const before = gh.calls.length;
		await f.reopen();
		await f.service.command({ action: "get" });
		expect(f.launched).toHaveLength(1);
		expect(schedule()?.fired?.outcome).toBe("event_matched");
		expect(gh.calls.length).toBe(before);
	});

	it("never takes an answer for another repository as its run", async () => {
		const { f, gh } = await runWait(
			{
				"repositories/42/actions/runs/7": actionsRun(7, 99, "completed", "failure"),
			},
			{ repoId: 42 },
		);
		await until(() =>
			expect(f.log).toContain(
				"Routine: github o/r: run 7: GitHub answered run 7 of repository 99, not of repository 42",
			),
		);
		expect(gh.calls[0]).toBe("repositories/42/actions/runs/7");
		expect(f.launched).toEqual([]);
	});

	it("checks the run once more at its deadline and never claims a match it did not see", async () => {
		let now = Date.parse("2026-12-02T09:00:00Z");
		const { f, gh, id, schedule } = await runWait(
			{ "repositories/42/actions/runs/7": actionsRun(7, 42, "in_progress", null) },
			{ conclusion: "failure", repoId: 42, by: "2026-12-02T10:00:00Z", now: () => now },
		);
		await until(() => expect(gh.calls).toHaveLength(1));
		gh.answers["repositories/42/actions/runs/7"] = actionsRun(7, 42, "completed", "success");
		now = Date.parse("2026-12-02T10:00:30Z");
		await until(() => expect(f.launched).toHaveLength(1));
		// The deadline's own check read the run again, by its repository id.
		expect(gh.calls.length).toBeGreaterThanOrEqual(2);
		expect(new Set(gh.calls)).toEqual(new Set(["repositories/42/actions/runs/7"]));
		expect(f.launched[0]?.prompt).toContain(
			"Its deadline passed and the event did not come.\nIts last check: run 7 (attempt 1) concluded success, not failure",
		);
		expect(f.fired).toEqual([]);
		await until(() => expect(schedule()?.fired?.outcome).toBe("deadline_expired"));
		expect(f.service.latest.runs.find(run => run.scheduleId === id)?.outcome).toBe("deadline_expired");
	});
});
