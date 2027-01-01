import {
	backgroundJobVerdicts,
	completionFailureCount,
	deliveredJobCalls,
	isCompletionMessage,
	launchCompletionDaemons,
} from "../../src/renderer/components/chat/completion-events";
import { asyncJobResults, completionNoticeText } from "../../src/shared/async-results";
import { restartEvidence } from "../../src/shared/restart-cuts";
import type { AgentMessage } from "../../src/shared/rpc-types";
import type { Compare } from "./verify";

type Job = { jobId: string | null; agentId: string | null; kind: string; status: string };
type Notice = { content: string; jobs: Job[] };
function jobDetails(jobs: Job[]) {
	return jobs.map(({ kind, ...row }) => ({ ...row, type: kind }));
}
function message({ content, jobs }: Notice): AgentMessage {
	return {
		role: "custom",
		customType: "async-result",
		content,
		timestamp: 1,
		details: { jobs: jobDetails(jobs) },
	};
}

export function verifyNotices(compare: Compare) {
	const tags = [
		"",
		"<system-notice>",
		"</system-notice>",
		"<system-notice\r\n>",
		"</system-notice\u00a0>",
		"<system-notice x>",
		"<System-notice>",
		"<system-notice",
		"<system-notice/>",
	];
	const bodies = [
		"",
		"x",
		"\n\t",
		"🍑\n가",
		"\uFEFF one\u3000",
		"first<system-notice>second",
		"<system-<system-notice>notice>",
	];
	compare(
		"notice_text",
		tags.flatMap(start => tags.flatMap(end => bodies.map(body => start + body + end))),
		completionNoticeText,
	);
	const lines = ["\n", "\r", "\r\n", "\u2028", "\u2029"];
	const headers = [
		"── Job a ──",
		"── Job b (run) ──  ",
		"── Job 🍑\t(두\n줄) ──",
		"── Job a () ──",
		"── Job a  ──",
		"── Job  ──",
		"── Job b (open ──",
		"── Job a ── extra",
		" ── Job a ──",
		"── Job a ──\uFEFF",
		"── Job a (title)) ──",
	];
	const contents = [
		"",
		"sent",
		"sent\n OK",
		"sent\n(no output)",
		"sent\n<output>failed</output>",
		...lines.flatMap(nl =>
			headers.flatMap(h => [
				[h, " 🍑 "].join(nl),
				["<system-notice>sent", h, "one", "── Job b ──", "two", "── Job a ──", "last</system-notice>"].join(nl),
				["preamble", "── Job a ──", "first", h, "", "── Job a ──"].join(nl),
				["sent", h, "", "── Job b ──", nl, "hello", "</system-notice>"].join(nl),
			]),
		),
	];
	compare(
		"notice_results",
		contents.flatMap(content => [[], ["a"], [""], ["a", "b"], ["🍑"]].map(ids => ({ content, ids }))),
		({ content, ids }) =>
			Array.from(
				asyncJobResults(
					content,
					ids.map(jobId => ({ jobId })),
				),
				([id, text]) => ({ id, text }),
			),
	);
	const task: Job = { jobId: "a", agentId: "A", kind: "task", status: "failed" };
	const second = { ...task, jobId: "b", agentId: null };
	const batches = [
		[],
		[task],
		[second],
		[task, second],
		[task, { ...second, jobId: null }],
		[second, task],
		[{ ...task, jobId: null }],
		[{ ...task, jobId: "" }],
		[{ ...task, kind: "bash" }],
		[{ ...task, status: "completed" }],
		[{ ...task, jobId: "🍑" }],
	];
	compare(
		"notice_evidence",
		contents.flatMap(content => batches.map(jobs => ({ content, jobs }))),
		notice =>
			restartEvidence(message(notice))?.jobs?.map(({ agentId, jobId, task, emptyFailure }) => ({
				agentId: agentId ?? null,
				jobId: jobId ?? null,
				task,
				emptyFailure,
			})),
	);
	const processes = [null, "", " \n", " 🍑 ", "\uFEFF작업\u3000"].flatMap(name =>
		[null, "failed", "Failed", "running", "exited"].flatMap(state =>
			[null, 0, -1, 2].map(exitCode => ({ name, state, exitCode })),
		),
	);
	const failures = ["async-result", "launch-completion", "other"].flatMap(customType =>
		processes.flatMap((daemon, i) =>
			[
				[],
				[task],
				[task, { ...second, kind: "bash" }],
				[
					{ ...second, kind: "unknown" },
					{ ...task, kind: "bash", status: "completed" },
				],
			].map(jobs => ({ customType, daemons: [daemon, processes[(i + 17) % processes.length]], jobs })),
		),
	);
	compare("notice_failures", failures, ({ customType, daemons, jobs }) => {
		const m: AgentMessage = {
			role: "custom",
			customType,
			content: "",
			timestamp: 1,
			details: { daemons, jobs: jobDetails(jobs) },
		};
		return {
			completion: isCompletionMessage(m),
			names: launchCompletionDaemons(m).map(d => d.name),
			failures: completionFailureCount(m),
		};
	});
	type Frame =
		| { kind: "open"; id: string }
		| { kind: "restart" }
		| { kind: "delivery"; notice: Notice }
		| { kind: "wait"; id: string; status: string; resultText?: string; errorText?: string; exitCode?: number };
	const open: Frame = { kind: "open", id: "a" };
	const restart: Frame = { kind: "restart" };
	const events: Frame[] = [
		open,
		{ kind: "open", id: "b" },
		{ kind: "open", id: "" },
		restart,
		{ kind: "wait", id: "a", status: "failed", errorText: "error", exitCode: 2 },
		{ kind: "wait", id: "a", status: "completed", resultText: "", errorText: "ignored", exitCode: 0 },
		{ kind: "wait", id: "a", status: "running" },
		{ kind: "delivery", notice: { content: "sent\nfailed", jobs: [task] } },
		{ kind: "delivery", notice: { content: "sent\nOK", jobs: [{ ...task, status: "completed" }] } },
		{ kind: "delivery", notice: { content: "sent", jobs: [{ ...task, status: "running" }] } },
		{
			kind: "delivery",
			notice: { content: "── Job b ──\n🍑\n── Job a ──\nOK", jobs: [second, { ...task, status: "completed" }] },
		},
	];
	const transcripts = [
		[],
		...events.map(event => [event]),
		...events.flatMap(a => events.flatMap(b => events.map(c => [open, a, b, c]))),
		...events.map(event => [open, restart, open, event, restart]),
	];
	compare("notice_ledger", transcripts, frames => {
		const messages = frames.map((frame, timestamp): AgentMessage => {
			if (frame.kind === "delivery") return message(frame.notice);
			if (frame.kind === "restart")
				return {
					role: "assistant",
					content: [],
					timestamp,
					errorMessage: "Previous OMP process exited unexpectedly",
				};
			const wait = frame.kind === "wait";
			return {
				role: "toolResult",
				toolName: wait ? "wait" : "bash",
				toolCallId: String(timestamp),
				timestamp,
				content: [],
				details: wait ? { jobs: [frame] } : { async: { jobId: frame.id } },
			};
		});
		const verdicts = backgroundJobVerdicts(messages);
		return messages.map((m, i) => {
			const v = verdicts.get(String(i));
			return {
				verdict: v ? { failed: v.failed, text: v.text, lost: !!v.lost, exitCode: v.exitCode ?? null } : null,
				calls: Object.fromEntries(Array.from(deliveredJobCalls(messages, m), ([id, call]) => [id, Number(call)])),
			};
		});
	});
}
