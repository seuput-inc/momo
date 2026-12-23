/**
 * What a relaunch's restore (`composer.restore_interrupted`) reads from the session journal
 * beyond stock `restoreSession`: the background bash jobs the last process started and never
 * finished, the subagents the restore revived (named to the session whether its own turn goes
 * on or not) and the background subagents it could not revive, and whether a goal was still
 * active when it ended. Pure over journal entries, so
 * the rules are unit-tested without a session (src/main/bridge-restart.test.ts).
 */
import { assignmentHeadline } from "./modes/subagent-title-contracts";

/** The slice of a stock session entry read here. */
export interface JournalEntry {
	type: string;
	customType?: string;
	mode?: string;
	details?: unknown;
	/** A `custom_message` entry's content. */
	content?: unknown;
	/** A `custom` entry's data (a `session_exit`'s `{kind, pendingToolCalls}`). */
	data?: unknown;
	/** ISO time the entry was journaled (stock `SessionEntry.timestamp`). */
	timestamp?: string;
	message?: {
		role?: string;
		content?: unknown;
		toolCallId?: string;
		details?: unknown;
		stopReason?: string;
		timestamp?: number;
		completedAt?: number;
		isError?: boolean;
		errorMessage?: string;
	};
}

/** Stock's journal record of a process ending (exit-diagnostics.ts `SESSION_EXIT_CUSTOM_TYPE`). */
const SESSION_EXIT = "session_exit";
/** Stock's follow-up carrying finished background jobs (async-job-delivery.ts `ASYNC_RESULT_MESSAGE_TYPE`). */
const ASYNC_RESULT = "async-result";
/** The follow-up naming cut-off jobs (and any revived subagents with them). */
export const RESTART_JOBS_MESSAGE = "momo-restart-jobs";
/** The follow-up naming only revived subagents, for a session whose own turn the restore did not continue. */
export const RESTART_SUBAGENTS_MESSAGE = "momo-restart-subagents";
/** The follow-up that continues a turn the restart cut off when stock's own retry cannot see it (`turnCutBehindNotes`). */
export const RESTART_TURN_MESSAGE = "momo-restart-turn";
/** Stock's eval runtime snapshot (eval/state.ts `EVAL_STATE_CONTEXT_TYPE`), journaled at every session start. */
const EVAL_STATE_CONTEXT = "eval-state-context";

export interface InterruptedJob {
	id: string;
	command: string;
	/** What the agent said the call was for (the `i` argument every stock tool call carries). */
	intent?: string;
}

/**
 * What is known of the other end of a closed output path (the core's `procs.list` `outputClosed`): `closed` (a pipe at
 * end of file, a disconnected Unix socket, a Windows pipe closing), `open` (macOS: a Unix socket the process shut down
 * for writing itself, still connected), `unknown` (any other socket).
 */
export type OutputPeer = "closed" | "open" | "unknown";

/**
 * A process the session's commands started before the relaunch (main's `SessionProcesses.leftover`). Named by what
 * cannot leak a secret: never its arguments, which can hold tokens, and its folder only inside the session's own.
 */
export interface LeftProcess {
	pid: number;
	/** Its executable's file name. */
	name: string;
	/** When it started, ISO 8601. */
	started?: string;
	/** Its working folder relative to the session's folder (`.` for that folder); `outside` when not under it. */
	folder?: string;
	outside?: true;
	/** The TCP ports it listens on. */
	ports?: number[];
	/** Its standard output or error path is closed, so a write fails; what is known of the other end. */
	outputClosed?: OutputPeer;
	/** Of one whose output path is closed: the share of one core it used while measured, over `seconds`. */
	cpu?: { percent: number; seconds: number };
	/** That share is at or over the mark that reads as spinning (`SPIN_PERCENT` in main). */
	spinning?: true;
	/** Of one the launch ended: the share of a core in each sample that kept it spinning, over `seconds`. */
	sustained?: { percents: number[]; seconds: number };
}

/**
 * What the session's commands left running across the relaunch: what still runs, and what the launch ended (one whose
 * output path was closed with its other end closed and that kept spinning, while that is on; on by default).
 */
export interface LeftProcesses {
	running: LeftProcess[];
	ended: LeftProcess[];
}

/** `LeftProcesses` out of a restore's `processes` parameter; an item of another shape is left out. */
export function leftProcessesOf(value: unknown): LeftProcesses {
	const list = (items: unknown): LeftProcess[] =>
		Array.isArray(items)
			? items.flatMap(item =>
					isObject(item) && typeof item.pid === "number" && typeof item.name === "string"
						? [item as unknown as LeftProcess]
						: [],
				)
			: [];
	const record = isObject(value) ? value : {};
	return { running: list(record.running), ended: list(record.ended) };
}

/**
 * One process as the notice names it, only what was observed: `- 4321 next-server, started …, in ., listening on 3000;
 * output path closed (peer closed); spinning: 99% of a core for 3 s`.
 */
function leftProcessLine(item: LeftProcess): string {
	const facts = [`- ${item.pid} ${item.name}`];
	if (item.started) facts.push(`started ${item.started}`);
	if (item.outside) facts.push("outside the session folder");
	else if (item.folder) facts.push(`in ${item.folder}`);
	if (item.ports?.length) facts.push(`listening on ${item.ports.join(", ")}`);
	let line = facts.join(", ");
	if (item.outputClosed) line += `; output path closed (peer ${item.outputClosed})`;
	if (item.cpu)
		line += `; ${item.spinning ? "spinning: " : ""}${item.cpu.percent}% of a core for ${item.cpu.seconds} s`;
	if (item.sustained)
		line += `; still ${item.sustained.percents.slice(1).join("%, ")}% in samples over ${item.sustained.seconds} s`;
	return line;
}

function isObject(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null;
}

function isExit(entry: JournalEntry): boolean {
	return entry.type === "custom" && entry.customType === SESSION_EXIT;
}

/** getBranch retains history across /clear. Like stock's exit-diagnostics, restore only the current transcript. */
function afterClear(branch: readonly JournalEntry[]): readonly JournalEntry[] {
	const boundary = branch.findLastIndex(entry => entry.type === "reset_boundary");
	return boundary < 0 ? branch : branch.slice(boundary + 1);
}

/** `details.async` of a stock bash result: `{state, jobId, type}`. */
function asyncState(details: unknown): { state: string; jobId: string; type: string } | undefined {
	if (!isObject(details) || !isObject(details.async)) return undefined;
	const { state, jobId, type } = details.async;
	return typeof state === "string" && typeof jobId === "string" && typeof type === "string"
		? { state, jobId, type }
		: undefined;
}

/** The `command` and `i` (intent) arguments of tool call `toolCallId` in an assistant entry. */
function toolCallArguments(entry: JournalEntry, toolCallId: string): { command: string; intent?: string } | undefined {
	const content = entry.message?.role === "assistant" ? entry.message.content : undefined;
	if (!Array.isArray(content)) return undefined;
	for (const block of content) {
		if (!isObject(block) || block.type !== "toolCall" || block.id !== toolCallId) continue;
		const args = block.arguments;
		if (!isObject(args) || typeof args.command !== "string") return undefined;
		const intent = typeof args.i === "string" ? args.i.trim() : "";
		return intent ? { command: args.command, intent } : { command: args.command };
	}
	return undefined;
}

/**
 * A later entry that settles job `id`: its async-result delivery, a settled job frame, a wait/jobs report naming it,
 * or an earlier relaunch's notice that already named it to the agent.
 */
function settles(entry: JournalEntry, id: string): boolean {
	if (entry.type === "custom_message" && entry.customType === ASYNC_RESULT) {
		const jobs = isObject(entry.details) ? entry.details.jobs : undefined;
		return Array.isArray(jobs) && jobs.some(job => isObject(job) && job.jobId === id);
	}
	if (entry.type === "custom_message" && entry.customType === RESTART_JOBS_MESSAGE) {
		return JSON.stringify(entry.content ?? "").includes(`- ${id}:`);
	}
	if (entry.type !== "message" || entry.message?.role !== "toolResult") return false;
	const state = asyncState(entry.message.details);
	if (state?.jobId === id) return state.state !== "running";
	// Stock's `wait`/`jobs` report: "### <id> [bash] — completed".
	return JSON.stringify(entry.message.content ?? "").includes(`### ${id} [`);
}

/**
 * Background bash jobs the processes this one replaced started and never settled: they took them down. Their entries
 * are the ones journaled before `startedAt`, this process's start (epoch ms), never cut at a `session_exit` alone,
 * which stock does not journal for a SIGKILL or a crash and not always when its stdin closes. The life looked at
 * starts after the second-to-last `session_exit` among them: the last one may be the dying process's own (stock
 * journals it before the turn's abort) or the one before it, which then had its own relaunch; a job an earlier
 * relaunch already named (`RESTART_JOBS_MESSAGE`) counts as settled.
 */
export function interruptedJobs(branch: readonly JournalEntry[], startedAt: number): InterruptedJob[] {
	return runningJobs(replacedLife(branch, startedAt), branch).map(({ toolCallId: _call, ...job }) => job);
}

/**
 * Every background bash job of `branch` that never settled, whatever process started it, with the call that started
 * it: the ones a kept runner (`kept-jobs.ts`) may still run, also across several relaunches.
 */
export function unsettledJobs(branch: readonly JournalEntry[]): Array<InterruptedJob & { toolCallId: string }> {
	const current = afterClear(branch);
	return runningJobs(current, current);
}

/** The jobs `entries` (part of `branch`) started that no later entry of `branch` settles. */
function runningJobs(
	entries: readonly JournalEntry[],
	branch: readonly JournalEntry[],
): Array<InterruptedJob & { toolCallId: string }> {
	const jobs: Array<InterruptedJob & { toolCallId: string }> = [];
	entries.forEach((entry, index) => {
		const message = entry.message;
		if (entry.type !== "message" || message?.role !== "toolResult" || !message.toolCallId) return;
		const state = asyncState(message.details);
		if (state?.state !== "running" || state.type !== "bash") return;
		if (branch.slice(branch.indexOf(entry) + 1).some(later => settles(later, state.jobId))) return;
		let call: { command: string; intent?: string } | undefined;
		for (let back = index - 1; back >= 0 && call === undefined; back--) {
			const candidate = entries[back];
			if (candidate) call = toolCallArguments(candidate, message.toolCallId);
		}
		if (call !== undefined && !jobs.some(job => job.id === state.jobId)) {
			jobs.push({ id: state.jobId, ...call, toolCallId: message.toolCallId });
		}
	});
	return jobs;
}

/**
 * The entries the processes this one replaced journaled in their last life: those before `startedAt`, this process's
 * start (epoch ms), after the second-to-last `session_exit` among them (see {@link interruptedJobs}).
 */
function replacedLife(branch: readonly JournalEntry[], startedAt: number): JournalEntry[] {
	const earlier = afterClear(branch).filter(entry => journaledBefore(entry, startedAt));
	const exits = earlier.flatMap((entry, index) => (isExit(entry) ? [index] : []));
	return earlier.slice((exits.at(-2) ?? -1) + 1);
}

/**
 * The background `task` subagents the processes this one replaced started in their last life and never settled, that
 * the restore did not revive (`revived`): stock revives none that is isolated (a worktree of its own) or lacks a
 * `session_init`, and its result never comes, so the agent is told to start again what the work still needs. Read from
 * each backgrounded `task` call's result (`details.async` running, `details.progress` the spawns still pending or
 * running when the call returned; a blocking spawn had finished by then), settled as a bash job is (`settles`: stock's
 * delivery, a `wait` report, an earlier restart's notice).
 */
export function stoppedSubagents(
	branch: readonly JournalEntry[],
	startedAt: number,
	revived: readonly string[],
): RevivedSubagent[] {
	const ids: string[] = [];
	for (const entry of replacedLife(branch, startedAt)) {
		const message = entry.message;
		if (entry.type !== "message" || message?.role !== "toolResult" || !isObject(message.details)) continue;
		const state = asyncState(message.details);
		const progress = message.details.progress;
		if (state?.type !== "task" || state.state !== "running" || !Array.isArray(progress)) continue;
		const later = branch.slice(branch.indexOf(entry) + 1);
		for (const spawn of progress) {
			if (!isObject(spawn) || typeof spawn.id !== "string") continue;
			if (spawn.status !== "pending" && spawn.status !== "running") continue;
			const id = spawn.id;
			if (ids.includes(id) || revived.includes(id) || later.some(next => settles(next, id))) continue;
			ids.push(id);
		}
	}
	return revivedSubagents(branch, ids);
}

/**
 * The goal mode the earlier processes journaled last was an active goal (`goal`, not `goal_paused`). Their entries are
 * the ones journaled before `startedAt`, this process's start (epoch ms): stock pauses an active goal when the session
 * loads, so this process's own `goal_paused` comes after. No `session_exit` is needed: stock journals none for a
 * SIGKILL or a crash, and not always when its RPC client closes stdin mid-turn, which is what a killed or quitting
 * Momo does (omp 18.11 journaled only the aborted turn).
 */
export function goalActiveAtExit(branch: readonly JournalEntry[], startedAt: number): boolean {
	const mode = branch.findLast(entry => entry.type === "mode_change" && journaledBefore(entry, startedAt));
	return mode?.mode === "goal";
}

function journaledBefore(entry: JournalEntry, at: number): boolean {
	const time = entry.timestamp === undefined ? Number.NaN : Date.parse(entry.timestamp);
	return Number.isFinite(time) && time < at;
}

/**
 * A turn the replaced process's last exit left cut off, which stock's own restore reads as finished: the exit record
 * and, when the dying turn wrote it, the aborted reply that follows the exit (`abort`); undefined for anything else.
 *
 * Stock records `session_exit` as `normal` when it disposes the session on stdin EOF (how Momo stops an omp at a
 * quit), with `pendingToolCalls` only while a tool runs. Its `findUnfinishedTurn` (session/exit-diagnostics.ts) reads
 * a normal exit with nothing pending as a turn that ended, and a branch whose last message is a terminal assistant
 * reply (an aborted one included) as finished too, so its `restoreInterruptedTurn` goes on with nothing. Two shapes:
 * - Nothing after the exit: the dying turn's abort record never reached the journal because the cut landed before the
 *   model call (the agent loop stops there without a message) or the process ended first (stdout EPIPE as the app goes:
 *   stock's graceful quit). v0.41.0's update restart left exactly that: a bash result, then the exit record.
 * - The dying turn's own records after the exit: from omp 18.18.2 the unwinding loop's aborted tool result (a `wait`
 *   included) and its "Request was aborted" reply reach the journal after the exit, ending it on that reply. The prompt
 *   journaled as the process ends can sit before them. Main ci on eda2f800 (9 Nov 2026): a quit while omp prepared the
 *   first request and a parent cut in `wait` both came back `turn: false`.
 *
 * The caller (a relaunch the host makes for a turn it saw running) closes the turn with stock's own interrupted-turn
 * record, built without the exit and without `abort`, so stock's restore continues it. The tail (past `abort`) is a
 * prompt or a tool result nothing answered; a tool result that closes a failed or aborted reply ended its turn
 * (stock's rule). Only an exit of the processes this one replaced (journaled before `startedAt`) counts, and a tool
 * still pending at it counts only with `abort` after it (otherwise stock reruns that tool itself). A prompt journaled
 * after the exit with no reply, or any message that is not the dying abort, is left to stock.
 */
export function requestCutAtExit(
	entries: readonly JournalEntry[],
	startedAt: number,
): { exit: JournalEntry; abort?: JournalEntry } | undefined {
	const branch = afterClear(entries);
	const exitAt = branch.findLastIndex(isExit);
	const exit = branch[exitAt];
	if (!exit || !journaledBefore(exit, startedAt) || !isObject(exit.data)) return undefined;
	const { kind, pendingToolCalls } = exit.data;
	if (kind !== "normal") return undefined;
	const after = branch.slice(exitAt + 1).filter(entry => entry.type === "message");
	const last = after.at(-1);
	const abort = last && isDyingAbort(last, startedAt) ? last : undefined;
	if (after.length > 0 && !abort) return undefined;
	// A note journaled after the aborted reply hides it from stock's retry; `turnCutBehindNotes` continues that turn.
	if (
		abort &&
		branch
			.slice(branch.indexOf(abort) + 1)
			.some(entry => entry.type === "custom_message" && entry.customType !== EVAL_STATE_CONTEXT)
	) {
		return undefined;
	}
	if (!abort && Array.isArray(pendingToolCalls) && pendingToolCalls.length > 0) return undefined;
	const messages = branch.filter(entry => entry.type === "message" && entry !== abort);
	const tail = messages.at(-1)?.message?.role;
	const cut = abort ? { exit, abort } : { exit };
	if (tail === "user") return cut;
	if (tail !== "toolResult") return undefined;
	const reply = messages.findLast(entry => entry.message?.role === "assistant")?.message?.stopReason;
	return reply === "error" || reply === "aborted" ? undefined : cut;
}

/** Stock's reason on the record exit recovery closes an unfinished turn with (exit-diagnostics.ts `INTERRUPTED_TURN_ERROR`). */
const INTERRUPTED_TURN_ERROR = "Previous OMP process exited before completing the turn.";

/** The aborted reply a dying turn journals as its loop unwinds: not a user's Stop (journaled before the exit) nor stock's own interrupted-turn record. */
function isDyingAbort(entry: JournalEntry, startedAt: number): boolean {
	const message = entry.message;
	return (
		message?.role === "assistant" &&
		message.stopReason === "aborted" &&
		message.errorMessage !== INTERRUPTED_TURN_ERROR &&
		journaledBefore(entry, startedAt)
	);
}

/**
 * The journal's end a restore judged, for the host's log (`restored: nothing` says why): the last message's role and
 * stop reason, and the last process exit after it (`exit normal`, `+pending` with tool calls in flight) or `no exit`.
 */
export function journalEnd(entries: readonly JournalEntry[]): string {
	const branch = afterClear(entries);
	const tailAt = branch.findLastIndex(entry => entry.type === "message");
	const tail = branch[tailAt]?.message;
	const exit = branch.slice(tailAt + 1).findLast(isExit)?.data;
	const kind = isObject(exit) && typeof exit.kind === "string" ? exit.kind : undefined;
	const pending = isObject(exit) && Array.isArray(exit.pendingToolCalls) && exit.pendingToolCalls.length > 0;
	const message = tail ? [tail.role, tail.stopReason].filter(Boolean).join("/") : "no message";
	return `${message}, ${kind ? `exit ${kind}${pending ? "+pending" : ""}` : "no exit"}`;
}

/**
 * A turn the processes this one replaced ended aborted or failed (the quit cut it mid-tool, and stock journaled the
 * aborted result and reply), with a custom message journaled after that reply and nothing anyone typed since.
 *
 * Stock's `retry` (session/turn-recovery.ts `retryableAssistantTurnEnd`) reads the conversation's end past its eval
 * snapshots only, so any other custom message after the aborted reply hides it and `/retry` answers "Nothing to retry".
 * The v0.48.0 → v0.49.0 update restart left exactly that in two sessions: a report the bridge handed the session once
 * the abort left it idle (`momo.mail`), and a follow-up stock had queued since an earlier relaunch, journaled at the
 * abort with its old timestamp. With only eval snapshots after the reply stock's retry continues it, so this is false.
 * The caller (a relaunch the host makes for a turn it saw running) continues it with one follow-up instead.
 */
export function turnCutBehindNotes(entries: readonly JournalEntry[], startedAt: number): boolean {
	const branch = afterClear(entries);
	const tailAt = branch.findLastIndex(entry => entry.type === "message");
	const tail = branch[tailAt];
	const message = tail?.message;
	if (!tail || message?.role !== "assistant" || !journaledBefore(tail, startedAt)) return false;
	if (message.stopReason !== "aborted" && message.stopReason !== "error") return false;
	return branch
		.slice(tailAt + 1)
		.some(entry => entry.type === "custom_message" && entry.customType !== EVAL_STATE_CONTEXT);
}

/**
 * How long before the parent's exit record one stop journals a subagent's own: a quit's cleanup pass records every
 * session's exit at once (26 Oct 2026: the subagents' 4–23 ms before the parent's), far inside Momo's 4 s grace
 * between closing an omp's stdin and ending it.
 */
const STOP_SPAN_MS = 5_000;

/**
 * The entries a stop of the processes this one replaced journaled in a background subagent's transcript (indices,
 * newest first; empty when it left none), which hide from stock's restore that the subagent was mid-turn: `entries`
 * are its transcript, `parent` the session's journal. Without them the transcript ends where the stop cut it, and the
 * caller closes that turn with stock's own interrupted-turn record, which stock declines for a finished reply or a tool
 * result that closes a failed one; stock then revives the subagent.
 *
 * Two stops leave a subagent in the middle of a turn that stock's `hasRestorableTurn` reads as finished, so the
 * relaunch revived nothing, the parent's `wait` found nothing to wait for and the work was lost:
 * - Closing omp's stdin (Momo's app quit) disposes the session; the task executor parks its subagents without a
 *   tombstone (abort kind `shutdown`) and their transcripts end on an aborted reply ("Request was aborted") and their
 *   own exit (24 Oct 2026, two subagents, ~40 min redone).
 * - The app going away under omp (an update swap) breaks its stdout; stock's stdout-disconnect handling quits at once,
 *   journaling every session's exit as `normal` (reason `manual`) with nothing pending while a subagent waits for its
 *   model's answer, then an aborted reply or none at all (26 Oct 2026, four subagents).
 * Only a SIGKILL or a crash leaves the unanswered call stock revives.
 *
 * The marks: the subagent's own exit records journaled from `STOP_SPAN_MS` before the parent's last `session_exit`
 * before `startedAt` (this process's start, epoch ms), and an aborted reply journaled at or after that exit (the
 * subagent's abort follows the parent's dispose within moments), all before `startedAt`. An abort from before that exit
 * (the parent cancelled the job, a runtime limit), an exit of an earlier stop, or a parent that journaled no exit proves
 * nothing, so the subagent stays as it is; one the user stopped has a tombstone, which the caller checks. The caller also
 * leaves to stock a transcript it already revives (`hasRestorableTurn`).
 */
export function shutdownMarks(
	entries: readonly JournalEntry[],
	parent: readonly JournalEntry[],
	startedAt: number,
): number[] {
	const exit = parent.findLast(entry => isExit(entry) && journaledBefore(entry, startedAt));
	const exitAt = exit?.timestamp === undefined ? Number.NaN : Date.parse(exit.timestamp);
	if (!Number.isFinite(exitAt)) return [];
	const marks: number[] = [];
	for (let index = entries.length - 1; index >= 0; index--) {
		const entry = entries[index];
		if (!entry) continue;
		const at = entry.timestamp === undefined ? Number.NaN : Date.parse(entry.timestamp);
		if (isExit(entry)) {
			if (at >= exitAt - STOP_SPAN_MS && at < startedAt) marks.push(index);
			continue;
		}
		if (entry.type !== "message") continue;
		const { role, stopReason } = entry.message ?? {};
		if (role !== "assistant" || stopReason !== "aborted" || !(at >= exitAt && at < startedAt)) break;
		marks.push(index);
	}
	return marks;
}

/**
 * How long after a process's exit record the session's own journal can still hold that process's last records (an
 * aborted reply came 5.4 s after the exit, a second exit 19 s: 28 Oct 2026). A conversation entry later than this is
 * another process's.
 */
const NEXT_PROCESS_MS = 60_000;

/**
 * Whether a stop before the last one cut the background subagent whose transcript is `entries`, and the session has gone
 * on since: stock's `restoreSession` revives every subagent it finds mid-turn whatever its age, so a relaunch that
 * ran a restore for the session (a turn was running) revived a subagent that an earlier relaunch, with no turn running
 * and so no restore, had left cut. On 30 Oct 2026 that was `OsInstallLock`: the parent's omp restart (SIGTERM, 29 Oct
 * 20:33:27) cut it 12 s after it started, three relaunches ran no restore for the idle session, its work went to a new
 * subagent that finished, and the 06:37:02 relaunch revived the old one, ten hours on, to do it again.
 *
 * A subagent is revived only by the relaunch right after the stop that cut it. `entries` is its transcript, `parent` the
 * session's journal, `startedAt` this process's start (epoch ms). The stop that cut it is the first exit record of the
 * parent's from `STOP_SPAN_MS` before the subagent's last entry (a quit's cleanup pass records the subagent's exit a few
 * ms before the parent's); that process ended there. The session went on past it when the parent journaled a message
 * more than `NEXT_PROCESS_MS` later and before this process started: a later process lived and ran no restore for the
 * subagent, since one that had would have written to its transcript. False for a subagent with an entry from this
 * process (it runs), one the last stop cut (no later message), one cut by a parent killed without an exit record (no
 * exit to date it by), and a transcript or journal without times: it stays as stock reads it.
 */
export function cutByEarlierStop(
	entries: readonly JournalEntry[],
	parent: readonly JournalEntry[],
	startedAt: number,
): boolean {
	const timeOf = (entry: JournalEntry) => (entry.timestamp === undefined ? Number.NaN : Date.parse(entry.timestamp));
	let lastAt = Number.NEGATIVE_INFINITY;
	for (const entry of entries) {
		const at = timeOf(entry);
		if (at > lastAt) lastAt = at;
	}
	if (!Number.isFinite(lastAt) || lastAt >= startedAt) return false;
	let stopAt = Number.POSITIVE_INFINITY;
	for (const entry of parent) {
		const at = timeOf(entry);
		if (isExit(entry) && at >= lastAt - STOP_SPAN_MS && at < startedAt && at < stopAt) stopAt = at;
	}
	if (!Number.isFinite(stopAt)) return false;
	return parent.some(entry => {
		const at = timeOf(entry);
		return entry.type === "message" && at > stopAt + NEXT_PROCESS_MS && at < startedAt;
	});
}

/** A subagent stock `restoreSession` revived: its id, what it was asked to do and what the stop cut it in. */
export interface RevivedSubagent {
	id: string;
	/** The assignment's `Title:` line, else its first line (assignmentHeadline). */
	intent?: string;
	/** The tool calls the stop cut (`cutCallsLabel`), when it was in the middle of some. */
	doing?: string;
}

/** Longest intent a list line carries. */
const INTENT_MAX_CHARS = 120;

/** The assignment of the latest `task` call that spawned `id` (stock names a spawned agent after its `name`). */
function assignmentOf(branch: readonly JournalEntry[], id: string): string | undefined {
	for (let index = branch.length - 1; index >= 0; index--) {
		if (branch[index]?.type === "reset_boundary") break;
		const content = branch[index]?.message?.role === "assistant" ? branch[index]?.message?.content : undefined;
		if (!Array.isArray(content)) continue;
		for (const block of content) {
			if (!isObject(block) || block.type !== "toolCall" || block.name !== "task" || !isObject(block.arguments))
				continue;
			const tasks = block.arguments.tasks;
			const item = Array.isArray(tasks) ? tasks.find(task => isObject(task) && task.name === id) : undefined;
			if (isObject(item) && typeof item.task === "string") return item.task;
		}
	}
	return undefined;
}

/**
 * The revived subagents `ids` with the intent the session's journal gave each (none for one it did not spawn) and what
 * the stop cut each one in (`doing`, from its own transcript).
 */
export function revivedSubagents(
	branch: readonly JournalEntry[],
	ids: readonly string[],
	doing: (id: string) => string | undefined = () => undefined,
): RevivedSubagent[] {
	return ids.map(id => {
		const headline = assignmentHeadline(assignmentOf(branch, id));
		const cut = doing(id);
		return {
			id,
			...(headline
				? { intent: headline.length > INTENT_MAX_CHARS ? `${headline.slice(0, INTENT_MAX_CHARS - 1)}…` : headline }
				: {}),
			...(cut ? { doing: cut } : {}),
		};
	});
}

/** A tool call a stop cut before it returned: stock's `session_exit.pendingToolCalls` item. */
export interface CutCall {
	name: string;
	/** The call's own `i` argument. */
	intent?: string;
}

function cutCall(value: unknown): CutCall | undefined {
	if (!isObject(value) || typeof value.toolName !== "string") return undefined;
	const args = isObject(value.args) ? value.args : {};
	const intent = (typeof value.intent === "string" ? value.intent : typeof args.i === "string" ? args.i : "").trim();
	return intent ? { name: value.toolName, intent } : { name: value.toolName };
}

/**
 * The tool calls the last stop cut in a subagent's transcript, oldest first; empty when its last process did not end in
 * the middle of a call. That is stock's `session_exit` record with `pendingToolCalls` and, after it, nothing but the
 * records that close such a turn: "outcome unknown" results (failed tool results) and stock's interrupted-turn record
 * (an aborted reply with no content). Anything else after the exit (a reply, a prompt, a later exit) means the
 * transcript went on. The restart note names them (`details.subagents[].doing`), so the transcript says what the
 * subagent was doing when the restart cut it.
 */
export function cutCalls(entries: readonly JournalEntry[]): CutCall[] {
	for (let index = entries.length - 1; index >= 0; index--) {
		const entry = entries[index];
		if (!entry) continue;
		if (isExit(entry)) {
			const pending = isObject(entry.data) ? entry.data.pendingToolCalls : undefined;
			return Array.isArray(pending) ? pending.flatMap(item => cutCall(item) ?? []) : [];
		}
		if (entry.type !== "message") continue;
		const { role, stopReason, content, isError } = entry.message ?? {};
		if (role === "toolResult" && isError === true) continue;
		if (role === "assistant" && stopReason === "aborted" && Array.isArray(content) && content.length === 0) continue;
		return [];
	}
	return [];
}

/** What the stop cut a subagent in, for the transcript's label: each call's tool and intent, cut at 120 chars. */
export function cutCallsLabel(calls: readonly CutCall[]): string | undefined {
	if (calls.length === 0) return undefined;
	const label = calls.map(call => (call.intent ? `${call.name}: ${call.intent}` : call.name)).join(", ");
	return label.length > INTENT_MAX_CHARS ? `${label.slice(0, INTENT_MAX_CHARS - 1)}…` : label;
}

/**
 * What the relaunch did with the session's own turn: nothing to go on with (`idle`), a cut-off turn stock's retry
 * cannot see that the follow-up continues (`cut`, `turnCutBehindNotes`), or a turn stock's restore continues itself
 * (`restored`), which the follow-up joins as a steer.
 */
export type RestartTurn = "idle" | "cut" | "restored";

/**
 * The agent's text. Model-facing only: the transcript shows one muted line per kind from the details (the
 * renderer's RestartNote), never this text. `- <id>` starts each list line (`settles` reads a job's `- <id>:`); the
 * intent follows so the agent can judge whether a job's result is still needed, or what a subagent is doing.
 */
function restartNotice(
	jobs: readonly InterruptedJob[],
	subagents: readonly RevivedSubagent[],
	turn: RestartTurn,
	stopped: readonly RevivedSubagent[],
	processes: LeftProcesses,
): string {
	const lines: string[] = [];
	if (turn === "cut") {
		lines.push(
			"Momo restarted while you were working and cut your turn off before it finished; the call it stopped shows as aborted above.",
			"Carry on with the task: run that call again if its result is still needed.",
		);
	}
	if (jobs.length > 0) {
		lines.push(
			"Momo restarted and stopped these background jobs before they finished; their results will not arrive:",
			...jobs.map(job => `- ${job.id}: ${job.intent ? `${job.intent} — ` : ""}\`${job.command}\``),
			"Start again, in the background, only the jobs the work still needs; skip any whose result no longer matters.",
		);
	}
	if (stopped.length > 0) {
		lines.push(
			"Momo restarted and these background agents you started stopped with it; they did not come back and their results will not arrive:",
			...stopped.map(agent => `- ${agent.id}: ${agent.intent ?? "background agent"}`),
			"Check what each one already did, then start again only the ones the work still needs; skip any whose result no longer matters.",
		);
	}
	if (processes.running.length > 0) {
		const closed = processes.running.some(item => item.outputClosed);
		lines.push(
			"These processes your commands started before Momo restarted are still running; they are yours as before (pid, program, what was observed):",
			...processes.running.map(leftProcessLine),
			closed
				? "Use them as they are. A write by one whose output path is closed fails; one marked spinning may be retrying that. If the work needs such a one, end it yourself and start it again with its output going to a file."
				: "Use them as they are; do not start them again.",
		);
	}
	if (processes.ended.length > 0) {
		lines.push(
			"Momo ended these processes your commands had started: their output path was closed, its other end closed, and they kept spinning in every sample (pid, program, what was observed):",
			...processes.ended.map(leftProcessLine),
			"Start again only the ones the work still needs, with their output going to a file.",
		);
	}
	if (subagents.length > 0) {
		lines.push(
			"These background agents you started are working again; their results reach you as usual:",
			...subagents.map(agent => `- ${agent.id}${agent.intent ? `: ${agent.intent}` : ""}`),
			turn === "restored"
				? "Each one's first answer after the restart can take several minutes; that is not a stall. Keep supervising them as before."
				: "Check on them, tell the user in a sentence or two what is still in progress, and keep supervising them as before.",
		);
	}
	lines.push(
		subagents.length > 0
			? "Say nothing about the restart, this notice or how the work came back: no recap of it, no apology, no question."
			: "Say nothing about the restart or this notice: no recap, no apology, no question. Carry on with the task as if nothing happened.",
	);
	return lines.join("\n");
}

/** What the transcript's muted lines read from the message: ids and intents, never a job's command. */
export interface RestartDetails {
	jobs: Array<{ id: string; intent?: string }>;
	subagents?: Array<{ id: string; intent?: string; doing?: string }>;
	/** The follow-up also continues a turn the restart cut off. */
	turn?: true;
}

/** The one follow-up a relaunch's restore sends the agent: a displayed custom message, shown as muted lines. */
export interface RestartFollowUp {
	customType: typeof RESTART_JOBS_MESSAGE | typeof RESTART_SUBAGENTS_MESSAGE | typeof RESTART_TURN_MESSAGE;
	content: string;
	details: RestartDetails;
}

const listed = (items: readonly { id: string; intent?: string }[]) =>
	items.map(item => (item.intent ? { id: item.id, intent: item.intent } : { id: item.id }));

const listedSubagents = (items: readonly RevivedSubagent[]) =>
	items.map(({ id, intent, doing }) => ({ id, ...(intent ? { intent } : {}), ...(doing ? { doing } : {}) }));

/**
 * The relaunch's one follow-up, or undefined when it has nothing to say: the cut-off jobs, the revived subagents, what
 * happened to the session's own turn (`RestartTurn`), the background subagents the restart stopped for good
 * (`stopped`, counted with the jobs in the transcript's line) and what the session's commands left running
 * (`processes`, named only to a turn that goes on: alone they never start one). One message, so one turn.
 */
export function restartFollowUp(
	jobs: readonly InterruptedJob[],
	subagents: readonly RevivedSubagent[],
	turn: RestartTurn = "idle",
	stopped: readonly RevivedSubagent[] = [],
	processes: LeftProcesses = { running: [], ended: [] },
): RestartFollowUp | undefined {
	const left = processes.running.length > 0 || processes.ended.length > 0;
	if (
		jobs.length === 0 &&
		stopped.length === 0 &&
		subagents.length === 0 &&
		turn !== "cut" &&
		!(left && turn === "restored")
	)
		return undefined;
	return {
		customType:
			jobs.length > 0 || stopped.length > 0
				? RESTART_JOBS_MESSAGE
				: subagents.length > 0
					? RESTART_SUBAGENTS_MESSAGE
					: RESTART_TURN_MESSAGE,
		content: restartNotice(jobs, subagents, turn, stopped, processes),
		details: {
			jobs: listed([...jobs, ...stopped]),
			...(subagents.length > 0 ? { subagents: listedSubagents(subagents) } : {}),
			...(turn === "cut" ? { turn: true as const } : {}),
		},
	};
}
