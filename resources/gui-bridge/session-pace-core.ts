/**
 * Where a session's wall time went: model generation against tool execution, by tool, with call and error counts,
 * and what a brief can cut (one file read over and over, polls).
 *
 * Reads stock omp's session journal: a `tool_execution_start` custom entry marks when a tool began and the
 * `toolResult` message when it ended; tool time is the union of those intervals (parallel calls overlap). A gap
 * longer than `IDLE_S` between messages is idle only where no tool ran through it (a `wait` that returned after
 * 20 min is that tool's time). An assistant message's timestamp is the end of its generation, so the residual
 * (wall − tools − idle) is the model's generation plus whatever the harness spent between calls; the two are not
 * separated here. Per-tool rows sum each tool's own durations and may add up to more than the union.
 *
 * The stock helper folds a journal page by page (`stock-helper/pace.ts`); the core reads the pages
 * (`agentctl/src/sessions/pace.rs`) and words the answer (`agentctl/service/pace.rs`).
 */

import { checkKinds } from "./command-verdict-core";
import { createPollTracker, waitWindowElapsed } from "./waste-guards-core";

const IDLE_S = 600;
/** A command that waits for a CI run's verdict: `gh run watch`, this repository's `scripts/watch-run.ts`. */
const CI_WATCH = /\bgh\s+run\s+watch\b|\bwatch-run\.ts\b/;

/**
 * Whether a shell command runs a check: a test, type check, lint or build as the work card names them (`checkKinds`,
 * the one owner of that rule), or a wait for a CI run's verdict.
 */
export function checkRun(command: string): boolean {
	return checkKinds(command, true).length > 0 || CI_WATCH.test(command);
}

interface Entry {
	type?: string;
	customType?: string;
	timestamp?: string | number;
	data?: { toolCallId?: string };
	message?: {
		role?: string;
		timestamp?: number;
		toolCallId?: string;
		toolName?: string;
		isError?: boolean;
		usage?: { output?: number };
		content?: unknown;
		details?: { async?: { jobId?: string }; jobs?: JobSnapshot[] };
		useless?: boolean;
	};
}

/** A background job as a `wait` result lists it. */
interface JobSnapshot {
	id?: string;
	type?: string;
	/** How long it has run, or ran. */
	durationMs?: number;
	/** Absent while it runs. */
	settledAtMs?: number;
}

interface ToolCallPart {
	type?: string;
	id?: string;
	name?: string;
	arguments?: { path?: unknown; command?: unknown; async?: unknown };
}

export interface ToolRow {
	seconds: number;
	calls: number;
	errors: number;
}

/** JSON-safe (a paired host sends it over the link as `sessions.pace`). */
export interface Pace {
	wallS: number;
	/** Union of tool intervals. */
	toolS: number;
	/** wall − tools − idle: model generation plus harness time between calls. */
	modelS: number;
	idleS: number;
	modelCalls: number;
	outputTokens: number;
	tools: Record<string, ToolRow>;
	/** Seconds from the message before each assistant message to it: one model call's generation. */
	thinkGaps: number[];
	/** The file `read` most often and how often; absent until a file was read twice. */
	repeatRead?: { path: string; count: number };
	/**
	 * Polls: shell commands that poll (`sleep N`, `gh run view/list/watch`, `pgrep`, `tail -f`), reads of `proc://`, and
	 * `wait` calls that came back with nothing (stock's window ran out while the jobs ran on).
	 */
	polls: number;
	/** `polls` by kind (`sleep`, `gh-run`, `pgrep`, `tail-f`, `proc`, and `wait` for one that came back with nothing). */
	pollKinds?: Record<string, number>;
	/**
	 * Checks (`checkRun`): how many were started, and the time inside tool calls while one ran: a check's own call, and
	 * a `wait` for as long as a backgrounded check it lists was running. Part of `toolS`. Absent without a check, and
	 * in a paired host's answer from before this field.
	 */
	checks?: { runs: number; seconds: number; savedS?: number };
}

/**
 * The last line of an `momo check` run (`native/momo/crates/checks/src/check.rs` `finish`): its id and the
 * seconds its reused results saved. A run's line reaches the journal in its bash call's result, a `wait`'s or a log
 * read; each run counts once.
 */
const CHECK_SAVED = /momo check: (\d{8}-\d{6}-[0-9a-f]{4}): \w+ in [^\n]*? reuse saved about [^\n(]*\((\d+) s\)/g;

function resultText(content: unknown): string {
	if (typeof content === "string") return content;
	if (!Array.isArray(content)) return "";
	return content
		.map((part: { text?: unknown } | null) => (typeof part?.text === "string" ? part.text : ""))
		.join("\n");
}

function seconds(entry: Entry): number | undefined {
	const stamp = entry.timestamp ?? entry.message?.timestamp;
	if (typeof stamp === "number") return stamp / 1000;
	if (typeof stamp === "string") return Date.parse(stamp) / 1000;
	return undefined;
}

/** Total length of the union of `[start, end]` intervals (parallel tool calls overlap). */
export function unionSeconds(intervals: readonly (readonly [number, number])[]): number {
	const sorted = [...intervals].sort((a, b) => a[0] - b[0]);
	let total = 0;
	let open: [number, number] | undefined;
	for (const [start, end] of sorted) {
		if (open && start <= open[1]) open[1] = Math.max(open[1], end);
		else {
			if (open) total += open[1] - open[0];
			open = [start, end];
		}
	}
	if (open) total += open[1] - open[0];
	return total;
}

/** `src/x.ts:50-80` and `notes.txt:-5` are reads of one file; a drive letter's colon has a separator after it. */
function readTarget(part: ToolCallPart): string | undefined {
	if (part.type !== "toolCall" || part.name !== "read" || typeof part.arguments?.path !== "string") return undefined;
	return part.arguments.path.replace(/(?<=.):[^\\/]*$/, "");
}

/** A pace read line by line: `add` each journal line in order; `result` answers at any point and changes nothing. */
export interface PaceFold {
	add(line: string): void;
	result(): Pace;
}

export function paceFold(): PaceFold {
	const starts = new Map<string, number>();
	const tools: Record<string, ToolRow> = {};
	const intervals: [number, number][] = [];
	const thinkGaps: number[] = [];
	const reads = new Map<string, number>();
	let first: number | undefined;
	let modelCalls = 0;
	let outputTokens = 0;
	let polls = 0;
	const pollKinds: Record<string, number> = {};
	const polled = (kind: string): void => {
		polls++;
		pollKinds[kind] = (pollKinds[kind] ?? 0) + 1;
	};
	const pollTracker = createPollTracker();
	/** Calls that run a check, the background jobs that are one (a job id comes back after an omp restart). */
	const checkCalls = new Set<string>();
	const checkJobs = new Set<string>();
	const checkIntervals: [number, number][] = [];
	const checkSaved = new Map<string, number>();
	let prev: number | undefined;
	const gaps: [number, number][] = [];
	const add = (line: string): void => {
		let entry: Entry;
		try {
			entry = JSON.parse(line) as Entry;
		} catch {
			return;
		}
		const at = seconds(entry);
		if (at === undefined) return;
		if (entry.type === "custom" && entry.customType === "tool_execution_start") {
			if (entry.data?.toolCallId) starts.set(entry.data.toolCallId, at);
			return;
		}
		if (entry.type !== "message" || !entry.message) return;
		first ??= at;
		if (prev !== undefined && at - prev > IDLE_S) gaps.push([prev, at]);
		const since = prev !== undefined ? at - prev : undefined;
		prev = at;
		const { role } = entry.message;
		if (role === "assistant") {
			modelCalls++;
			outputTokens += entry.message.usage?.output ?? 0;
			if (since !== undefined && since <= IDLE_S) thinkGaps.push(since);
			if (Array.isArray(entry.message.content))
				for (const part of entry.message.content as ToolCallPart[]) {
					const target = readTarget(part);
					if (target !== undefined) reads.set(target, (reads.get(target) ?? 0) + 1);
					if (part.type !== "toolCall" || !part.name || !part.arguments) continue;
					const kind = pollTracker.observe(part.name, part.arguments, at * 1000)[0];
					if (kind) polled(kind);
					if (
						part.name === "bash" &&
						part.id &&
						typeof part.arguments.command === "string" &&
						checkRun(part.arguments.command)
					)
						checkCalls.add(part.id);
				}
		} else if (role === "toolResult") {
			const name = entry.message.toolName ?? "?";
			const row = tools[name] ?? { seconds: 0, calls: 0, errors: 0 };
			const id = entry.message.toolCallId;
			const began = id ? starts.get(id) : undefined;
			if (began !== undefined) {
				row.seconds += at - began;
				intervals.push([began, at]);
			}
			row.calls++;
			if (entry.message.isError) row.errors++;
			for (const [, run, saved] of resultText(entry.message.content).matchAll(CHECK_SAVED))
				if (run) checkSaved.set(run, Number(saved));
			const details = entry.message.details;
			if (name === "bash" && id) {
				const check = checkCalls.has(id);
				if (check && began !== undefined) checkIntervals.push([began, at]);
				const job = details?.async?.jobId;
				if (job && check) checkJobs.add(job);
				else if (job) checkJobs.delete(job);
			}
			if (name === "wait") {
				if (waitWindowElapsed(entry.message)) polled("wait");
				for (const job of began !== undefined && Array.isArray(details?.jobs) ? details.jobs : []) {
					if (job.type !== "bash" || !job.id || !checkJobs.has(job.id)) continue;
					const end = Math.min(at, typeof job.settledAtMs === "number" ? job.settledAtMs / 1000 : at);
					const from = Math.max(began ?? at, end - (job.durationMs ?? 0) / 1000);
					if (end > from) checkIntervals.push([from, end]);
				}
			}
			tools[name] = row;
		}
	};
	const result = (): Pace => {
		const wallS = first !== undefined && prev !== undefined ? prev - first : 0;
		let savedS = 0;
		for (const saved of checkSaved.values()) savedS += saved;
		const toolS = unionSeconds(intervals);
		// A long gap is idle only where no tool ran through it (a `wait` that returned after 20 min is that tool's time).
		const idleS = gaps.reduce((sum, [from, to]) => sum + (to - from) - unionSeconds(clip(intervals, from, to)), 0);
		let repeatRead: Pace["repeatRead"];
		for (const [path, count] of reads)
			if (count > 1 && count > (repeatRead?.count ?? 0)) repeatRead = { path, count };
		// Copies: the fold goes on adding lines after this answer was handed out (the next page).
		return {
			wallS,
			toolS,
			modelS: Math.max(0, wallS - toolS - idleS),
			idleS,
			modelCalls,
			outputTokens,
			tools: Object.fromEntries(Object.entries(tools).map(([name, row]) => [name, { ...row }])),
			thinkGaps: [...thinkGaps],
			polls,
			...(repeatRead ? { repeatRead } : {}),
			...(polls > 0 ? { pollKinds: { ...pollKinds } } : {}),
			...(checkCalls.size > 0
				? {
						checks: {
							runs: checkCalls.size,
							seconds: unionSeconds(checkIntervals),
							...(savedS > 0 ? { savedS } : {}),
						},
					}
				: {}),
		};
	};
	return { add, result };
}

function clip(intervals: readonly [number, number][], from: number, to: number): [number, number][] {
	return intervals
		.filter(([start, end]) => end > from && start < to)
		.map(([start, end]) => [Math.max(start, from), Math.min(end, to)]);
}
