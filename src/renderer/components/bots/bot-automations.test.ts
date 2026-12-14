import { describe, expect, it } from "vitest";
import type { Bot } from "../../../shared/bots";
import type { Schedule, ScheduleFrequency, ScheduleRun, SchedulesState } from "../../../shared/schedules";
import { botAutomations, spentAgentOnce } from "./bot-automations";

const bot = { id: "b", name: "Maple", folder: "/bot" } as Bot;
const once: ScheduleFrequency = { kind: "once", at: "2026-12-14T05:00:00.000Z" };
const wait: ScheduleFrequency = {
	kind: "event",
	event: { source: "files", path: "/bot" },
	by: "2026-12-14T05:00:00.000Z",
};
const runWait: ScheduleFrequency = {
	kind: "event",
	event: { source: "github", repo: "o/r", events: ["workflow_finished"], run: { id: 7 } },
};
const every: ScheduleFrequency = { kind: "interval", minutes: 60 };

function schedule(id: string, name: string, frequency: ScheduleFrequency, enabled: boolean): Schedule {
	return {
		id,
		name,
		prompt: "p",
		cwd: "/bot",
		frequency,
		model: null,
		autoApprove: false,
		enabled,
		createdAt: "2026-12-14T00:00:00.000Z",
	};
}

function run(scheduleId: string, status: ScheduleRun["status"]): ScheduleRun {
	return {
		id: `r-${scheduleId}`,
		scheduleId,
		trigger: "schedule",
		startedAt: "2026-12-14T05:00:00.000Z",
		endedAt: status === "running" ? null : "2026-12-14T05:01:00.000Z",
		status,
		exitCode: null,
		error: status === "failed" ? "model unreachable" : null,
	};
}

describe("spentAgentOnce", () => {
	it("is an agent's turned-off one-time start or wait whose newest run ended, however it ended", () => {
		for (const status of ["succeeded", "failed", "stopped", "skipped"] as const) {
			for (const frequency of [once, wait, runWait]) {
				expect(spentAgentOnce(schedule("s", "[agent] check", frequency, false), run("s", status))).toBe(true);
			}
		}
	});

	it("keeps the owner's own, an agent's repeating routine, one still to come, one running and one paused before it ran", () => {
		expect(spentAgentOnce(schedule("s", "Mine", once, false), run("s", "failed"))).toBe(false);
		expect(spentAgentOnce(schedule("s", "[agent] every", every, false), run("s", "failed"))).toBe(false);
		expect(spentAgentOnce(schedule("s", "[agent] later", once, true), run("s", "succeeded"))).toBe(false);
		expect(spentAgentOnce(schedule("s", "[agent] now", once, false), run("s", "running"))).toBe(false);
		expect(spentAgentOnce(schedule("s", "[agent] paused", once, false), undefined)).toBe(false);
	});
});

describe("botAutomations", () => {
	it("lists no agent alarm that ended and keeps every other routine with its state", () => {
		const state: SchedulesState = {
			paused: false,
			schedules: [
				schedule("failed", "[agent] failed", once, false),
				schedule("stopped", "[agent] stopped", once, false),
				schedule("missed", "[agent] missed", wait, false),
				schedule("running", "[agent] running", once, false),
				schedule("paused", "[agent] paused", once, false),
				schedule("later", "[agent] later", once, true),
				schedule("every", "[agent] every", every, true),
				schedule("mine", "Mine", once, false),
			],
			runs: [
				run("failed", "failed"),
				run("stopped", "stopped"),
				run("missed", "skipped"),
				run("running", "running"),
				run("every", "failed"),
				run("mine", "failed"),
			],
			nextRuns: { later: "2026-12-14T09:00:00.000Z", every: "2026-12-14T06:00:00.000Z" },
		};
		expect(botAutomations(bot, state).map(row => [row.schedule.id, row.state])).toEqual([
			["every", "failed"],
			["mine", "failed"],
			["running", "running"],
			["later", "scheduled"],
			["paused", "paused"],
		]);
	});
});
