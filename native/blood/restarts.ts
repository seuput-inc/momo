import { endedWithoutMessage, restartEvidence } from "../../src/shared/restart-cuts";
import type { AgentMessage } from "../../src/shared/rpc-types";
import type { Compare } from "./verify";

const warning = "SYSTEM WARNING: Subagent ended without a final message.";
const reports = [
	"",
	"\n\t",
	"(no output)",
	"(no output) after 03 req",
	"(no output) after ０ req",
	"(no output) after  req",
	warning,
	warning + "!",
	"오류",
	"<abort-reason>stop</abort-reason>",
];
export function verifyRestarts(compare: Compare) {
	const blocks = reports.flatMap(text => [text, `<error>${text}</error>`, `<output>\n${text}\n</output>`]);
	const bodies = [
		...blocks,
		"<output>",
		"<error></output>",
		"<task-result2>",
		"<task-result_>",
		...blocks.flatMap(first => blocks.map(second => first + "\n" + second)),
	];
	const samples = bodies.flatMap(text => [
		text,
		`<task-result id="a">\n${text}\n</task-result>`,
		`\uFEFF${text}\u00a0`,
	]);
	compare("cut_empty", [null, ...samples], text => endedWithoutMessage(text ?? undefined));
	const fields = [null, "", " \n", "한글", "  test\n", "\uFEFF🍑\u00a0"];
	const agents = [null, "", "A", " A "].flatMap(id =>
		fields.flatMap(intent => fields.map(doing => ({ id, intent, doing }))),
	);
	const notes = ["momo-restart-jobs", "momo-restart-turn", "momo-restart-subagents", "other"].flatMap(customType =>
		[[], ...agents.map(row => [row]), agents.slice(-12)].map(subagents => ({ customType, subagents })),
	);
	compare("cut_named", notes, note => {
		const named = restartEvidence(noteMessage(note))?.named;
		return named?.map(({ id, intent, doing }) => ({ id, intent: intent ?? null, doing: doing ?? null })) ?? null;
	});
	const jobs = [null, "", "A", "other"].flatMap(agentId =>
		[null, "", "job"].flatMap(jobId =>
			["task", "bash", "Task"].flatMap(kind =>
				["failed", "completed", "aborted"].flatMap(status =>
					reports.map(text => ({ agentId, jobId, kind, status, text })),
				),
			),
		),
	);
	const batches = [
		[],
		...jobs.map(job => [job]),
		...jobs.slice(0, 100).map(job => [
			{ ...job, jobId: "one" },
			{ ...job, jobId: "two", text: "error", kind: "task" },
		]),
	];
	compare("cut_jobs", batches, rows => {
		const evidence = restartEvidence(delivery(rows));
		return evidence?.jobs?.map(({ agentId, jobId, task, emptyFailure }) => ({
			agentId: agentId ?? null,
			jobId: jobId ?? null,
			task,
			emptyFailure,
		}));
	});
}

interface Note {
	customType: string;
	subagents: { id: string | null; intent?: string | null; doing?: string | null }[];
}
function noteMessage({ customType, subagents }: Note): AgentMessage {
	return { role: "custom", customType, details: { subagents }, timestamp: 1, content: "" };
}

interface Job {
	agentId: string | null;
	jobId: string | null;
	kind: string;
	status: string;
	text: string;
}
function delivery(rows: Job[]): AgentMessage {
	const jobs = rows.map(({ agentId, jobId, kind, status }) => ({ agentId, jobId, type: kind, status }));
	const body =
		rows.length === 1
			? "Job finished.\n" + rows[0].text
			: rows.map(({ jobId, text }) => `── Job ${jobId} ──\n${text}`).join("\n");
	return {
		role: "custom",
		customType: "async-result",
		details: { jobs },
		content: `<system-notice>\n${body}\n</system-notice>`,
		timestamp: 2,
	};
}
