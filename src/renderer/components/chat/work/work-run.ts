import { assignmentTitle } from "../../../../../resources/gui-bridge/modes/subagent-title-contracts";
import { markCut, RESTART_NOTES, type RestartCut, restartCuts } from "../../../../shared/restart-cuts";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { resultDetails, resultText } from "../../../lib/format";
import { asRecord } from "../../../lib/wire-value";
import type { SubagentNode } from "../../../stores/subagents";
import type { TodoSnapshot } from "../../../stores/todo";
import type { ToolEntry } from "../../../stores/tools";
import { workFilePathKey } from "../../tools/edit-args";
import { messageSourceTimestamp } from "./work-turn";
import { agentResultSummary, replyHeadline } from "./work-view";

/**
 * One run's agent story, read from stock's own records so a live card and a
 * reloaded one say the same thing. Stock 18.10 settles a subagent through
 * `<task-result>` envelopes (task tool result for blocking spawns, `async-result`
 * follow-ups and `wait` results for detached ones) and through the finished
 * progress snapshot; registry rows for finished agents are gone after a reload.
 */
export interface AgentCompletion {
	status?: "completed" | "failed" | "aborted";
	/** First line of the agent's own final message (or its error), never an assignment. */
	summary?: string;
	/** Stock's settled wall time: SingleResult.durationMs or the async job's span. */
	durationMs?: number;
}

export interface RunTranscript {
	/** Agents spawned by this run's task calls, as stock's task result recorded them. */
	agents: SubagentNode[];
	completions: ReadonlyMap<string, AgentCompletion>;
	/** Lanes whose first settlement was a restart's cut (`restartCuts().deliveries`): a lane shows that run alone. */
	cuts: ReadonlyMap<string, RestartCut>;
}

const ENVELOPE = /<task-result\b([^>]*)>([\s\S]*?)<\/task-result>/g;

function attribute(attributes: string, name: string): string | undefined {
	return new RegExp(`\\b${name}="([^"]*)"`).exec(attributes)?.[1];
}

function tagBody(body: string, tag: string): string | undefined {
	return new RegExp(`<${tag}\\b[^>]*>([\\s\\S]*?)</${tag}>`).exec(body)?.[1]?.trim();
}

/** Stock result-summary.ts status words: completed, cancelled, failed (exit N), merge failed. */
function envelopeStatus(status: string | undefined): AgentCompletion["status"] {
	if (!status) return undefined;
	if (status === "completed") return "completed";
	if (status === "cancelled") return "aborted";
	return status.includes("failed") ? "failed" : undefined;
}

/** A settled agent's one-line conclusion from its final text: a JSON `summary`, else the first sentence. */
export function completionHeadline(text: string | undefined): string | undefined {
	const trimmed = text?.trim();
	// Stock's formatResultOutputFallback placeholder is not something the agent said.
	if (!trimmed || /^\(no output\)/.test(trimmed)) return undefined;
	if (trimmed.startsWith("{")) {
		const summary = agentResultSummary({ output: trimmed });
		if (summary && !summary.startsWith("{")) return summary;
	}
	return replyHeadline(trimmed) || undefined;
}

/** Every `<task-result>` envelope stock rendered into a tool result or completion notice. */
export function parseTaskResults(text: string): Array<{ id: string } & AgentCompletion> {
	const results: Array<{ id: string } & AgentCompletion> = [];
	for (const match of text.matchAll(ENVELOPE)) {
		const attributes = match[1] ?? "";
		const body = match[2] ?? "";
		const id = attribute(attributes, "id");
		if (!id) continue;
		const status = envelopeStatus(attribute(attributes, "status"));
		const output = tagBody(body, "output") ?? tagBody(body, "preview");
		const summary =
			status === "failed"
				? (completionHeadline(tagBody(body, "error")) ?? completionHeadline(output))
				: completionHeadline(output);
		results.push({ id, ...(status ? { status } : {}), ...(summary ? { summary } : {}) });
	}
	return results;
}

type TaskResult = { id: string } & AgentCompletion;
const NO_TASK_RESULTS: readonly TaskResult[] = [];
const recordedTaskResults = new WeakMap<object, readonly TaskResult[]>();

/**
 * The `<task-result>` envelopes in one stock record (a transcript message or a tool
 * result), parsed once. Every work card rescans the transcript after its spawn
 * whenever the transcript changes, and stock records are never edited in place.
 */
function recordTaskResults(record: unknown, content: unknown): readonly TaskResult[] {
	const cached = typeof record === "object" && record !== null ? recordedTaskResults.get(record) : undefined;
	if (cached) return cached;
	const text = resultText(content);
	const results = text.includes("<task-result") ? parseTaskResults(text) : NO_TASK_RESULTS;
	if (typeof record === "object" && record !== null) recordedTaskResults.set(record, results);
	return results;
}

function singleResultCompletion(row: Record<string, unknown>): AgentCompletion {
	const status: AgentCompletion["status"] =
		row.aborted === true ? "aborted" : row.exitCode === 0 ? "completed" : "failed";
	const output = typeof row.output === "string" ? row.output : undefined;
	const yielded = agentResultSummary({ extractedToolData: row.extractedToolData });
	const summary =
		completionHeadline(yielded ?? undefined) ??
		(status === "failed"
			? (completionHeadline(typeof row.error === "string" ? row.error : undefined) ?? completionHeadline(output))
			: completionHeadline(output));
	return {
		status,
		...(summary ? { summary } : {}),
		...(typeof row.durationMs === "number" ? { durationMs: row.durationMs } : {}),
	};
}

/**
 * A finished task call of this run as the tools store holds it (live or hydrated). A call
 * that ended without any stock result (its process was gone before it answered) has a null
 * `result` and keeps its arguments, the only record of the agents it started.
 */
export interface TaskCallResult {
	toolCallId: string;
	result: unknown;
	timestamp: number;
	args?: Record<string, unknown>;
}

/**
 * The agents an unanswered task call started, from its arguments alone: a batch's `tasks[]`
 * or the flat spec. Stock names each one by its spec name, else `#<position>` (task/index.ts
 * "Task #2: cancelled before start."; pi-coding-agent ui/tools/task/model.ts requestedSpawns); the id it
 * allocated from that name was never recorded.
 */
function argumentAgents(args: Record<string, unknown>): Array<{ name: string; agent?: string; task?: string }> {
	const specs = Array.isArray(args.tasks) ? args.tasks.map(asRecord) : [args];
	return specs.map((spec, index) => {
		const name = typeof spec?.name === "string" ? spec.name.trim() : "";
		const agent = [spec?.agent, args.agent].find((value): value is string => typeof value === "string");
		return {
			name: name || `#${index + 1}`,
			...(agent ? { agent } : {}),
			...(typeof spec?.task === "string" ? { task: spec.task } : {}),
		};
	});
}

/** Where one message list spawned each task call, and which of its messages can settle an agent. */
interface TaskIndex {
	/** Stock task call id → the first assistant message calling it. */
	spawns: ReadonlyMap<string, number>;
	/** Task results and records carrying `<task-result>` envelopes or jobs, in order. */
	records: readonly number[];
}

const taskIndexes = new WeakMap<readonly AgentMessage[], TaskIndex>();

/**
 * Each message list's task calls and settlement records, indexed once per list:
 * every work card that spawned agents scans from its spawn to the end of the
 * transcript, and for the cards at the top of a long session that was the whole
 * transcript, once per card on every history page. Messages that carry nothing an
 * agent settles on are skipped here rather than in every scan.
 */
function taskIndex(messages: readonly AgentMessage[]): TaskIndex {
	const cached = taskIndexes.get(messages);
	if (cached) return cached;
	const spawns = new Map<string, number>();
	const records: number[] = [];
	messages.forEach((message, index) => {
		if (message.role === "assistant" && Array.isArray(message.content)) {
			for (const block of message.content)
				if (block.type === "toolCall" && block.name === "task" && !spawns.has(block.id))
					spawns.set(block.id, index);
			return;
		}
		const settles =
			message.role === "toolResult" || (message.role === "custom" && message.customType === "async-result");
		if (!settles) return;
		const jobs = asRecord(message.details)?.jobs;
		if (
			(message.role === "toolResult" && message.toolName === "task" && message.toolCallId) ||
			(Array.isArray(jobs) && jobs.length > 0) ||
			recordTaskResults(message, message.content).length > 0
		)
			records.push(index);
	});
	const index = { spawns, records };
	taskIndexes.set(messages, index);
	return index;
}

/**
 * Agents and their completions for the task calls this run owns. Completions
 * may land after the run's reply (a detached agent finishing in a follow-up
 * turn), so the scan runs to the end of the transcript; the first settlement
 * of an agent id after its spawn wins. `messages` is indexed once per list (see
 * taskIndex), so it must not be edited in place.
 */
export function runTranscript(
	messages: readonly AgentMessage[],
	ownsCall: (id: string) => boolean,
	taskCalls: readonly TaskCallResult[] = [],
): RunTranscript {
	const agents = new Map<string, SubagentNode>();
	const completions = new Map<string, AgentCompletion>();
	// The cut of the delivery that settled each lane first: a lane shows that run, so a later delivery's end is not its.
	const cutLanes = new Map<string, RestartCut>();
	const settle = (id: string, completion: AgentCompletion, cut?: RestartCut) => {
		if (!agents.has(id)) return;
		if (!completions.has(id) && cut) cutLanes.set(id, cut);
		const existing = completions.get(id);
		completions.set(id, {
			...completion,
			...existing,
			// A later record fills fields the first one lacked, never overrides them.
			summary: existing?.summary ?? completion.summary,
			durationMs: existing?.durationMs ?? completion.durationMs,
		});
	};
	const recordTask = (toolCallId: string, details: Record<string, unknown> | undefined, timestamp: number) => {
		const rows = [
			...(Array.isArray(details?.progress) ? details.progress : []),
			...(Array.isArray(details?.results) ? details.results : []),
		];
		for (const value of rows) {
			const row = asRecord(value);
			if (!row || typeof row.id !== "string") continue;
			const previous = agents.get(row.id);
			agents.set(row.id, {
				id: row.id,
				index: typeof row.index === "number" ? row.index : (previous?.index ?? agents.size),
				agent: typeof row.agent === "string" ? row.agent : (previous?.agent ?? "task"),
				...(row.agentSource === "bundled" || row.agentSource === "user" || row.agentSource === "project"
					? { agentSource: row.agentSource }
					: {}),
				description:
					assignmentTitle(typeof row.assignment === "string" ? row.assignment : previous?.assignment) ??
					(typeof row.description === "string" ? row.description : previous?.description),
				assignment: typeof row.assignment === "string" ? row.assignment : previous?.assignment,
				task: typeof row.task === "string" ? row.task : previous?.task,
				status: typeof row.status === "string" ? row.status : (previous?.status ?? "pending"),
				lastUpdate: timestamp,
				parentToolCallId: toolCallId,
				kind: "sub",
			});
		}
		for (const value of Array.isArray(details?.results) ? details.results : []) {
			const row = asRecord(value);
			if (row && typeof row.id === "string") settle(row.id, singleResultCompletion(row));
		}
	};
	const settleFrom = (
		details: Record<string, unknown> | undefined,
		record: unknown,
		content: unknown,
		message?: AgentMessage,
	) => {
		if (agents.size === 0) return;
		const cutsHere = message ? restartCuts(messages).deliveries.get(message) : undefined;
		const cutOf = (id: string): RestartCut | undefined => {
			if (!cutsHere) return undefined;
			const direct = cutsHere.get(id);
			if (direct) return direct;
			for (const value of Array.isArray(details?.jobs) ? details.jobs : []) {
				const job = asRecord(value);
				if (typeof job?.jobId === "string" && [job.agentId, job.id, job.jobId].includes(id))
					return cutsHere.get(job.jobId);
			}
			return undefined;
		};
		for (const { id, ...completion } of recordTaskResults(record, content)) settle(id, completion, cutOf(id));
		// async-result: jobs[].agentId/jobId; wait: jobs[].id. Only task jobs settle agents.
		for (const value of Array.isArray(details?.jobs) ? details.jobs : []) {
			const job = asRecord(value);
			if (!job || (job.type !== undefined && job.type !== "task")) continue;
			const id = [job.agentId, job.id, job.jobId].find(
				(candidate): candidate is string => typeof candidate === "string" && agents.has(candidate),
			);
			if (id && completions.has(id) && typeof job.durationMs === "number")
				settle(id, { durationMs: job.durationMs });
		}
	};
	for (const call of taskCalls) {
		const details = resultDetails(call.result);
		recordTask(call.toolCallId, details, call.timestamp);
		settleFrom(details, call.result, call.result);
	}
	// Before the transcript scan, so a later stock record (a restored agent's delivery) still settles them.
	for (const call of taskCalls) {
		if (call.result != null || !call.args) continue;
		if ([...agents.values()].some(node => node.parentToolCallId === call.toolCallId)) continue;
		for (const spec of argumentAgents(call.args)) {
			if (agents.has(spec.name)) continue;
			agents.set(spec.name, {
				id: spec.name,
				index: agents.size,
				agent: spec.agent ?? "task",
				...(spec.task ? { assignment: spec.task, task: spec.task } : {}),
				status: "aborted",
				lastUpdate: call.timestamp,
				parentToolCallId: call.toolCallId,
				kind: "sub",
			});
		}
	}
	// Settlements follow the spawn; a transcript page without the spawning call still settles known agents.
	const { spawns, records } = taskIndex(messages);
	let spawn = Number.POSITIVE_INFINITY;
	for (const [id, index] of spawns) if (index < spawn && ownsCall(id)) spawn = index;
	const from = Number.isFinite(spawn) ? spawn : 0;
	for (const index of records) {
		const message = messages[index];
		if (index < from || !message) continue;
		const details = asRecord(message.details);
		if (message.role === "toolResult" && message.toolName === "task" && message.toolCallId) {
			if (!ownsCall(message.toolCallId)) continue;
			recordTask(message.toolCallId, details, messageSourceTimestamp(message) ?? 0);
		}
		settleFrom(details, message, message.content, message);
	}
	return { agents: [...agents.values()], completions, cuts: cutLanes };
}

const TERMINAL: Record<string, true> = { completed: true, failed: true, aborted: true, cancelled: true };

/**
 * The run's lanes: stock registry rows (live status, progress) first, then the
 * agents only the transcript still remembers. A transcript agent that never
 * settled and is not live anymore was cut off with its run. A registry row with
 * no spawning call is an agent a restart's restore revived (the omp that spawned
 * it is gone): while it works it takes the lane its spawn named, keeping that
 * lane's place and title; any other row without a call belongs to no lane. An agent the transcript says a restart
 * ended reads `restart-cut`, not `failed` (`markCut`, the rule the subagents store applies to every other surface).
 */
export function mergeRunAgents(live: readonly SubagentNode[], transcript: RunTranscript): SubagentNode[] {
	const spawned = new Map(transcript.agents.map(node => [node.id, node]));
	const byId = new Map<string, SubagentNode>();
	for (const node of live) {
		if (node.parentToolCallId) {
			byId.set(node.id, markCut(node, transcript.cuts));
			continue;
		}
		const lane = spawned.get(node.id);
		if (!lane || node.status !== "running") continue;
		byId.set(node.id, {
			...node,
			index: lane.index,
			parentToolCallId: lane.parentToolCallId,
			description: node.description ?? lane.description,
			assignment: node.assignment ?? lane.assignment,
		});
	}
	for (const node of transcript.agents) {
		if (byId.has(node.id)) continue;
		const status = transcript.completions.get(node.id)?.status ?? (TERMINAL[node.status] ? node.status : "aborted");
		byId.set(node.id, markCut({ ...node, status }, transcript.cuts));
	}
	return [...byId.values()].sort((a, b) => a.index - b.index);
}

const NONE: ReadonlySet<string> = new Set();

/**
 * The subagents the newest restart note names as working again (the bridge's follow-up, `details.subagents`) that
 * have not reported back since (a later `async-result` naming the job). A revived agent's first request can take
 * minutes; until it reports, its lane and board row say it resumes after the restart.
 */
export function resumedAgents(messages: readonly AgentMessage[]): ReadonlySet<string> {
	const settled = new Set<string>();
	for (let index = messages.length - 1; index >= 0; index--) {
		const message = messages[index];
		if (message?.role !== "custom") continue;
		const details = asRecord(message.details);
		if (RESTART_NOTES.has(message.customType)) {
			const named = Array.isArray(details?.subagents) ? details.subagents : [];
			const ids = named.flatMap(item => {
				const id = asRecord(item)?.id;
				return typeof id === "string" && !settled.has(id) ? [id] : [];
			});
			return ids.length > 0 ? new Set(ids) : NONE;
		}
		if (message.customType !== "async-result") continue;
		for (const value of Array.isArray(details?.jobs) ? details.jobs : []) {
			const job = asRecord(value);
			for (const id of [job?.agentId, job?.jobId, job?.id]) if (typeof id === "string") settled.add(id);
		}
	}
	return NONE;
}

/**
 * A settled lane's conclusion: stock's completion record, else the finished
 * progress snapshot (its yield, or its final text, whose newest lines come first).
 */
export function agentConclusion(node: SubagentNode, completion: AgentCompletion | undefined): string | undefined {
	if (completion?.summary) return completion.summary;
	const yielded = node.progress ? agentResultSummary({ extractedToolData: node.progress.extractedToolData }) : null;
	return completionHeadline(yielded ?? node.progress?.recentOutput?.at(-1));
}

/** A settled lane's duration from the same stock record live and after a reload. */
export function agentDurationMs(node: SubagentNode, completion: AgentCompletion | undefined): number {
	return completion?.durationMs ?? node.progress?.durationMs ?? 0;
}

/** When one stock tool call was made (its earliest call message) and last answered. */
interface CallTimes {
	calledAt: number;
	answeredAt: number;
}

const transcriptCallTimes = new WeakMap<readonly AgentMessage[], ReadonlyMap<string, CallTimes>>();

/**
 * Every tool call's times in one message list, indexed once per list: each work
 * card on screen reads its run's clock from it, and a history page prepend made
 * every one of them rescan the whole transcript.
 */
function callTimes(messages: readonly AgentMessage[]): ReadonlyMap<string, CallTimes> {
	const cached = transcriptCallTimes.get(messages);
	if (cached) return cached;
	const times = new Map<string, CallTimes>();
	const timesOf = (id: string) => {
		let entry = times.get(id);
		if (!entry) {
			entry = { calledAt: Number.POSITIVE_INFINITY, answeredAt: 0 };
			times.set(id, entry);
		}
		return entry;
	};
	for (const message of messages) {
		const timestamp = messageSourceTimestamp(message);
		if (timestamp === undefined) continue;
		if (message.role === "assistant" && Array.isArray(message.content)) {
			for (const block of message.content) {
				if (block.type !== "toolCall") continue;
				const entry = timesOf(block.id);
				entry.calledAt = Math.min(entry.calledAt, timestamp);
			}
		} else if (message.role === "toolResult" && message.toolCallId) {
			const entry = timesOf(message.toolCallId);
			entry.answeredAt = Math.max(entry.answeredAt, timestamp);
		}
	}
	transcriptCallTimes.set(messages, times);
	return times;
}

/**
 * The run's clock from stock message timestamps: its first tool call's message
 * to its last tool result, the same clock the transcript replays after a reload.
 * A call stock never answered (a run cut off by a quit) still ran from its call.
 * `callIds` are the stock call ids the run owns; `lists` the committed and live
 * messages (each list is indexed once, so lists must not be edited in place).
 */
export function runSpan(
	lists: readonly (readonly AgentMessage[])[],
	callIds: readonly string[],
): { startedAt?: number; spanMs: number } {
	let start = Number.POSITIVE_INFINITY;
	let end = 0;
	for (const messages of lists) {
		const times = callTimes(messages);
		for (const id of callIds) {
			const entry = times.get(id);
			if (!entry) continue;
			start = Math.min(start, entry.calledAt);
			end = Math.max(end, entry.answeredAt, Number.isFinite(entry.calledAt) ? entry.calledAt : 0);
		}
	}
	if (!Number.isFinite(start)) return { spanMs: 0 };
	return { startedAt: start, spanMs: end > start ? end - start : 0 };
}

/** The run's own todo state: its last todo call's result, as stock recorded it. */
export function transcriptTodoSnapshot(entries: readonly (readonly [string, ToolEntry])[]): TodoSnapshot | undefined {
	for (let index = entries.length - 1; index >= 0; index--) {
		const [id, entry] = entries[index] ?? [];
		if (!id || !entry || entry.status !== "done") continue;
		const phases = resultDetails(entry.result)?.phases;
		if (!Array.isArray(phases)) continue;
		const parsed = phases.flatMap(value => {
			const phase = asRecord(value);
			if (!phase || typeof phase.name !== "string" || !Array.isArray(phase.tasks)) return [];
			const tasks = phase.tasks.flatMap(item => {
				const task = asRecord(item);
				return task && typeof task.content === "string" && typeof task.status === "string"
					? [
							{
								content: task.content,
								status: task.status as TodoSnapshot["phases"][number]["tasks"][number]["status"],
							},
						]
					: [];
			});
			return [{ name: phase.name, tasks }];
		});
		if (parsed.some(phase => phase.tasks.length > 0))
			return { id: `todo-tool-${id}`, ts: entry.endTime ?? entry.startTime, phases: parsed };
	}
	return undefined;
}

/**
 * A finished card's head: what the whole run was for (its goal, its todo list's title),
 * never a copy of the reply below it. A lone agent's task is not the run's: its lane
 * right below names it, and the run may have done more around it, so the head then
 * states how the run ended.
 */
/** What one goal call did: set an objective, ended the goal (null), or nothing it says (undefined). */
function goalEffect(args: unknown, result: AgentMessage | undefined): string | null | undefined {
	if (result && "isError" in result && result.isError) return undefined;
	const goal = asRecord(resultDetails(result)?.goal);
	if (goal) {
		if (goal.status === "complete" || goal.status === "dropped") return null;
		return typeof goal.objective === "string" && goal.objective.trim() ? goal.objective : undefined;
	}
	const call = asRecord(args);
	if (call?.op === "complete" || call?.op === "drop") return null;
	return call?.op === "set" && typeof call.objective === "string" && call.objective.trim()
		? call.objective
		: undefined;
}

type GoalRow = { kind: string; messages?: readonly AgentMessage[]; message?: AgentMessage };

/**
 * The goal each work card's turn worked under, read back from the transcript: a goal a card set heads it, and one set
 * earlier heads the later cards until a call completes or drops it (that card still worked under it). Read from the
 * rows' own messages, so a reopened conversation heads its cards as the live one did, and a card is never headed by a
 * goal set after it.
 */
export function turnGoals<Row extends GoalRow>(rows: readonly Row[]): Map<Row, string> {
	const goals = new Map<Row, string>();
	const results = new Map<string, AgentMessage>();
	for (const row of rows)
		for (const message of row.messages ?? (row.message ? [row.message] : []))
			if (message.role === "toolResult" && message.toolName === "goal" && message.toolCallId)
				results.set(message.toolCallId, message);
	let current: string | undefined;
	for (const row of rows) {
		let set: string | undefined;
		let after = current;
		for (const message of row.messages ?? (row.message ? [row.message] : [])) {
			if (message.role !== "assistant" || !Array.isArray(message.content)) continue;
			for (const block of message.content) {
				if (block.type !== "toolCall" || block.name !== "goal") continue;
				const effect = goalEffect(block.arguments, results.get(block.id));
				if (effect === undefined) continue;
				if (effect !== null) set = effect;
				after = effect ?? undefined;
			}
		}
		const worked = set ?? current;
		if (row.kind === "process" && worked) goals.set(row, worked);
		current = after;
	}
	return goals;
}

export function finishedHeadline({ goal, todo }: { goal?: string; todo?: TodoSnapshot }): string | undefined {
	const objective = goal?.trim();
	if (objective) return objective.split("\n")[0];
	return todo?.phases.find(item => item.tasks.length > 0)?.name.trim() || undefined;
}

/** A path as the project sees it: relative inside the session's cwd, absolute elsewhere. */
export function projectPath(path: string, cwd: string): string {
	const key = workFilePathKey(path, cwd);
	if (!cwd) return key;
	// macOS reports temp dirs both with and without the /private firmlink.
	const strip = (value: string) => value.replace(/^\/private(?=\/(?:var|tmp|etc)\/)/, "");
	const base = strip(workFilePathKey(cwd));
	const target = strip(key);
	return target.startsWith(`${base}/`) ? target.slice(base.length + 1) : key;
}
