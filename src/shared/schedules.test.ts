import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { type ScheduleDraft, scheduleDraftProblem } from "./schedules";

const draft: ScheduleDraft = {
	name: "Nightly review",
	prompt: "Review yesterday's commits",
	cwd: "/work/app",
	frequency: { kind: "daily", time: "09:30", days: [] },
	model: null,
	autoApprove: false,
	enabled: true,
};

describe("scheduleDraftProblem", () => {
	it("names the first field that keeps a draft from saving", () => {
		expect(scheduleDraftProblem(draft)).toBeNull();
		expect(scheduleDraftProblem({ ...draft, name: " " })).toBe("name");
		expect(scheduleDraftProblem({ ...draft, prompt: "" })).toBe("prompt");
		expect(scheduleDraftProblem({ ...draft, cwd: "relative/dir" })).toBe("cwd");
		expect(scheduleDraftProblem({ ...draft, cwd: "C:\\work" })).toBeNull();
		expect(scheduleDraftProblem({ ...draft, frequency: { kind: "interval", minutes: 2 } })).toBe("interval");
		expect(scheduleDraftProblem({ ...draft, frequency: { kind: "daily", time: "24:00", days: [] } })).toBe("time");
		expect(scheduleDraftProblem({ ...draft, frequency: { kind: "daily", time: "07:05", days: [7] } })).toBe("days");
	});

	it("answers every captured row as the core's copy does", () => {
		/** The rows the core's copy is held to (`crates/agentctl/src/schedules/rules.rs`), captured from this one. */
		const captured: { draftProblem: { draft: ScheduleDraft; problem?: string | null; throws?: true }[] } = JSON.parse(
			readFileSync(join(__dirname, "../../native/momo/crates/agentctl/src/schedules/captured.json"), "utf8"),
		);
		expect(captured.draftProblem.length).toBeGreaterThan(150);
		for (const row of captured.draftProblem) {
			const told = JSON.stringify(row.draft);
			if (row.throws) expect(() => scheduleDraftProblem(row.draft), told).toThrow(TypeError);
			else expect(scheduleDraftProblem(row.draft), told).toBe(row.problem);
		}
	});
});

describe("a GitHub run wait", () => {
	const wait = (event: Record<string, unknown>) =>
		({
			...draft,
			frequency: {
				kind: "event",
				event: { source: "github", repo: "o/r", events: ["workflow_finished"], ...event },
			},
		}) as ScheduleDraft;

	it("is one exact run, as the core's github_run_sound keeps it", () => {
		expect(scheduleDraftProblem(wait({ run: { id: 7, repoId: 42 }, conclusion: "failure" }))).toBeNull();
		expect(scheduleDraftProblem(wait({ run: { id: 7 } }))).toBeNull();
		for (const bad of [
			{ run: { id: 0 } },
			{ run: { id: 7.5 } },
			{ run: { id: 7, repoId: -1 } },
			{ run: { id: 7, name: "CI" } },
			{ run: { id: 7 }, conclusion: "red" },
			{ conclusion: "failure" },
			{ run: { id: 7 }, from: ["bob"] },
			{ run: { id: 7 }, events: ["ci_failure"] },
		])
			expect(scheduleDraftProblem(wait(bad)), JSON.stringify(bad)).toBe("event");
	});
});

it("keeps legacy schedules and accepts only local one-shot item wakes", () => {
	const followUp = { bot: "b", item: "i", generation: 0, version: 2 };
	const wake: ScheduleDraft = {
		...draft,
		wakeSession: "/sessions/a.jsonl",
		frequency: { kind: "event", event: { source: "files", path: "/work" } },
		routine: { kind: "normal", followUp },
	};
	expect(scheduleDraftProblem(JSON.parse(JSON.stringify(wake)))).toBeNull();
	expect(scheduleDraftProblem({ ...wake, frequency: { kind: "once", at: "2030-01-01T00:00:00Z" } })).toBeNull();
	for (const change of [
		{ wakeSession: undefined },
		{ precheck: "echo" },
		{ frequency: draft.frequency },
		{ device: "peer" },
	]) {
		expect(scheduleDraftProblem({ ...wake, ...change })).toBe("event");
	}
	for (const change of [
		{ generation: -1 },
		{ generation: 1.5 },
		{ generation: 2 ** 53 },
		{ version: 2 ** 32 },
		{ item: " " },
		{ bot: "" },
		{ extra: 1 },
	]) {
		expect(scheduleDraftProblem({ ...wake, routine: { kind: "normal", followUp: { ...followUp, ...change } } })).toBe(
			"event",
		);
	}
});
