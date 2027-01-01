import {
	endedWithoutMessage,
	markCut,
	type RestartCut,
	restartCutNote,
	restartCuts,
	restartEvidence,
	unmarkCut,
} from "../../src/shared/restart-cuts";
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
	const announce = (ids: string[], doing: string) => ({
		note: { customType: "momo-restart-turn", subagents: ids.map(id => ({ id, intent: " check " + id, doing })) },
	});
	const base: Job = { agentId: "A", jobId: "J", kind: "task", status: "failed", text: warning };
	const second = { ...base, agentId: "B", jobId: "K" };
	const notices = [
		announce(["A"], "first"),
		announce(["J", "A", "B"], "next"),
		announce(["B"], ""),
		announce(["A", "A"], "last"),
	];
	const deliveries = [
		[base],
		[second],
		[base, second],
		[second, base],
		...[
			{ text: "failure" },
			{ status: "completed" },
			{ kind: "bash" },
			{ agentId: null },
			{ agentId: "B" },
			{ jobId: null },
			{ jobId: "B" },
			{ jobId: "A", agentId: "B" },
		].map(change => [{ ...base, ...change }]),
	].map(jobs => ({ jobs }));
	const streams = [
		[],
		...notices.map(n => [n]),
		...deliveries.map(d => [d]),
		...notices.flatMap(n => deliveries.flatMap(d => [...notices, ...deliveries].map(last => [n, d, last]))),
		...notices.flatMap(n => notices.flatMap(m => deliveries.map(d => [n, m, d, d]))),
	];
	compare("cut_index", streams, frames => {
		const messages = frames.map(frame => ("note" in frame ? noteMessage(frame.note) : delivery(frame.jobs)));
		const result = restartCuts(messages);
		const hit = (id: string, cut: RestartCut, at: number) => ({
			id,
			at,
			intent: cut.intent ?? null,
			doing: cut.doing ?? null,
		});
		return {
			deliveries: [...result.deliveries].flatMap(([message, rows]) =>
				[...rows].map(([id, cut]) => hit(id, cut, messages.indexOf(message))),
			),
			agents: [...result.agents].map(([id, cut]) =>
				hit(
					id,
					cut,
					messages.findIndex(message => message === result.deliveredBy.get(id)),
				),
			),
		};
	});
	const runs = [null, 0, 1, 2];
	const nodes = ["failed", "running", "completed", "restart-cut", "aborted"].flatMap(status =>
		runs.map(run => ({ id: "A", status, run })),
	);
	const cuts = ["A", "B"].flatMap(id =>
		runs.flatMap(run =>
			[null, "", "review"].flatMap(intent => [null, "", "read", "  "].map(doing => ({ id, run, intent, doing }))),
		),
	);
	compare(
		"cut_mark",
		nodes.flatMap(node => cuts.map(cut => ({ node, cut }))),
		({ node, cut }) => {
			const original = { id: node.id, status: node.status, run: node.run ?? undefined };
			const byId = new Map([
				[cut.id, { run: cut.run ?? undefined, intent: cut.intent ?? undefined, doing: cut.doing ?? undefined }],
			]);
			const marked = markCut(original, byId);
			const restored = unmarkCut(marked);
			return {
				status: marked.status,
				stock: marked.stockStatus ?? null,
				note: restartCutNote(marked) ?? null,
				changed: marked !== original,
				stable: markCut(marked, byId) === marked,
				restored: restored.status,
			};
		},
	);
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
