/**
 * What a relaunch's restore reads from the journal beyond stock `restoreSession`
 * (resources/gui-bridge/restart-core.ts): background bash jobs the last process
 * started and never finished, the subagents it revived for a session whose own turn
 * stays idle, a goal that was still active when it ended, and a turn its exit record
 * calls finished although the model never answered its last message.
 */
import { describe, expect, it } from "vitest";
import {
	cutByEarlierStop,
	cutCalls,
	cutCallsLabel,
	goalActiveAtExit,
	interruptedJobs,
	type JournalEntry,
	journalEnd,
	RESTART_JOBS_MESSAGE,
	RESTART_SUBAGENTS_MESSAGE,
	RESTART_TURN_MESSAGE,
	requestCutAtExit,
	restartFollowUp,
	revivedSubagents,
	shutdownMarks,
	stoppedSubagents,
	turnCutBehindNotes,
	unsettledJobs,
} from "../../resources/gui-bridge/restart-core";

const exit: JournalEntry = { type: "custom", customType: "session_exit" };
const clear: JournalEntry = { type: "reset_boundary" };

function bashCall(id: string, command: string, intent?: string): JournalEntry {
	return {
		type: "message",
		message: {
			role: "assistant",
			content: [
				{
					type: "toolCall",
					id,
					name: "bash",
					arguments: { command, async: true, ...(intent ? { i: intent } : {}) },
				},
			],
		},
	};
}

function started(callId: string, jobId: string): JournalEntry {
	return {
		type: "message",
		message: {
			role: "toolResult",
			toolCallId: callId,
			content: [{ type: "text", text: `Backgrounded as job ${jobId}` }],
			details: { async: { state: "running", jobId, type: "bash" } },
		},
	};
}

function delivered(jobId: string): JournalEntry {
	return { type: "custom_message", customType: "async-result", details: { jobs: [{ jobId }] } };
}

describe("interruptedJobs", () => {
	/** This process started at 10:00:00; `before` stamps entries the replaced processes journaled. */
	const startedAt = Date.parse("2026-10-17T10:00:00.000Z");
	const replaced = (...entries: JournalEntry[]): JournalEntry[] =>
		entries.map(entry => ({ ...entry, timestamp: "2026-10-17T09:59:00.000Z" }));
	const now = (entry: JournalEntry): JournalEntry => ({ ...entry, timestamp: "2026-10-17T10:00:01.000Z" });

	it("names the background bash jobs the last process left unfinished, with their commands", () => {
		const branch = replaced(
			bashCall("c1", "sleep 40; echo a"),
			started("c1", "bg_1"),
			bashCall("c2", "make"),
			started("c2", "bg_2"),
			delivered("bg_2"),
			exit,
		);
		expect(interruptedJobs(branch, startedAt)).toEqual([{ id: "bg_1", command: "sleep 40; echo a" }]);
	});

	it("only names or reattaches jobs started after the last /clear", () => {
		const branch = replaced(
			clear,
			bashCall("old", "old command"),
			started("old", "bg_1"),
			clear,
			bashCall("new", "new command"),
			started("new", "bg_2"),
		);
		expect(interruptedJobs(branch, startedAt)).toEqual([{ id: "bg_2", command: "new command" }]);
		expect(unsettledJobs(branch)).toEqual([{ id: "bg_2", command: "new command", toolCallId: "new" }]);
	});

	it("treats a job a wait report settled as finished", () => {
		const report: JournalEntry = {
			type: "message",
			message: {
				role: "toolResult",
				toolCallId: "w",
				content: [{ type: "text", text: "### bg_1 [bash] — completed" }],
			},
		};
		expect(interruptedJobs(replaced(bashCall("c1", "x"), started("c1", "bg_1"), report, exit), startedAt)).toEqual(
			[],
		);
	});

	it("needs no session_exit: stock journals none for a SIGKILL, and not always when its stdin closes", () => {
		const aborted: JournalEntry = { type: "message", message: { role: "assistant" } };
		const branch = [...replaced(bashCall("c1", "sleep 60"), started("c1", "bg_1"), aborted), now(aborted)];
		expect(interruptedJobs(branch, startedAt)).toEqual([{ id: "bg_1", command: "sleep 60" }]);
		// This process's own jobs are not the restart's.
		expect(interruptedJobs([now(bashCall("c1", "x")), now(started("c1", "bg_1"))], startedAt)).toEqual([]);
	});

	it("leaves out an older life before the second-to-last exit, and a job an earlier relaunch already named", () => {
		const older = [bashCall("c1", "old"), started("c1", "bg_1"), exit];
		expect(
			interruptedJobs(replaced(...older, bashCall("c2", "new"), started("c2", "bg_1"), exit), startedAt),
		).toEqual([{ id: "bg_1", command: "new" }]);
		const named: JournalEntry = { type: "custom_message", customType: RESTART_JOBS_MESSAGE, content: "- bg_1: `x`" };
		expect(interruptedJobs(replaced(bashCall("c1", "x"), started("c1", "bg_1"), named), startedAt)).toEqual([]);
	});

	it("carries the intent the agent gave the call, so the agent can judge whether the job is still needed", () => {
		const branch = replaced(bashCall("c1", "gh run watch 1", "Watch release CI"), started("c1", "bg_1"), exit);
		expect(interruptedJobs(branch, startedAt)).toEqual([
			{ id: "bg_1", command: "gh run watch 1", intent: "Watch release CI" },
		]);
		// A blank intent is no intent.
		expect(interruptedJobs(replaced(bashCall("c1", "x", "  "), started("c1", "bg_1"), exit), startedAt)).toEqual([
			{ id: "bg_1", command: "x" },
		]);
	});

	it("counts a notice the new wording named as settled, so one restart never names a job twice", () => {
		const named: JournalEntry = {
			type: "custom_message",
			customType: RESTART_JOBS_MESSAGE,
			content: restartFollowUp([{ id: "bg_7", command: "x", intent: "Watch" }], [])?.content,
		};
		expect(interruptedJobs(replaced(bashCall("c1", "x"), started("c1", "bg_7"), named), startedAt)).toEqual([]);
	});
});

describe("unsettledJobs", () => {
	it("finds a job still unsettled two relaunches later, with its call, and drops it once its result arrived", () => {
		const branch = [bashCall("c1", "make", "Build"), started("c1", "bg_1"), exit, exit, exit];
		expect(unsettledJobs(branch)).toEqual([{ id: "bg_1", command: "make", intent: "Build", toolCallId: "c1" }]);
		expect(unsettledJobs([...branch, delivered("bg_1")])).toEqual([]);
	});
});

describe("revivedSubagents", () => {
	const spawn = (tasks: Array<{ name: string; task: string }>): JournalEntry => ({
		type: "message",
		message: {
			role: "assistant",
			content: [{ type: "toolCall", id: "t1", name: "task", arguments: { i: "Delegating", tasks } }],
		},
	});

	it("names each revived subagent with its assignment's Title: line, else its first line, from the latest task call", () => {
		const branch = [
			spawn([{ name: "Release", task: "Title: old title\nbody" }]),
			spawn([
				{ name: "Release", task: "Title: v0.38.0 배포\n\n1. Integrate the branch" },
				{ name: "Scout", task: "Find the flaky test\nthen report" },
			]),
		];
		expect(revivedSubagents(branch, ["Release", "Scout", "Nested"])).toEqual([
			{ id: "Release", intent: "v0.38.0 배포" },
			{ id: "Scout", intent: "Find the flaky test" },
			// A child of a subagent was not spawned by this session: its id alone.
			{ id: "Nested" },
		]);
	});

	it("keeps a long first line to one short list line", () => {
		const [agent] = revivedSubagents([spawn([{ name: "Long", task: "x".repeat(300) }])], ["Long"]);
		expect(agent?.intent).toHaveLength(120);
		expect(agent?.intent?.endsWith("…")).toBe(true);
	});
});

// 7 Nov 2026: an omp died with four background `task` subagents running in their worktrees; stock does not revive an
// isolated one, and nothing named them to the agent, so their work stayed half done until a person noticed.
describe("stoppedSubagents", () => {
	const startedAt = Date.parse("2026-11-07T06:02:55.000Z");
	const earlier = (entry: JournalEntry): JournalEntry => ({ ...entry, timestamp: "2026-11-07T06:00:30.000Z" });
	const spawn: JournalEntry = earlier({
		type: "message",
		message: {
			role: "assistant",
			content: [
				{
					type: "toolCall",
					id: "t1",
					name: "task",
					arguments: {
						tasks: [
							{ name: "CalStoreFix", task: "Title: 캘린더 저장 고치기\nbody" },
							{ name: "SelectedRow", task: "Fix the selected row" },
							{ name: "PerfShip", task: "Ship the perf fix" },
						],
					},
				},
			],
		},
	});
	const backgrounded = (
		progress: Array<{ id: string; status: string }>,
		state = "running",
		type = "task",
	): JournalEntry =>
		earlier({
			type: "message",
			message: {
				role: "toolResult",
				toolCallId: "t1",
				details: { progress, async: { state, jobId: progress[0]?.id ?? "", type } },
			},
		});
	const result = backgrounded([
		{ id: "CalStoreFix", status: "running" },
		{ id: "SelectedRow", status: "pending" },
		{ id: "PerfShip", status: "running" },
	]);

	it("does not suggest restarting tasks cancelled by /clear", () => {
		expect(stoppedSubagents([spawn, result, earlier(clear)], startedAt, [])).toEqual([]);
		expect(revivedSubagents([spawn, clear], ["CalStoreFix"])).toEqual([{ id: "CalStoreFix" }]);
	});

	it("names the background subagents the dead process left running that the restore did not revive", () => {
		const branch = [spawn, result, earlier(delivered("PerfShip"))];
		expect(stoppedSubagents(branch, startedAt, ["SelectedRow"])).toEqual([
			{ id: "CalStoreFix", intent: "캘린더 저장 고치기" },
		]);
	});

	it("leaves out a blocking spawn that finished in the call, this process's own spawns, and a bash job", () => {
		const mixed = backgrounded([
			{ id: "CalStoreFix", status: "completed" },
			{ id: "SelectedRow", status: "running" },
		]);
		expect(stoppedSubagents([spawn, mixed], startedAt, [])).toEqual([
			{ id: "SelectedRow", intent: "Fix the selected row" },
		]);
		const own = { ...result, timestamp: "2026-11-07T06:03:00.000Z" };
		expect(stoppedSubagents([spawn, own], startedAt, [])).toEqual([]);
		expect(
			stoppedSubagents([spawn, backgrounded([{ id: "bg_1", status: "running" }], "running", "bash")], startedAt, []),
		).toEqual([]);
	});

	it("names a subagent once: an earlier restart's notice settled it", () => {
		const followUp = restartFollowUp([], [], "idle", [{ id: "CalStoreFix" }]);
		const named: JournalEntry = earlier({
			type: "custom_message",
			customType: RESTART_JOBS_MESSAGE,
			content: followUp?.content,
		});
		expect(stoppedSubagents([spawn, result, named], startedAt, ["SelectedRow", "PerfShip"])).toEqual([]);
	});
});

describe("restartFollowUp", () => {
	it("says nothing when the restart left nothing to tell", () => {
		expect(restartFollowUp([], [])).toBeUndefined();
	});

	it("names what the session's commands left running only to a turn that goes on, never starting one for it", () => {
		const processes = {
			running: [{ pid: 4321, name: "next-server", outputClosed: "closed" as const }],
			ended: [],
		};
		expect(restartFollowUp([], [], "idle", [], processes)).toBeUndefined();
		const followUp = restartFollowUp([], [], "restored", [], processes);
		expect(followUp?.content).toContain("- 4321 next-server; output path closed (peer closed)");
		// The transcript shows no line for it: no job, subagent or cut turn.
		expect(followUp?.details).toEqual({ jobs: [] });
	});

	it("says only what was seen of a closed output path: a peer still open is never called gone", () => {
		const processes = {
			running: [{ pid: 7, name: "node", outputClosed: "open" as const, cpu: { percent: 0, seconds: 3 } }],
			ended: [],
		};
		const content = restartFollowUp([], [], "restored", [], processes)?.content ?? "";
		expect(content).toContain("- 7 node; output path closed (peer open); 0% of a core for 3 s");
		expect(content).not.toMatch(/nowhere to go|reader (is )?gone|no reader|stopped with the restart/);
	});

	it("names each stopped job with its intent first, then its command, and asks for a quiet re-run of what is needed", () => {
		const followUp = restartFollowUp(
			[
				{ id: "bg_1", command: "npm test" },
				{ id: "bg_2", command: "gh run watch 1", intent: "Watch release CI" },
			],
			[],
		);
		expect(followUp?.customType).toBe(RESTART_JOBS_MESSAGE);
		const lines = followUp?.content.split("\n") ?? [];
		expect(lines[1]).toBe("- bg_1: `npm test`");
		expect(lines[2]).toBe("- bg_2: Watch release CI — `gh run watch 1`");
		expect(followUp?.content).toMatch(/only the jobs the work still needs/);
		expect(followUp?.content).toMatch(/Say nothing about the restart/);
	});

	it("gives the transcript only ids and intents, never a command", () => {
		const details = restartFollowUp(
			[
				{ id: "bg_1", command: "secret --token=abc" },
				{ id: "bg_2", command: "y", intent: "Watch release CI" },
			],
			[],
		)?.details;
		expect(details).toEqual({ jobs: [{ id: "bg_1" }, { id: "bg_2", intent: "Watch release CI" }] });
		expect(JSON.stringify(details)).not.toContain("secret");
	});

	it("tells an idle session which subagents work again: check them, tell the user briefly, keep supervising, no restart talk", () => {
		const followUp = restartFollowUp([], [{ id: "Release", intent: "v0.38.0 배포" }, { id: "Nested" }]);
		expect(followUp?.customType).toBe(RESTART_SUBAGENTS_MESSAGE);
		const lines = followUp?.content.split("\n") ?? [];
		expect(lines[1]).toBe("- Release: v0.38.0 배포");
		expect(lines[2]).toBe("- Nested");
		expect(followUp?.content).toMatch(/tell the user in a sentence or two what is still in progress/);
		expect(followUp?.content).toMatch(/keep supervising/);
		expect(followUp?.content).toMatch(/Say nothing about the restart/);
		expect(followUp?.details).toEqual({
			jobs: [],
			subagents: [{ id: "Release", intent: "v0.38.0 배포" }, { id: "Nested" }],
		});
	});

	it("folds stopped jobs and revived subagents into one follow-up, so the session gets one turn", () => {
		const followUp = restartFollowUp([{ id: "bg_1", command: "make" }], [{ id: "Scout" }]);
		expect(followUp?.customType).toBe(RESTART_JOBS_MESSAGE);
		expect(followUp?.content).toContain("- bg_1: `make`");
		expect(followUp?.content).toContain("- Scout");
		expect(followUp?.details).toEqual({ jobs: [{ id: "bg_1" }], subagents: [{ id: "Scout" }] });
	});

	it("continues a turn the restart cut off, alone or with jobs and subagents, in one message", () => {
		const turn = restartFollowUp([], [], "cut");
		expect(turn?.customType).toBe(RESTART_TURN_MESSAGE);
		expect(turn?.content).toMatch(/cut your turn off/);
		expect(turn?.content).toMatch(/Say nothing about the restart/);
		expect(turn?.details).toEqual({ jobs: [], turn: true });
		const all = restartFollowUp([{ id: "bg_1", command: "make" }], [{ id: "Scout" }], "cut");
		expect(all?.customType).toBe(RESTART_JOBS_MESSAGE);
		expect(all?.content).toMatch(/cut your turn off/);
		expect(all?.details).toEqual({ jobs: [{ id: "bg_1" }], subagents: [{ id: "Scout" }], turn: true });
	});

	// 27 Oct 2026: stock restored the parent's turn (its `wait` reran) and revived four subagents whose first requests
	// took 1.5-5 minutes; the parent heard nothing of them and the work looked stalled.
	it("tells a turn stock restored which subagents work again and that their first answer can take minutes", () => {
		const followUp = restartFollowUp([], [{ id: "Release", intent: "v0.38.0 배포" }], "restored");
		expect(followUp?.customType).toBe(RESTART_SUBAGENTS_MESSAGE);
		expect(followUp?.content).toContain("- Release: v0.38.0 배포");
		expect(followUp?.content).toMatch(/several minutes/);
		expect(followUp?.content).toMatch(/keep supervising/i);
		expect(followUp?.content).not.toMatch(/cut your turn off|tell the user/);
		expect(followUp?.details).toEqual({ jobs: [], subagents: [{ id: "Release", intent: "v0.38.0 배포" }] });
	});

	it("names the subagents the restart stopped for good, so the agent starts again only what the work still needs", () => {
		const followUp = restartFollowUp([], [], "idle", [{ id: "CalStoreFix", intent: "캘린더 저장 고치기" }]);
		expect(followUp?.customType).toBe(RESTART_JOBS_MESSAGE);
		expect(followUp?.content).toContain("- CalStoreFix: 캘린더 저장 고치기");
		expect(followUp?.content).toMatch(/did not come back/);
		expect(followUp?.content).toMatch(/Say nothing about the restart/);
		// The transcript's muted line counts them with the stopped jobs, by id and intent.
		expect(followUp?.details).toEqual({ jobs: [{ id: "CalStoreFix", intent: "캘린더 저장 고치기" }] });
	});
});

describe("turnCutBehindNotes", () => {
	/** The relaunch started at 05:31:52; the entries before were journaled by the 0.48.0 process the update quit. */
	const startedAt = Date.parse("2026-10-21T05:31:52.000Z");
	const at = (time: string) => `2026-10-21T${time}Z`;
	const wait: JournalEntry = {
		type: "message",
		timestamp: at("05:29:49.735"),
		message: { role: "assistant", stopReason: "toolUse" },
	};
	const exitPending: JournalEntry = {
		type: "custom",
		customType: "session_exit",
		timestamp: at("05:31:45.866"),
		data: { reason: "dispose", kind: "normal", pendingToolCalls: [{ toolName: "wait" }] },
	};
	const abortedResult: JournalEntry = {
		type: "message",
		timestamp: at("05:31:45.955"),
		message: { role: "toolResult" },
	};
	const aborted: JournalEntry = {
		type: "message",
		timestamp: at("05:31:45.979"),
		message: { role: "assistant", stopReason: "aborted" },
	};
	const evalState: JournalEntry = {
		type: "custom_message",
		customType: "eval-state-context",
		timestamp: at("05:31:53.031"),
	};
	// A report the bridge handed the session once the abort left it idle (the parent tab of the incident).
	const mail: JournalEntry = { type: "custom_message", customType: "momo.mail", timestamp: at("05:31:46.016") };
	// A follow-up stock had queued since an earlier relaunch, journaled with its old timestamp at the abort (a child).
	const staleFollowUp: JournalEntry = {
		type: "custom_message",
		customType: "momo-restart-jobs",
		timestamp: "2026-10-20T22:51:25.257Z",
	};
	const cut = [wait, exitPending, abortedResult, aborted];

	it("finds the v0.49.0 update's two journals: an aborted turn with a custom message after it", () => {
		expect(turnCutBehindNotes([...cut, mail, evalState], startedAt)).toBe(true);
		expect(turnCutBehindNotes([...cut, staleFollowUp], startedAt)).toBe(true);
	});

	it("leaves to stock's retry an aborted turn with only its startup eval snapshot after it", () => {
		expect(turnCutBehindNotes(cut, startedAt)).toBe(false);
		expect(turnCutBehindNotes([...cut, evalState], startedAt)).toBe(false);
	});

	it("leaves alone a turn that ended, one someone answered, and one this process aborted", () => {
		const answered: JournalEntry = { ...aborted, message: { role: "assistant", stopReason: "stop" } };
		expect(turnCutBehindNotes([wait, abortedResult, answered, mail], startedAt)).toBe(false);
		const typed: JournalEntry = { type: "message", timestamp: at("05:32:17.847"), message: { role: "user" } };
		expect(turnCutBehindNotes([...cut, mail, typed], startedAt)).toBe(false);
		const late: JournalEntry = { ...aborted, timestamp: at("05:32:00.000") };
		expect(turnCutBehindNotes([wait, abortedResult, late, mail], startedAt)).toBe(false);
	});

	it("never sends a restart follow-up for a turn cleared before the quit", () => {
		expect(turnCutBehindNotes([...cut, mail, clear, evalState], startedAt)).toBe(false);
		expect(turnCutBehindNotes([...cut, clear, mail], startedAt)).toBe(false);
		expect(turnCutBehindNotes([clear, ...cut, mail], startedAt)).toBe(true);
	});

	it("counts a failed reply like an aborted one", () => {
		const failed: JournalEntry = { ...aborted, message: { role: "assistant", stopReason: "error" } };
		expect(turnCutBehindNotes([wait, abortedResult, failed, mail], startedAt)).toBe(true);
	});
});

describe("shutdownMarks", () => {
	/** The relaunch started at 14:50:00; the parent's dispose journaled its exit at 14:48:11.385 (the 24 Oct 2026 repro). */
	const startedAt = Date.parse("2026-10-24T14:50:00.000Z");
	const at = (time: string) => `2026-10-24T${time}Z`;
	const parentExit: JournalEntry = {
		type: "custom",
		customType: "session_exit",
		timestamp: at("14:48:11.385"),
		data: { reason: "dispose", kind: "normal", pendingToolCalls: [{ toolName: "wait" }] },
	};
	const parentReply: JournalEntry = {
		type: "message",
		timestamp: at("14:47:51.481"),
		message: { role: "assistant" },
	};
	const parent = [parentReply, parentExit];
	const call: JournalEntry = {
		type: "message",
		timestamp: at("14:48:07.384"),
		message: { role: "assistant", stopReason: "toolUse" },
	};
	const abortedResult: JournalEntry = {
		type: "message",
		timestamp: at("14:48:11.396"),
		message: { role: "toolResult" },
	};
	const aborted: JournalEntry = {
		type: "message",
		timestamp: at("14:48:11.442"),
		message: { role: "assistant", stopReason: "aborted" },
	};
	const ownExit: JournalEntry = {
		type: "custom",
		customType: "session_exit",
		timestamp: at("14:48:11.445"),
		data: { reason: "dispose", kind: "normal" },
	};
	/** What a relaunch builds stock's record from: the transcript without the stop's marks. */
	const withoutMarks = (entries: JournalEntry[], journal = parent) => {
		const marks = shutdownMarks(entries, journal, startedAt);
		return marks.length === 0 ? undefined : entries.filter((_, index) => !marks.includes(index));
	};

	it("finds the transcript a graceful stop parked: an aborted reply after the parent's exit, then its own exit", () => {
		expect(withoutMarks([call, abortedResult, aborted, ownExit])).toEqual([call, abortedResult]);
		expect(withoutMarks([call, abortedResult, aborted])).toEqual([call, abortedResult]);
	});

	// 26 Oct 2026, v0.75.2 → v0.75.3: the app went away under omp, whose stdout-disconnect quit journaled each
	// subagent's exit as `manual` from a few ms before the parent's, while each waited for its model's answer.
	it("finds a subagent the app's going away cut while it waited for its model: its own exit, an abort after or none", () => {
		const parentQuit: JournalEntry = {
			...parentExit,
			data: { reason: "manual", kind: "normal", pendingToolCalls: [{ toolName: "wait" }] },
		};
		const result: JournalEntry = { type: "message", timestamp: at("14:46:07.000"), message: { role: "toolResult" } };
		const quit: JournalEntry = {
			...ownExit,
			timestamp: at("14:48:11.362"),
			data: { reason: "manual", kind: "normal" },
		};
		const lateAbort: JournalEntry = { ...aborted, timestamp: at("14:48:11.400") };
		expect(withoutMarks([call, result, quit], [parentReply, parentQuit])).toEqual([call, result]);
		expect(withoutMarks([call, result, quit, lateAbort], [parentReply, parentQuit])).toEqual([call, result]);
	});

	it("leaves an exit of an earlier stop: the subagent sat cut since a relaunch that did not revive it", () => {
		const earlierQuit: JournalEntry = {
			...ownExit,
			timestamp: at("12:00:00.000"),
			data: { reason: "manual", kind: "normal" },
		};
		expect(withoutMarks([call, abortedResult, earlierQuit])).toBeUndefined();
	});

	it("leaves a reply that is not an abort: a finished turn, a failure, a cut tool call", () => {
		const finished: JournalEntry = { ...aborted, message: { role: "assistant", stopReason: "stop" } };
		const failed: JournalEntry = { ...aborted, message: { role: "assistant", stopReason: "error" } };
		expect(withoutMarks([call, abortedResult, finished, ownExit])).toEqual([call, abortedResult, finished]);
		expect(withoutMarks([call, abortedResult, failed])).toBeUndefined();
		expect(withoutMarks([call, abortedResult])).toBeUndefined();
		expect(withoutMarks([])).toBeUndefined();
	});

	it("leaves an abort that came before the parent's exit: the parent cancelled the job, or a limit ran out", () => {
		const cancelled: JournalEntry = { ...aborted, timestamp: at("14:31:02.000") };
		expect(withoutMarks([call, abortedResult, cancelled])).toBeUndefined();
	});

	it("leaves an abort this process made, and a parent that journaled no exit of the processes it replaced", () => {
		const late: JournalEntry = { ...aborted, timestamp: at("14:51:00.000") };
		expect(withoutMarks([call, abortedResult, late])).toBeUndefined();
		expect(withoutMarks([call, abortedResult, aborted], [parentReply])).toBeUndefined();
		const ownLife: JournalEntry = { ...parentExit, timestamp: at("14:51:30.000") };
		expect(withoutMarks([call, abortedResult, aborted], [ownLife])).toBeUndefined();
	});

	it("reads the parent's last exit before this process: an earlier relaunch's exit does not date a newer abort", () => {
		const earlier: JournalEntry = { ...parentExit, timestamp: at("12:00:00.000") };
		expect(withoutMarks([call, abortedResult, aborted], [earlier, ...parent])).toEqual([call, abortedResult]);
		const next: JournalEntry = { ...parentExit, timestamp: at("14:49:00.000") };
		expect(withoutMarks([call, abortedResult, aborted], [...parent, next])).toBeUndefined();
	});
});

// 30 Oct 2026: a background subagent the parent's omp restart (SIGTERM, 29 Oct 20:33:27) cut 12 s after it started was
// revived by the 30 Oct 06:37:02 relaunch, ten hours on, after three relaunches that ran no restore for the idle
// session and a replacement subagent that had finished its work. Stock's restore revives every restorable subagent of a
// session, whatever its age, so the bridge closes the ones an earlier stop cut.
describe("cutByEarlierStop", () => {
	const startedAt = Date.parse("2026-10-30T06:37:00.000Z");
	const at = (time: string, day = "30") => `2026-10-${day}T${time}Z`;
	const exitOf = (time: string, reason = "dispose", day = "30", kind = "normal"): JournalEntry => ({
		type: "custom",
		customType: "session_exit",
		timestamp: at(time, day),
		data: { reason, kind },
	});
	const message = (time: string, role: string, day = "30", stopReason?: string): JournalEntry => ({
		type: "message",
		timestamp: at(time, day),
		message: { role, ...(stopReason ? { stopReason } : {}) },
	});
	/** The subagent the SIGTERM cut: a tool result nothing answered, then its own exit 5 ms before the parent's. */
	const sigtermCut = [message("20:33:27.037", "toolResult", "29"), exitOf("20:33:27.734", "sigterm", "29", "signal")];
	/** The parent's journal as the real session shows it: that exit, a quiet process, then days of work. */
	const parent = [
		message("20:33:27.661", "assistant", "29", "stop"),
		exitOf("20:33:27.739", "sigterm", "29", "signal"),
		exitOf("21:03:02.572", "dispose", "29"),
		message("21:06:31.902", "user", "29"),
		message("04:22:00.000", "assistant"),
		exitOf("04:22:58.959"),
		message("05:43:00.000", "assistant"),
		exitOf("05:43:06.110"),
		message("06:33:09.168", "user"),
		exitOf("06:36:51.048"),
		message("06:36:51.097", "assistant", "30", "aborted"),
	];

	it("finds the subagent a stop cut that the session has gone on past: a later turn after its exit", () => {
		expect(cutByEarlierStop(sigtermCut, parent, startedAt)).toBe(true);
	});

	it("leaves the subagent the last stop cut, whether the parent exited cleanly or was killed", () => {
		const lastStop = [message("06:30:00.000", "toolResult"), exitOf("06:36:51.020", "dispose")];
		expect(cutByEarlierStop(lastStop, parent, startedAt)).toBe(false);
		// SIGKILL: no exit of the subagent's, nor of the parent's last process; its calls went on until the kill.
		const killed = parent.slice(0, -2);
		expect(cutByEarlierStop([message("06:30:00.000", "toolResult")], killed, startedAt)).toBe(false);
		// Waiting for its model since long before the stop (the app going away under omp): no exit of its own.
		expect(cutByEarlierStop([message("05:50:00.000", "toolResult")], parent, startedAt)).toBe(false);
	});

	it("leaves the stop's own late records alone: an aborted reply and a second exit within a minute of the first", () => {
		const quit = [
			message("06:20:00.000", "assistant"),
			exitOf("06:36:51.048"),
			message("06:36:56.521", "assistant", "30", "aborted"),
			exitOf("06:37:00.100", "sigterm", "30", "signal"),
		];
		expect(cutByEarlierStop([message("06:36:40.000", "toolResult")], quit, startedAt)).toBe(false);
	});

	it("leaves a subagent the session has not gone on past: the next relaunch that follows the stop", () => {
		const stop = [message("04:00:00.000", "assistant"), exitOf("04:22:58.959")];
		expect(cutByEarlierStop([message("04:22:58.900", "toolResult")], stop, startedAt)).toBe(false);
	});

	it("leaves a subagent this process runs, a parent with no exit, and a transcript with no time", () => {
		expect(cutByEarlierStop([...sigtermCut, message("06:37:05.000", "assistant")], parent, startedAt)).toBe(false);
		expect(cutByEarlierStop(sigtermCut, [message("21:06:31.902", "user", "29")], startedAt)).toBe(false);
		expect(cutByEarlierStop([{ type: "message", message: { role: "toolResult" } }], parent, startedAt)).toBe(false);
		expect(cutByEarlierStop([], parent, startedAt)).toBe(false);
	});

	it("does not count what this process wrote", () => {
		const own = [...parent.slice(0, 2), message("06:37:30.000", "user")];
		expect(cutByEarlierStop(sigtermCut, own, startedAt)).toBe(false);
	});
});

// 2 Nov 2026 (v0.94.0 → v0.94.1 automatic update): the swap took the app away while two subagents were in a `bash`
// and a `wait` call; their transcripts end on a `manual` exit naming the call. The restart note says what each was doing.
describe("cutCalls", () => {
	const exitWith = (pendingToolCalls?: unknown[]): JournalEntry => ({
		type: "custom",
		customType: "session_exit",
		data: { reason: "manual", kind: "normal", ...(pendingToolCalls ? { pendingToolCalls } : {}) },
	});
	const streamFast = [
		bashCall("toolu_1", "godot --headless -s stream_probe.gd", "probing the stream"),
		{ type: "custom", customType: "tool_execution_start" },
		exitWith([
			{
				toolName: "bash",
				toolCallId: "toolu_1",
				args: { command: "godot --headless -s stream_probe.gd", timeout: 900 },
				intent: "probing the stream",
			},
		]),
	];
	const closed = (error: boolean): JournalEntry[] => [
		{ type: "message", message: { role: "toolResult", toolCallId: "toolu_1", isError: error, content: [] } },
		{ type: "message", message: { role: "assistant", stopReason: "aborted", content: [] } },
	];

	it("names the calls the last stop cut, before and after the records that close the turn", () => {
		expect(cutCalls(streamFast)).toEqual([{ name: "bash", intent: "probing the stream" }]);
		expect(cutCalls([...streamFast, ...closed(true)])).toEqual([{ name: "bash", intent: "probing the stream" }]);
		// LayoutSplit: a `wait` whose intent is only in its arguments.
		expect(cutCalls([exitWith([{ toolName: "wait", args: { i: "waiting for bg_25" } }])])).toEqual([
			{ name: "wait", intent: "waiting for bg_25" },
		]);
		expect(cutCallsLabel(cutCalls(streamFast))).toBe("bash: probing the stream");
	});

	it("names nothing when the transcript went on after the exit, or the exit cut no call", () => {
		expect(cutCalls([...streamFast, ...closed(false)])).toEqual([]);
		expect(cutCalls([...streamFast, { type: "message", message: { role: "user", content: "go on" } }])).toEqual([]);
		expect(cutCalls([...streamFast, exitWith()])).toEqual([]);
		expect(cutCalls([bashCall("toolu_1", "ls")])).toEqual([]);
		expect(cutCallsLabel([])).toBeUndefined();
	});
});

describe("goalActiveAtExit", () => {
	/** This process started at 10:00:00; the entries before were journaled by the processes it replaced. */
	const startedAt = Date.parse("2026-10-17T10:00:00.000Z");
	const mode = (value: string, time: string): JournalEntry => ({
		type: "mode_change",
		mode: value,
		timestamp: `2026-10-17T${time}.000Z`,
	});
	const aborted: JournalEntry = {
		type: "message",
		message: { role: "assistant" },
		timestamp: "2026-10-17T09:59:58.000Z",
	};

	it("is true when the last mode the earlier processes journaled was an active goal", () => {
		expect(goalActiveAtExit([mode("goal", "09:59:50"), exit], startedAt)).toBe(true);
		expect(goalActiveAtExit([mode("goal", "09:59:50"), mode("goal_paused", "09:59:55"), exit], startedAt)).toBe(
			false,
		);
		// This process's startup pause does not count.
		expect(goalActiveAtExit([mode("goal", "09:59:50"), exit, mode("goal_paused", "10:00:01")], startedAt)).toBe(true);
	});

	it("needs no session_exit: stock journals only the aborted turn when its client closes stdin, nothing on SIGKILL", () => {
		expect(goalActiveAtExit([mode("goal", "09:59:50"), aborted, mode("goal_paused", "10:00:01")], startedAt)).toBe(
			true,
		);
		expect(goalActiveAtExit([mode("goal_paused", "09:59:50"), aborted], startedAt)).toBe(false);
		expect(goalActiveAtExit([mode("goal", "10:00:02")], startedAt)).toBe(false);
	});
});

describe("requestCutAtExit", () => {
	/** This process started at 10:00:00; entries stamped before it were journaled by the process it replaced. */
	const startedAt = Date.parse("2026-10-19T11:04:33.000Z");
	const at = (time: string) => `2026-10-19T${time}Z`;
	const user: JournalEntry = { type: "message", timestamp: at("11:03:21.851"), message: { role: "user" } };
	const call: JournalEntry = {
		type: "message",
		timestamp: at("11:04:29.649"),
		message: { role: "assistant", stopReason: "toolUse" },
	};
	const result: JournalEntry = { type: "message", timestamp: at("11:04:30.737"), message: { role: "toolResult" } };
	const cleanExit = (pendingToolCalls?: unknown[], time = "11:04:30.877"): JournalEntry => ({
		type: "custom",
		customType: "session_exit",
		timestamp: at(time),
		data: { reason: "dispose", kind: "normal", ...(pendingToolCalls ? { pendingToolCalls } : {}) },
	});

	it("finds the v0.41.0 update restart's journal: a bash result, a clean exit record, nothing after", () => {
		const exitRecord = cleanExit();
		expect(requestCutAtExit([user, call, result, exitRecord], startedAt)).toEqual({ exit: exitRecord });
		// What this process journals at startup (a prompt origin, a model change) is no answer.
		const digest: JournalEntry = {
			type: "custom",
			customType: "system-prompt-digest",
			timestamp: at("11:05:23.000"),
		};
		expect(requestCutAtExit([user, call, result, exitRecord, digest], startedAt)).toEqual({ exit: exitRecord });
	});

	it("judges a clean exit only against messages since /clear", () => {
		const record = cleanExit();
		expect(requestCutAtExit([user, clear, record], startedAt)).toBeUndefined();
		expect(requestCutAtExit([user, record, clear], startedAt)).toBeUndefined();
		expect(requestCutAtExit([clear, user, record], startedAt)).toEqual({ exit: record });
		expect(journalEnd([user, clear, record])).toBe("no message, exit normal");
	});

	it("finds a prompt the model never answered before a clean exit record", () => {
		const exitRecord = cleanExit();
		expect(requestCutAtExit([user, exitRecord], startedAt)).toEqual({ exit: exitRecord });
	});

	// Main ci on eda2f800, omp 18.18.2: the dying turn's own aborted reply (and a tool's aborted result) now reaches the
	// journal after the exit, and stock's restore reads that terminal reply as a turn that ended.
	describe("with the dying turn's aborted reply after the exit", () => {
		const aborted: JournalEntry = {
			type: "message",
			timestamp: at("11:04:30.980"),
			message: { role: "assistant", stopReason: "aborted", errorMessage: "Request was aborted" },
		};

		it("finds a prompt journaled as the process ended, then the aborted reply", () => {
			const exitRecord = cleanExit();
			expect(requestCutAtExit([exitRecord, user, aborted], startedAt)).toEqual({ exit: exitRecord, abort: aborted });
		});

		it("finds an aborted tool result, then the aborted reply, with the tool still pending at the exit", () => {
			const exitRecord = cleanExit([{ toolName: "wait" }]);
			const abortedResult: JournalEntry = { ...result, timestamp: at("11:04:30.950") };
			expect(requestCutAtExit([user, call, exitRecord, abortedResult, aborted], startedAt)).toEqual({
				exit: exitRecord,
				abort: aborted,
			});
		});

		it("leaves a turn the aborted reply closed after a reply that already ended its turn", () => {
			const answered: JournalEntry = {
				type: "message",
				timestamp: at("11:04:30.800"),
				message: { role: "assistant", stopReason: "stop" },
			};
			expect(requestCutAtExit([user, call, result, answered, cleanExit(), aborted], startedAt)).toBeUndefined();
		});

		it("leaves a reply a note was journaled after to the follow-up that continues it", () => {
			const note: JournalEntry = {
				type: "custom_message",
				customType: "momo.mail",
				timestamp: at("11:04:31.000"),
			};
			expect(requestCutAtExit([user, call, result, cleanExit(), aborted, note], startedAt)).toBeUndefined();
		});

		it("leaves a reply stock's own interrupted-turn record already closed, and one this process journaled", () => {
			const interrupted: JournalEntry = {
				...aborted,
				message: {
					role: "assistant",
					stopReason: "aborted",
					errorMessage: "Previous OMP process exited before completing the turn.",
				},
			};
			expect(requestCutAtExit([user, cleanExit(), interrupted], startedAt)).toBeUndefined();
			const mine: JournalEntry = { ...aborted, timestamp: at("11:04:34.000") };
			expect(requestCutAtExit([user, cleanExit(), mine], startedAt)).toBeUndefined();
		});
	});

	it("leaves to stock what stock's own restore or retry already continues", () => {
		// A tool still running: stock records it and reruns it.
		expect(requestCutAtExit([user, call, cleanExit([{ toolName: "bash" }])], startedAt)).toBeUndefined();
		// A prompt journaled as its process ended, after the exit record: stock's restore sees it.
		expect(requestCutAtExit([call, result, cleanExit(), user], startedAt)).toBeUndefined();
		// A signal or crash exit: stock reads it as abnormal itself.
		const signal: JournalEntry = { ...cleanExit(), data: { reason: "SIGTERM", kind: "signal" } };
		expect(requestCutAtExit([user, call, result, signal], startedAt)).toBeUndefined();
		// No exit record at all (SIGKILL): stock assumes one.
		expect(requestCutAtExit([user, call, result], startedAt)).toBeUndefined();
	});

	it("leaves a turn that really ended alone", () => {
		const answered: JournalEntry = {
			type: "message",
			timestamp: at("11:04:30.800"),
			message: { role: "assistant", stopReason: "stop" },
		};
		expect(requestCutAtExit([user, call, result, answered, cleanExit()], startedAt)).toBeUndefined();
		// Tool results that close a failed or stopped reply end its turn (stock's rule).
		const failed: JournalEntry = { ...call, message: { role: "assistant", stopReason: "aborted" } };
		expect(requestCutAtExit([user, failed, result, cleanExit()], startedAt)).toBeUndefined();
	});

	it("counts only an exit of the process this one replaced", () => {
		expect(requestCutAtExit([user, call, result, cleanExit(undefined, "11:04:40.000")], startedAt)).toBeUndefined();
	});
});

describe("journalEnd", () => {
	it("names the last message and the exit record after it", () => {
		const exitRecord: JournalEntry = { type: "custom", customType: "session_exit", data: { kind: "normal" } };
		const pending: JournalEntry = { ...exitRecord, data: { kind: "normal", pendingToolCalls: [{}] } };
		const answer: JournalEntry = { type: "message", message: { role: "assistant", stopReason: "stop" } };
		const result: JournalEntry = { type: "message", message: { role: "toolResult" } };
		expect(journalEnd([result, exitRecord])).toBe("toolResult, exit normal");
		expect(journalEnd([result, pending])).toBe("toolResult, exit normal+pending");
		expect(journalEnd([exitRecord, answer])).toBe("assistant/stop, no exit");
		expect(journalEnd([])).toBe("no message, no exit");
	});
});
