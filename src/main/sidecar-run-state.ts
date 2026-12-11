/**
 * A tab's turn state, read from its sidecar's events. The local pool and the
 * tabs this machine hosts for paired devices share it, so "running" means the
 * same thing on every machine, and both report the same facts to their
 * computer's resume coordinator (turn-resume.ts).
 */
import type { IpcRetrySaga, IpcTabRunOutcome } from "../shared/ipc-types";
import type { AgentMessage, AgentSessionEvent } from "../shared/rpc-types";

import { hub, sharedInstance } from "./core/hub";

const rules = sharedInstance("poolRules");

function hostedRun<T>(input: object): T {
	return hub().callOnce<T>(rules, "hostedRun", input);
}

export interface RunState {
	/** agent_start seen, its run not yet over. */
	running: boolean;
	/** The prompt yielded while background work can still wake the session. */
	awaitingSettled: boolean;
	/** A turn runs in front: agent_start seen, its last attempt not yet ended (`running` also covers settling). */
	turn: boolean;
	/**
	 * Inside stock's auto-retry saga (`auto_retry_start` until `auto_retry_end`; a recovered saga closes once the retried
	 * answer settled): its latest attempt. Its coalesced agent_end is not the end of the run.
	 */
	saga?: IpcRetrySaga;
	/** The saga's coalesced agent_end arrived while the retry was still outstanding. */
	endedWhileRetrying: boolean;
	/** Compaction state (automatic, or a manual pass anyone asked for) once observed since the spawn; true blocks session mutation. */
	compacting?: boolean;
	/**
	 * When the current turn started (its agent_start, this process's clock), kept while background work follows it;
	 * absent while no run is on. The work board's clock and main's `busySince` read it.
	 */
	since?: number;
}

/** A {@link RunState} as another side reads it (the remote `run` tab event, `TabRunArg`). */
export interface RunReading {
	running: boolean;
	turn: boolean;
	compacting?: boolean;
	elapsedMs?: number;
	/** The open retry saga, its attempt's start as elapsed time; `ended`: its coalesced agent_end already came. */
	saga?: Omit<IpcRetrySaga, "startedAt"> & { elapsedMs: number; ended: boolean };
}

/** A fresh spawn's state, and what a restart or crash leaves: the run dies with the process. */
export function idleRun(): RunState {
	return { running: false, awaitingSettled: false, turn: false, endedWhileRetrying: false };
}

export function runBusy(run: RunState): boolean {
	return run.running || run.compacting === true;
}

/**
 * The run is still on only because stock reports background work (subagents, async jobs, a queued wake) that can
 * wake the session: its turn ended. Tab info's `settling`; the session cards draw it as `background`.
 */
export function runSettling(run: RunState): boolean {
	return run.running && !run.turn;
}

/**
 * How a run stands, for a party that saw none of its events: a device re-attaching to a paired host's tab, a window
 * or a device joining a tab another one runs. The start goes as elapsed time, since no clock between two computers is
 * shared. An open retry saga goes too: a view that heard none of its `auto_retry_start` read the failed attempt as the
 * turn's end (31 Oct 2026, a paired desktop showed the failure card for the whole retried request).
 */
export function runReading(run: RunState, now = Date.now()): RunReading {
	return hostedRun({ op: "read", run, now });
}

export function runFromReading(reading: RunReading, kept?: RunState, now = Date.now()): RunState {
	return hostedRun({ op: "join", reading, kept, now });
}

/** Callers holding the run object observe settlement and events in the same listener. */
function update(run: RunState, next: RunState): void {
	delete run.saga;
	delete run.since;
	Object.assign(run, next);
}

export function settleRun(run: RunState, settled: boolean): void {
	update(run, hostedRun({ op: "settle", run, settled, now: Date.now() }));
}

export function applyRunEvent(run: RunState, event: AgentSessionEvent, now = Date.now()): boolean {
	return trackRunEvent({ run }, event, now);
}

/** A tab's run state plus what the resume rules read from it (turn-resume.ts `ResumeFact`). */
export interface RunTracking {
	run: RunState;
	/** How the last finished run ended; cleared when the next run starts. */
	lastRun?: IpcTabRunOutcome;
	/** The user pressed Stop since the run began: a relaunch must not resume it. Cleared by the next agent_start. */
	stopped?: boolean;
	/** Stock's auto-retry waiting for its next attempt: set by `auto_retry_start`, cleared by its end or a new run. */
	retry?: { errorMessage: string };
	/** A failed attempt coalesced into stock's retry saga had already started a paid response. */
	retryBlocked?: boolean;
}

/** The core needs only the final reply's text and evidence that a response began. Images and tool payloads stay here. */
function messageFacts(message: AgentMessage) {
	const { role, stopReason, api, provider, responseId, ttft, errorMessage, content } = message;
	return {
		role,
		stopReason,
		api,
		provider,
		responseId,
		ttft,
		errorMessage,
		claudeApiRoute: !!message.claudeApiRoute,
		content: Array.isArray(content)
			? content.map(part => (part.type === "text" ? { type: "text", text: part.text } : {}))
			: content,
	};
}

/** Token deltas and tool progress never cross the hub for run tracking. */
function runEvent(event: AgentSessionEvent): object | undefined {
	switch (event.type) {
		case "agent_start":
		case "auto_compaction_start":
		case "auto_compaction_end":
		case "manual_compaction_start":
		case "manual_compaction_end":
			return { type: event.type };
		case "auto_retry_start":
		case "auto_retry_end":
			return event;
		case "message_end":
			return event.message.role === "assistant" && event.message.stopReason === "error"
				? { type: event.type, message: messageFacts(event.message) }
				: undefined;
		case "agent_end": {
			const last = event.messages?.findLast(m => m.role === "assistant");
			return { type: event.type, isTerminal: event.isTerminal, messages: last ? [messageFacts(last)] : [] };
		}
		default:
			return undefined;
	}
}

export function trackRunEvent(tab: RunTracking, event: AgentSessionEvent, now = Date.now()): boolean {
	const input = runEvent(event);
	if (!input) return false;
	const change = hostedRun<{
		run: RunState;
		ended: boolean;
		retryBlocked: boolean;
		lastRun?: IpcTabRunOutcome | null;
		retry?: RunTracking["retry"] | null;
		stopped?: boolean;
	}>({ op: "event", event: input, now, run: tab.run, retryBlocked: tab.retryBlocked });
	update(tab.run, change.run);
	if (change.retryBlocked) tab.retryBlocked = true;
	else delete tab.retryBlocked;
	if ("lastRun" in change) tab.lastRun = change.lastRun ?? undefined;
	if ("retry" in change) tab.retry = change.retry ?? undefined;
	if ("stopped" in change) tab.stopped = change.stopped;
	return change.ended;
}

export function claudeRetryBlocked(last: AgentMessage): boolean {
	return hostedRun({ op: "retryBlocked", message: messageFacts(last) });
}
