/**
 * Composer / session-action state stock RPC does not expose: user eval and
 * excluded bash, in-place context reset, the pending forced tool, prewalk
 * disarm, report data (/context, /tools, /jobs, /share) and the get_state
 * extras. Each method reads the same AgentSession surface the TUI command
 * drives; modules beyond the session are imported lazily so one moved internal
 * fails its own method, not the whole bridge.
 */
import { createHash } from "node:crypto";
import { join } from "node:path";
import type { AssistantMessage } from "@oh-my-pi/pi-ai";
import type { AgentSession } from "@oh-my-pi/pi-coding-agent/session/agent-session";
import type { RestoreOptions } from "@oh-my-pi/pi-coding-agent/task/restore";
import type { AgentMessage } from "../../src/shared/rpc-types";
import { requireFn } from "./capabilities";
import { activePins, claudeReplayBlocked, receipt } from "./claude-api-route-core";
import { buildCopyTargets, type MarkdownToken } from "./copy-targets";
import { guard } from "./health";
import { jobRows } from "./jobs-core";
import { keepSectionsOnRestore } from "./prompt-sections";
import {
	cutByEarlierStop,
	cutCalls,
	cutCallsLabel,
	goalActiveAtExit,
	interruptedJobs,
	type JournalEntry,
	journalEnd,
	leftProcessesOf,
	requestCutAtExit,
	restartFollowUp,
	revivedSubagents,
	shutdownMarks,
	stoppedSubagents,
	turnCutBehindNotes,
} from "./restart-core";
import { mountedToolEntries } from "./tool-presentation";
import type { BridgeMethods } from "./types";

type Session = AgentSession & Record<string, unknown>;

function record(params: unknown): Record<string, unknown> {
	return typeof params === "object" && params !== null ? (params as Record<string, unknown>) : {};
}

// ── Forced tool ──────────────────────────────────────────────────────────────
// Stock `setForcedToolChoice` keeps no readable record of the tool it forced, so
// the GUI's force (it never routes /force through the prompt) pushes the same
// [forced, "none"] sequence itself and tracks the name until the forced call is
// served or dropped — the fork's getForcedToolChoice/clearForcedToolChoice.
const USER_FORCE_LABEL = "user-force";
const pendingForce = new WeakMap<object, string>();

function forcedTool(session: Session): string | null {
	const tool = pendingForce.get(session);
	if (tool === undefined) return null;
	const labels: readonly string[] = session.toolChoiceQueue?.inspect?.() ?? [];
	if (labels.some(label => label.startsWith(USER_FORCE_LABEL))) return tool;
	// Served or dropped through a path that skipped our callbacks.
	pendingForce.delete(session);
	return null;
}

async function setForcedTool(session: Session, tool: string): Promise<{ tool: string | null }> {
	requireFn(session, "getActiveToolNames", "forceTool");
	requireFn(session, "toolChoiceQueue.pushSequence", "forceTool");
	const queue = session.toolChoiceQueue;
	if (!session.getActiveToolNames().includes(tool)) throw new Error(`Tool "${tool}" is not currently active.`);
	const toolChoice = await import("./omp/pi-coding-agent/utils/tool-choice");
	requireFn(toolChoice, "buildNamedToolChoice", "forceTool", "utils/tool-choice");
	const forced = toolChoice.buildNamedToolChoice(tool, session.model);
	if (!forced || typeof forced === "string")
		throw new Error("Current model does not support forcing a specific tool.");
	const settle = (choice: unknown) => {
		if (choice === forced && pendingForce.get(session) === tool) pendingForce.delete(session);
	};
	pendingForce.set(session, tool);
	queue.pushSequence([forced, "none"], {
		label: USER_FORCE_LABEL,
		// The forced call ran: the force is spent (the trailing "none" is bookkeeping).
		onResolved: info => settle(info.choice),
		// Explicit removals drop the force; aborted/errored turns replay it.
		onRejected: info => {
			if (info.reason === "unavailable" || info.reason === "removed" || info.reason === "cleared") {
				settle(info.choice);
				return "drop_sequence";
			}
			return "requeue";
		},
	});
	return { tool: forcedTool(session) };
}

function clearForcedTool(session: Session): { tool: null } {
	pendingForce.delete(session);
	requireFn(session, "toolChoiceQueue.removeByLabel", "forceTool");
	const queue = session.toolChoiceQueue;
	// Removing an in-flight force requeues it under the `-requeued` label first.
	queue.removeByLabel(USER_FORCE_LABEL);
	queue.removeByLabel(`${USER_FORCE_LABEL}-requeued`);
	return { tool: null };
}

// ── Share ────────────────────────────────────────────────────────────────────
async function shareContext(session: Session) {
	const share = await import("./omp/pi-coding-agent/export/share");
	const { cfgShareServerUrl, cfgShareStore, cfgShareRedactSecrets } = await import(
		"./omp/pi-coding-agent/commands/settings"
	);
	const redactionEnabled = cfgShareRedactSecrets.get(session.settings) === true;
	const options = {
		serverUrl: cfgShareServerUrl.get(session.settings),
		store: cfgShareStore.get(session.settings),
		state: session.state,
		obfuscator: redactionEnabled ? session.obfuscator : undefined,
	};
	return { share, options, redactionEnabled };
}

/** Local-only preview; the digest binds the snapshot and its upload destination. */
async function sharePreview(session: Session) {
	const { share, options, redactionEnabled } = await shareContext(session);
	const data = share.buildShareSnapshot(session.sessionManager, options);
	const preview = JSON.stringify(data, null, 2);
	const serverUrl = share.normalizeShareServerUrl(options.serverUrl);
	const store = options.store ?? "blob";
	const snapshotId = createHash("sha256")
		.update(JSON.stringify({ preview, serverUrl, store, redactionEnabled }))
		.digest("hex");
	// Stock trims at seal time; a throwaway seal tells whether the server budget will.
	let truncated = false;
	if (store === "blob" && typeof share.sealToFit === "function") {
		const key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt"]);
		truncated = (await share.sealToFit(key, data, share.SERVER_MAX_SEALED_BYTES)).truncated;
	}
	return {
		snapshotId,
		preview,
		serverUrl,
		store,
		redactionEnabled,
		...(truncated ? { truncated: true } : {}),
	};
}

// ── Restore ──────────────────────────────────────────────────────────────────
/** A subagent's transcript a restore wrote to, with its id. */
interface SubagentRecord {
	id: string;
	file: string;
}

/**
 * Ends the subagent's transcript with a normal exit record, which stock's `hasRestorableTurn` reads as a finished turn,
 * so no restore revives it. The record goes through stock's session writer; a transcript that cannot be written is
 * reported to `onFailure`, never blocks the restore of the others or of the session's own turn.
 */
async function closeSubagent(
	{ id, file }: SubagentRecord,
	reason: string,
	onFailure: (id: string, error: unknown) => void,
): Promise<void> {
	try {
		const { SessionManager } = await import("./omp/pi-coding-agent/session/session-manager");
		requireFn(SessionManager, "open", "relaunchResume", "session/session-manager");
		const writer = await SessionManager.open(file, undefined, undefined, { throwIfMissing: true });
		try {
			writer.appendCustomEntry("session_exit", { reason, kind: "normal", recordedAt: new Date().toISOString() });
		} finally {
			await writer.close();
		}
	} catch (error) {
		onFailure(id, error);
	}
}

/** What `closeShutdownSubagents` did and found. */
interface PreparedSubagents {
	/** The transcripts it gave stock's interrupted-turn record (the caller closes those stock did not revive). */
	appended: SubagentRecord[];
	/** What the last stop cut each subagent in (`cutCallsLabel`), by id, for the restart note's details. */
	doing: Map<string, string>;
}

/**
 * Prepares the background subagents of the last processes for stock's `restoreSession`, which revives every one it
 * reads as mid-turn, whatever its age. Returns the ones given stock's interrupted-turn record below, so the caller can
 * close those stock did not revive (`closeSubagent`): a record this restore wrote must not outlive it, or a later
 * relaunch would revive the subagent on it; and the tool calls the stop cut each one in.
 *
 * - A subagent a stop before the last one cut (`cutByEarlierStop`: the session has gone on past it) is closed, never
 *   revived: 30 Oct 2026, `OsInstallLock` was cut by an omp restart, its work was redone by another subagent, and a
 *   relaunch ten hours later revived it to do it again.
 * - A subagent the last stop cut in the middle of a turn that stock reads as finished (`shutdownMarks`: an aborted
 *   reply, or a clean exit record while the subagent waited for its model) gets stock's own interrupted-turn record, so
 *   stock revives it. The record is built from the transcript without those marks; a subagent stock cannot revive (no
 *   `session_init`, isolated) or whose turn stock reads as ended there is left alone.
 */
async function closeShutdownSubagents(
	session: Session,
	branch: readonly JournalEntry[],
	startedAt: number,
	onFailure: (id: string, error: unknown) => void,
): Promise<PreparedSubagents> {
	const sessionFile = session.sessionManager.getSessionFile();
	const doing = new Map<string, string>();
	if (!sessionFile?.endsWith(".jsonl") || !session.asyncJobManager) return { appended: [], doing };
	// Late imports isolate a moved stock internal from the other composer adapters.
	const { collectSubSessions } = await import("./omp/pi-coding-agent/session/sub-sessions");
	const diagnostics = await import("./omp/pi-coding-agent/session/exit-diagnostics");
	const { SessionManager, extractSessionInit } = await import("./omp/pi-coding-agent/session/session-manager");
	requireFn(diagnostics, "hasRestorableTurn", "relaunchResume", "session/exit-diagnostics");
	requireFn(diagnostics, "createInterruptedToolResults", "relaunchResume", "session/exit-diagnostics");
	requireFn(SessionManager, "open", "relaunchResume", "session/session-manager");
	const subSessions = await collectSubSessions(sessionFile);
	const appended: SubagentRecord[] = [];
	for (const [key, sub] of Object.entries(subSessions)) {
		if (sub.aborted) continue;
		// A subagent's transcript sits at `<session>/<id>.jsonl`, its children's under `<session>/<id>/`.
		const target = {
			id: sub.agentId,
			file: `${join(sessionFile.slice(0, -".jsonl".length), ...key.split("/"))}.jsonl`,
		};
		// What the stop cut it in, for the restart note (read only for the subagents stock revives).
		const cutIn = cutCallsLabel(cutCalls(sub.entries as readonly JournalEntry[]));
		if (cutIn) doing.set(sub.agentId, cutIn);
		if (diagnostics.hasRestorableTurn(sub.entries)) {
			if (cutByEarlierStop(sub.entries as readonly JournalEntry[], branch, startedAt)) {
				await closeSubagent(target, "stale-cut", onFailure);
			}
			continue;
		}
		const marks = new Set(shutdownMarks(sub.entries as readonly JournalEntry[], branch, startedAt));
		if (marks.size === 0) continue;
		const init = extractSessionInit(sub.entries);
		if (!init || init.isolated) continue;
		// What stock would have recorded had the stop not been read as a finished turn: it builds the records from the
		// transcript the stop cut, under the model of the subagent's last reply. Stock's own exit recovery (sdk.ts) first
		// answers each call the stop cut with an "outcome unknown" result, then closes the turn; without those results
		// the tail is a call nothing answered and an empty aborted reply, from which stock's retry has nothing to replay:
		// on 2 Nov 2026 four subagents cut in `bash` and `wait` calls were revived on it and each ended at once, empty.
		const reply = sub.entries.findLast(entry => entry.type === "message" && entry.message.role === "assistant");
		if (reply?.type !== "message") continue;
		const { api, provider, model } = reply.message as AssistantMessage;
		const cut = sub.entries.filter((_, index) => !marks.has(index));
		const interrupted = diagnostics.createInterruptedTurnAbortMessage(
			cut,
			{ api, provider, model },
			{ assumeExit: true },
		);
		if (!interrupted) continue;
		try {
			const writer = await SessionManager.open(target.file, undefined, undefined, { throwIfMissing: true });
			try {
				for (const result of diagnostics.createInterruptedToolResults(cut)) writer.appendMessage(result);
				writer.appendMessage(interrupted);
			} finally {
				await writer.close();
			}
			appended.push(target);
		} catch (error) {
			onFailure(sub.agentId, error);
		}
	}
	return { appended, doing };
}

// ── Methods ──────────────────────────────────────────────────────────────────
// One guard per action (capabilities.ts): a missing internal refuses only the methods that use it.
export const methods: BridgeMethods = {
	...guard("composerState", {
		/** The get_state fields stock omits. */
		"composer.state": async (_params, env) => {
			const session = env.session() as Session;
			const [{ agentPauseGate }, { realizesPriorityServiceTier, serviceTierFamily, shouldSendServiceTier }] =
				await Promise.all([import("./omp/pi-agent-core"), import("./omp/pi-ai")]);
			const model = session.model;
			const family = model === undefined ? undefined : serviceTierFamily(model);
			const pin = activePins.get(session);
			return {
				cwd: session.sessionManager.getCwd(),
				autoRetryEnabled: session.autoRetryEnabled,
				...(pin && { claudeApiRoute: receipt(pin) }),
				thinkingConfigured: session.configuredThinkingLevel(),
				prewalkArmed: session.getPrewalkState?.() !== undefined,
				agentsPaused: agentPauseGate?.paused === true,
				agentsPausedAt: agentPauseGate?.pausedAt,
				// Stock `setFastMode`'s own precondition (`/fast on`), narrowed to models whose priority tier is
				// realized on the wire: no Fast switch that would change nothing.
				fastModeSupported:
					model !== undefined &&
					family !== undefined &&
					(family !== "openai" || shouldSendServiceTier("priority", model)) &&
					realizesPriorityServiceTier("priority", model),
				// Stock `setUltrafastMode`'s own precondition (`/fast ultra`).
				ultrafastSupported: model !== undefined && family === "openai" && shouldSendServiceTier("ultrafast", model),
				ultrafastEnabled: session.isUltrafastModeEnabled(),
			};
		},
	}),
	...guard("ultrafast", {
		/** Stock `/fast ultra` / `/fast off` for the active model; reports the fast state it left. */
		"composer.set_ultrafast": async (params, env) => {
			const session = env.session() as Session;
			const { enabled } = record(params);
			if (typeof enabled !== "boolean") throw new Error("set_ultrafast requires boolean enabled");
			if (!session.setUltrafastMode(enabled)) throw new Error("Ultrafast is unavailable for the current model.");
			return {
				enabled: session.isFastModeEnabled(),
				active: session.isFastModeActive(),
				ultrafast: session.isUltrafastModeEnabled(),
			};
		},
	}),
	...guard("pythonEval", {
		"composer.eval": async (params, env) => {
			const session = env.session() as Session;
			requireFn(session, "executePython", "pythonEval");
			const { code, excluded } = record(params);
			if (typeof code !== "string") throw new Error("eval requires code");
			const result = await session.executePython(code, undefined, { excludeFromContext: excluded === true });
			return {
				output: result.output,
				exitCode: result.exitCode,
				cancelled: result.cancelled,
				truncated: result.truncated,
			};
		},

		"composer.abort_eval": async (_params, env) => {
			const session = env.session() as Session;
			requireFn(session, "abortEval", "pythonEval");
			session.abortEval();
			return null;
		},
	}),
	...guard("abortCompaction", {
		/**
		 * Esc during a manual `/compact` or handoff, as stock's input-controller does it: stock's
		 * serial RPC queue is still awaiting that command, so a queued `abort` frame would only run
		 * once it finished. Stock's `abortCompaction` cancels whichever runs (a handoff is a compaction
		 * mode from omp 19; 18.22's also aborts its handoff) and does nothing when none does.
		 */
		"composer.abort_maintenance": async (_params, env) => {
			const session = env.session() as Session;
			requireFn(session, "abortCompaction", "abortCompaction");
			session.abortCompaction();
			return null;
		},
	}),
	...guard("bashExcluded", {
		/** Bash whose output stays out of model context (`!!`). */
		"composer.bash_excluded": async (params, env) => {
			const session = env.session() as Session;
			requireFn(session, "executeBash", "bashExcluded");
			const { command } = record(params);
			if (typeof command !== "string") throw new Error("bash requires command");
			return session.executeBash(command, undefined, { excludeFromContext: true });
		},
	}),
	...guard("clearContext", {
		/** Null while streaming or a foreground bash/eval runs (the caller maps it to `busy`). */
		"composer.clear_context": async (_params, env) => {
			const session = env.session() as Session;
			requireFn(session, "resetSessionContext", "clearContext");
			const result = await session.resetSessionContext();
			return result ? { droppedCount: result.droppedCount } : null;
		},
	}),
	...guard("forceTool", {
		"composer.get_force_tool": async (_params, env) => ({ tool: forcedTool(env.session() as Session) }),

		"composer.set_force_tool": async (params, env) => {
			const session = env.session() as Session;
			const { tool, clear } = record(params);
			if (clear === true) return clearForcedTool(session);
			if (typeof tool !== "string" || !tool.trim())
				throw new Error("set_force_tool takes exactly one of tool or clear.");
			return setForcedTool(session, tool.trim());
		},
	}),
	...guard("prewalk", {
		"composer.disarm_prewalk": async (_params, env) => {
			const session = env.session() as Session;
			// Stock `/prewalk off`: drops only this session's pending hand-off, settings untouched.
			requireFn(session, "disarmPrewalk", "prewalk");
			session.disarmPrewalk();
			return { enabled: false };
		},

		"composer.prewalk_armed": async (_params, env) => {
			const session = env.session() as Session;
			requireFn(session, "getPrewalkState", "prewalk");
			return { armed: session.getPrewalkState() !== undefined };
		},
	}),
	...guard("toolExtras", {
		/** Stock get_state supplies top-level tool descriptions; only provenance and mounted entries are extras. */
		"composer.tool_extras": async (_params, env) => {
			const session = env.session() as Session;
			const source = (name: string) =>
				name.startsWith("mcp__") ? "mcp" : session.hasBuiltInTool(name) ? "builtin" : "extension";
			const sources = Object.fromEntries(session.agent.state.tools.map(tool => [tool.name, source(tool.name)]));
			const mounted = mountedToolEntries(session);
			return {
				sources,
				mounted: mounted.map(entry => ({
					name: entry.name,
					description: entry.summary,
					source: source(entry.name),
				})),
			};
		},
	}),
	...guard("contextReport", {
		/** `/context` parity. */
		"composer.context_report": async (_params, env) => {
			const session = env.session() as Session;
			requireFn(session, "getContextBreakdown", "contextReport");
			requireFn(session, "getPromptCacheStatus", "contextReport");
			const breakdown = session.getContextBreakdown();
			// Stock's own judgment of the prompt cache (warm, cold and why, the warmer's refresh); undefined when it knows
			// no entry (no warmer, a reply that used no cache, a tier with no declared lifetime).
			const promptCache = session.getPromptCacheStatus(Date.now());
			return {
				breakdown,
				contextWindow: breakdown?.contextWindow ?? session.model?.contextWindow ?? 0,
				model: session.model?.id ?? "",
				...(promptCache ? { promptCache } : {}),
			};
		},
	}),
	...guard("jobs", {
		/**
		 * `/jobs` parity: the session's jobs and its subagents' as stock's tree rows (`modes/view-model/overlays/job-tree`), with
		 * stock's own recent limit (10, what `/jobs` and the jobs sheet show; the subagents share it, so 5 would leave
		 * a busy tree one job each).
		 */
		"composer.jobs": async (_params, env) => {
			const session = env.session() as Session;
			requireFn(session, "getAsyncJobTree", "jobs");
			requireFn(session, "inspectAsyncJob", "jobs");
			// A late import isolates a moved stock internal from the other composer adapters.
			const { buildJobTree } = await import("./omp/pi-coding-agent/modes/view-model/overlays/job-tree");
			const tree = session.getAsyncJobTree();
			return tree ? jobRows(tree, buildJobTree, id => session.inspectAsyncJob(id)) : [];
		},
	}),
	...guard("cancelJob", {
		/** Stock's `cancelAsyncJob`: it stops only jobs the session's own agent owns; a subagent's job answers false. */
		"composer.cancel_job": async (params, env) => {
			const session = env.session() as Session;
			requireFn(session, "cancelAsyncJob", "cancelJob");
			const { id } = record(params);
			if (typeof id !== "string" || !id) throw new Error("cancel_job requires id");
			return { cancelled: session.cancelAsyncJob(id) };
		},
	}),
	...guard("cycleModelBackward", {
		/** Stock RPC owns forward cycling; only the missing backward direction needs the bridge. */
		"composer.cycle_model_backward": async (_params, env) => {
			const session = env.session() as Session;
			requireFn(session, "cycleModel", "cycleModelBackward");
			return (await session.cycleModel("backward")) ?? null;
		},
	}),
	...guard("relaunchResume", {
		/**
		 * What `omp --restore` runs (stock's own continue path, TUI-only as a flag): the turn the
		 * last process was cut off in plus the subagents it ran. `turn` is false with nothing left
		 * unfinished, while a turn runs, or without a model. The host calls it only for a turn it saw
		 * running at the cut, so a turn stock's journal shows ended between a message and the model's
		 * answer (`requestCutAtExit`: a clean exit record and no reply after it) is closed first with
		 * stock's own interrupted-turn record, which stock's restore then continues (`cutBeforeRequest`).
		 * A background subagent the stop cut mid-turn (an aborted reply, or a clean exit record while it waited for its
		 * model), which stock's restore reads as finished, is closed the same way first (`closeShutdownSubagents`), so
		 * stock revives it.
		 * Stock leaves the agent unaware of some of
		 * what the restart did; one follow-up tells it (displayed, shown in the transcript as muted lines
		 * and never as a message, so it carries on without narrating the restart; `followUp` says it went):
		 * `jobs`, the background bash jobs that process started and never finished (stock restores no bash
		 * job), and the subagents the restore revived (their results arrive only when they finish, maybe
		 * hours later; each one's first request after the restart can take minutes); with them, the
		 * processes the session's commands left running (`processes`, from main: which still run, which
		 * the launch ended for want of a reader of their output). A turn stock's restore
		 * continues gets it as a steer, which ends a rerun `wait` at once; an idle session gets it as a
		 * turn. Every continued turn sends the prompt sections a prompt would (`keepSectionsOnRestore`).
		 * `goalPausedByExit` is a goal that was active until that process ended and that stock
		 * paused at startup (the host resumes it after the restore). `journal` names the journal's end the
		 * restore judged, for the host's log when nothing went on.
		 */
		"composer.restore_interrupted": async (params, env) => {
			const session = env.session() as Session;
			requireFn(session, "restoreInterruptedTurn", "relaunchResume");
			requireFn(session, "sessionManager.getBranch", "relaunchResume");
			requireFn(session, "sessionManager.appendMessage", "relaunchResume");
			requireFn(session, "promptCustomMessage", "relaunchResume");
			requireFn(session, "getToolByName", "relaunchResume");
			requireFn(session, "getGoalModeState", "relaunchResume");
			requireFn(session, "agent.setSystemPrompt", "relaunchResume");
			requireFn(session, "extensionRunner.createContext", "relaunchResume");
			requireFn(session, "subscribe", "relaunchResume");
			const restore = await import("./omp/pi-coding-agent/task/restore");
			requireFn(restore, "restoreSession", "relaunchResume", "task/restore");
			const diagnostics = await import("./omp/pi-coding-agent/session/exit-diagnostics");
			requireFn(diagnostics, "createInterruptedTurnAbortMessage", "relaunchResume", "session/exit-diagnostics");
			const entries = session.sessionManager.getBranch();
			if (claudeReplayBlocked(entries)) return { turn: false, subagents: [], replayBlocked: true };
			const branch = entries as readonly JournalEntry[];
			// This process's start: the entries before it are the lives of the processes the relaunch replaced.
			const startedAt = performance.timeOrigin;
			// Background jobs still running outside omp (kept-jobs.ts) are registered again, not named as stopped. Imported
			// on use: an omp without the internals kept jobs need must not take the composer's methods down with it.
			const kept = await import("./kept-jobs")
				.then(module => module.reattachKeptJobs(session, branch))
				.catch((error: unknown): string[] => {
					env.emit({
						type: "notice",
						level: "error",
						message: `Taking up the background jobs that ran on through the restart failed: ${error instanceof Error ? error.message : String(error)}`,
					});
					return [];
				});
			const cutOff = interruptedJobs(branch, startedAt).filter(job => !kept.includes(job.id));
			const goalPausedByExit =
				goalActiveAtExit(branch, startedAt) && session.getGoalModeState()?.goal.status === "paused";
			// Stock's record for a turn whose process exit it did not see as clean: read past that exit record
			// (as for a crash, which records none) and past the aborted reply the dying turn journaled after it, so
			// stock builds it from the cut-off tail and model.
			const cut = requestCutAtExit(branch, startedAt);
			const model = session.model;
			const abort =
				cut && model && !session.isStreaming
					? diagnostics.createInterruptedTurnAbortMessage(
							entries.filter(entry => entry !== cut.exit && entry !== cut.abort),
							{ api: model.api, provider: model.provider, model: model.id },
							{ assumeExit: true },
						)
					: undefined;
			if (abort) {
				// Stock distinguishes a live abort from a stale eval snapshot by its recorded completion time.
				const live = cut?.abort?.message;
				if (typeof live?.completedAt === "number" && typeof live.timestamp === "number") {
					abort.timestamp = live.timestamp;
					abort.completedAt = live.completedAt;
				}
				session.sessionManager.appendMessage(abort);
			}
			// Before stock reads the subagents' transcripts: the stop left some of them cut mid-turn.
			const prepared = await closeShutdownSubagents(session, branch, startedAt, (id, error) =>
				env.emit({
					type: "notice",
					level: "error",
					message: `Preparing the background agent ${id} for the restart failed: ${error instanceof Error ? error.message : String(error)}`,
				}),
			);
			// The buses a live `task` run reports its subagents on (the task tool's stock `ToolSession`), as
			// `omp --restore` passes main.ts's own: without them a revived subagent runs unseen, since omp's RPC
			// subagent registry (`get_subagents`, the `subagent_*` frames) listens on `subagentEventBus` only.
			// The cast: TaskTool keeps its ToolSession in a TypeScript-private `session` field.
			const taskTool = session.getToolByName("task") as { session?: RestoreOptions } | undefined;
			const proto: object = Object.getPrototypeOf(session);
			// A card the stop cut comes back: its batch runs again (quit-journal.ts). Wrapped inside the sections' wrapper,
			// so only stock's restore reads the branch it is handed.
			await import("./quit-journal")
				.then(module => module.replayCutCardsOnRestore(proto))
				.catch((error: unknown) =>
					env.emit({
						type: "notice",
						level: "error",
						message: `Reopening the card the restart cut failed: ${error instanceof Error ? error.message : String(error)}`,
					}),
				);
			keepSectionsOnRestore(proto);
			const outcome = await restore.restoreSession(session, {
				eventBus: taskTool?.session?.eventBus,
				subagentEventBus: taskTool?.session?.subagentEventBus,
			});
			// A record written above that stock did not revive would outlive this relaunch: close it.
			for (const record of prepared.appended) {
				if (!outcome.subagents.includes(record.id)) {
					await closeSubagent(record, "not-revived", () => undefined);
				}
			}
			// A turn stock neither restores nor can retry, because a custom message came after its aborted reply, goes on
			// with the follow-up (`turnCutBehindNotes`; read before the restore, which may append to the journal).
			const turnCut = !outcome.turn && turnCutBehindNotes(branch, startedAt);
			// Background subagents that process ran and stock could not revive (isolated, no `session_init`): named, so the
			// agent starts again what the work still needs instead of waiting on results that never come.
			const stopped = stoppedSubagents(branch, startedAt, outcome.subagents);
			// What the session's commands left running across the relaunch (main's `SessionProcesses.leftover`).
			const processes = leftProcessesOf(record(params).processes);
			const followUp = restartFollowUp(
				cutOff,
				revivedSubagents(branch, outcome.subagents, id => prepared.doing.get(id)),
				outcome.turn ? "restored" : turnCut ? "cut" : "idle",
				stopped,
				processes,
			);
			if (followUp) {
				const failed = (error: unknown) =>
					env.emit({
						type: "notice",
						level: "error",
						message: `Telling the agent what the restart left running failed: ${error instanceof Error ? error.message : String(error)}`,
					});
				const message = { ...followUp, display: true };
				if (outcome.turn) {
					// Stock schedules the restored turn's continue for later, and its loop takes any steer queued before the
					// turn starts at its first poll and holds it behind the rerun calls, so a rerun `wait` would go on for
					// minutes without it. Queued once the turn has started, it ends that `wait` at once (an interruptible
					// wait yields to steering) and reaches the model at the batch boundary.
					const unsubscribe = session.subscribe(event => {
						if (event.type !== "turn_start") return;
						unsubscribe();
						void session
							.promptCustomMessage(message, { streamingBehavior: "steer", queueOnly: true })
							.catch(failed);
					});
				} else {
					// Not awaited: a dispatched prompt settles with its whole turn; the restore answers at once.
					void session.promptCustomMessage(message, { streamingBehavior: "followUp" }).catch(failed);
				}
			}
			return {
				...outcome,
				jobs: cutOff.map(job => job.id),
				stopped: stopped.map(agent => agent.id),
				goalPausedByExit,
				followUp: followUp !== undefined,
				cutBeforeRequest: abort !== undefined,
				...(turnCut ? { turnCut: true } : {}),
				journal: journalEnd(branch),
			};
		},
	}),
	...guard("skillCount", {
		"composer.skill_count": async (_params, env) => ({ skills: (env.session() as Session).skills?.length ?? 0 }),
	}),
	...guard("dequeue", {
		/** Pop the newest user-queued message back to the composer (TUI dequeue). */
		"composer.dequeue": async (_params, env) => {
			const session = env.session() as Session;
			requireFn(session, "popLastQueuedMessage", "dequeue");
			requireFn(session, "getQueuedMessages", "dequeue");
			const before = session.getQueuedMessages();
			const popped = session.popLastQueuedMessage();
			if (!popped) return null;
			const after = session.getQueuedMessages();
			const mode = after.steering.length < before.steering.length ? "steer" : "followUp";
			return { text: popped.text, images: popped.images, mode };
		},
	}),
	...guard("share", {
		"composer.share_preview": async (_params, env) => sharePreview(env.session() as Session),

		"composer.share": async (params, env) => {
			const session = env.session() as Session;
			const { snapshotId } = record(params);
			const prepared = await sharePreview(session);
			if (snapshotId !== undefined && snapshotId !== prepared.snapshotId) {
				throw new Error("Session or sharing settings changed. Refresh the local preview before uploading.");
			}
			const { share, options } = await shareContext(session);
			const result = await share.shareSession(session.sessionManager, options);
			return result.truncated || prepared.truncated ? { url: result.url, truncated: true } : { url: result.url };
		},
	}),
	...guard("copyTargets", {
		"composer.copy_targets": async (_params, env) => {
			// Late imports isolate moved stock internals from the other composer adapters.
			const [stock, { lexMarkdown }] = await Promise.all([
				import("./omp/pi-coding-agent/modes/view-model/overlays/copy-targets"),
				import("./omp/pi-tui/text/markdown/lexer"),
			]);
			const { buildTranscript } = await import("./session-display");
			const transcript = await buildTranscript(env.session().sessionManager);
			const messages = transcript.messages as unknown as AgentMessage[];
			return {
				targets: buildCopyTargets(messages, {
					lexMarkdown: text => lexMarkdown(text) as unknown as MarkdownToken[],
					assistantText: message => stock.assistantText(message as Parameters<typeof stock.assistantText>[0]),
					commandFromToolCall: call => stock.commandFromToolCall(call),
				}),
			};
		},
	}),
	...guard("lastLink", {
		/** `/open`: stock's TUI command opens the newest http(s) link of an assistant message.
		 * Late imports for the same reason as `composer.copy_targets`. */
		"composer.last_link": async (_params, env) => {
			const stock = await import("./omp/pi-coding-agent/modes/view-model/overlays/copy-targets");
			const { buildTranscript } = await import("./session-display");
			const transcript = await buildTranscript(env.session().sessionManager);
			const messages = transcript.messages as unknown as Parameters<typeof stock.extractLastLink>[0];
			return { href: stock.extractLastLink(messages)?.href ?? null };
		},
	}),
};
