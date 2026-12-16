import type { StoreApi } from "zustand/vanilla";
import { createStore } from "zustand/vanilla";
import { assignmentTitle, unwrapStockPrompt } from "../../../resources/gui-bridge/modes/subagent-title-contracts";
import { markCut, type RestartCut, unmarkCut } from "../../shared/restart-cuts";
import type {
	AgentMessage,
	AgentSessionEvent,
	SubagentFrame,
	SubagentLifecycleFrame,
	SubagentProgressFrame,
	SubagentSnapshot,
} from "../../shared/rpc-types";
import { messageText } from "../lib/messages";
import { reportedOutputTokens } from "../lib/turn-meter";
import { activeTabCommand, createScopedStoreHook, type TabCommand } from "./session-runtime-context";
import { createSubagentTranscripts, type SubagentTranscripts } from "./subagent-transcripts";
import { createToolsStore, type ToolsStore } from "./tools";

/** A roster row as every surface reads it; a restart-ended `failed` agent has the `restart-cut` status (`setRestartCuts`). */
export type SubagentNode = SubagentSnapshot;

export interface SubagentsStore {
	subagents: Map<string, SubagentNode>;
	surfaces: Map<string, StoreApi<ToolsStore>>;
	surface: (id: string) => StoreApi<ToolsStore>;
	hydrateSurface: (id: string) => Promise<void>;
	/** The transcripts this tab read, held and read on by cursor: the replays above and the Subagent view share them. */
	transcripts: SubagentTranscripts;
	surfaceVersion: number;
	/** Provider-reported output seen before the next stock progress snapshot. */
	observedTokens: Map<string, number>;
	/** Visible expanded surfaces; hydration must not downgrade their event stream. */
	eventConsumers: number;
	/** Why the roster could not be read. Rows stay on screen when set; an empty
	    roster plus an error is "couldn't load", never "nothing spawned". */
	error: string | null;
	applyFrame: (frame: SubagentFrame) => void;
	applyFrames: (frames: readonly SubagentFrame[]) => void;
	/**
	 * The agents a restart ended (`restartCuts` of this tab's transcript, handed over by `bindRestartCuts`, with the
	 * delivery that ended each). The cut belongs to the run the restart ended: it is bound to the run the row shows when
	 * the delivery is first seen, and a row of stock's `failed` reads `restart-cut` only while it shows that run. A later
	 * run of the same agent (`run` counts them) reads its own status; a row marked before reads as stock says when the
	 * transcript no longer names it. Frames and fetches that arrive later are marked the same way.
	 */
	setRestartCuts: (cuts: ReadonlyMap<string, RestartCut>, deliveredBy?: ReadonlyMap<string, unknown>) => void;
	/**
	 * Read a row's original assignment back from its transcript's first user message when the roster carries neither the
	 * assignment nor a label (a snapshot taken after a follow-up run, which reports no assignment). Once per id.
	 */
	recoverAssignment: (id: string) => Promise<void>;
	setSnapshots: (snapshots: SubagentNode[]) => void;
	/**
	 * Pull the full roster over get_subagents and MERGE it. Unlike
	 * setSnapshots this keeps local terminal rows: the RPC registry deletes
	 * completed/failed agents on their terminal lifecycle frame (AgentRegistry
	 * retains only parked/aborted refs), so a wholesale replace would make
	 * finished agents vanish from the UI on every poll. Best-effort — a
	 * failed fetch leaves frame-driven state untouched.
	 */
	refresh: (options?: { expect?: () => boolean }) => Promise<boolean>;
	/**
	 * Release heavy per-subagent `ToolsStore` surfaces and cached transcripts while keeping the lightweight
	 * subagent roster metadata intact (used when a background/hibernated tab is dehydrated). No-op while
	 * an expanded surface is mounted (`eventConsumers > 0`).
	 */
	dehydrateCaches: () => boolean;
	reset: () => void;
}

/**
 * Live (non-terminal) wire statuses, mirror of statusMeta().live in
 * components/panels/subagent-graph (component layer — not importable here).
 * Rows absent from a refresh fetch are dropped when live (released) but kept
 * when terminal (the server forgets them; the user is still looking at them).
 */
const LIVE_STATUSES: Record<string, true> = {
	started: true,
	running: true,
	pending: true,
	idle: true,
	parked: true,
	// Stale registrations remain server-owned rows and must disappear after
	// hub cancel removes them; do not retain them as terminal history.
	stale: true,
};

/**
 * A row's original assignment. Stock reports a run's own message as `task` and, for a run after the first (a follow-up
 * to an idle subagent, the revival after a restart), no `assignment`: a revival's `task` is the wrapped original (so
 * the assignment is read back from it), a follow-up's is not and must never become the row's label.
 */
function normalizeSnapshot(snapshot: SubagentNode): SubagentNode {
	const assignment = snapshot.assignment ?? unwrapStockPrompt(snapshot.task);
	const withAssignment = assignment === snapshot.assignment ? snapshot : { ...snapshot, assignment };
	const title = assignmentTitle(assignment);
	const titled =
		title && title !== withAssignment.description ? { ...withAssignment, description: title } : withAssignment;
	return titled.status === "running" && titled.live === false ? { ...titled, status: "stale" } : titled;
}

/**
 * What a transcript read after an agent settled is filed under: its status and the time of its last frame, which
 * change when it runs again. None while it is live, so every read of it asks for what was written since.
 */
export function settledMark(node: Pick<SubagentNode, "status" | "lastUpdate"> | undefined): string | undefined {
	return !node || LIVE_STATUSES[node.status] ? undefined : `${node.status}:${node.lastUpdate}`;
}

/**
 * Merge one fetched row over the local one: the fetch wins EXCEPT it may never
 * blank a populated label/progress field. Server rows discovered late (bare
 * AgentRegistry refs) can lack task/assignment/description/progress/sessionFile
 * that a progress frame already delivered — replacing wholesale would blank
 * the card and lose durationMs mid-poll.
 */
function mergeFetchedSnapshot(fresh: SubagentNode, prev: SubagentNode): SubagentNode {
	return {
		...fresh,
		task: fresh.task ?? prev.task,
		assignment: fresh.assignment ?? prev.assignment,
		description: assignmentTitle(fresh.assignment ?? prev.assignment) ?? fresh.description ?? prev.description,
		progress: fresh.progress ?? prev.progress,
		sessionFile: fresh.sessionFile ?? prev.sessionFile,
	};
}

/**
 * Structural equality over JSON-shaped wire rows (primitives, arrays, plain
 * objects). A key holding `undefined` equals a missing key: the merge spells
 * out every optional field, while frames and fetches omit absent ones.
 */
function sameValue(a: unknown, b: unknown): boolean {
	if (a === b) return true;
	if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
	if (Array.isArray(a)) {
		if (!Array.isArray(b) || a.length !== b.length) return false;
		return a.every((item, index) => sameValue(item, b[index]));
	}
	if (Array.isArray(b)) return false;
	const left = a as Record<string, unknown>;
	const right = b as Record<string, unknown>;
	for (const key of Object.keys(left)) if (!sameValue(left[key], right[key])) return false;
	for (const key of Object.keys(right)) if (!(key in left) && right[key] !== undefined) return false;
	return true;
}

const NO_CUTS: ReadonlyMap<string, RestartCut> = new Map();
const NO_DELIVERIES: ReadonlyMap<string, unknown> = new Map();

function sameCuts(
	a: ReadonlyMap<string, RestartCut>,
	aBy: ReadonlyMap<string, unknown>,
	b: ReadonlyMap<string, RestartCut>,
	bBy: ReadonlyMap<string, unknown>,
): boolean {
	if (a.size !== b.size) return false;
	for (const [id, cut] of a) {
		const other = b.get(id);
		if (!other || other.intent !== cut.intent || other.doing !== cut.doing || aBy.get(id) !== bBy.get(id))
			return false;
	}
	return true;
}

/** A run starts when a row turns running or pending from anything else (new, finished, idle); the first run the store sees is 1. */
const RUNNING_STATUSES: Record<string, true> = { started: true, running: true, pending: true };

function withRun(node: SubagentNode, prev: SubagentNode | undefined): SubagentNode {
	const base = prev ? (prev.run ?? 1) : 1;
	const run = prev && RUNNING_STATUSES[node.status] && !RUNNING_STATUSES[prev.status] ? base + 1 : base;
	return node.run === run ? node : { ...node, run };
}

function rosterNode(
	rows: ReadonlyMap<string, SubagentNode>,
	frame: SubagentLifecycleFrame | SubagentProgressFrame,
): SubagentNode | undefined {
	// Progress can be the first frame after a late subscription. Attribute it by
	// stable id, never the per-batch index, and ignore progress without an id.
	const progressFrame = frame.type === "subagent_progress" ? frame.payload : undefined;
	const update = frame.type === "subagent_lifecycle" ? frame.payload : progressFrame?.progress;
	if (!update?.id) return;
	const { id } = update;
	const previous = rows.get(id);
	const assignment = progressFrame?.assignment ?? previous?.assignment ?? unwrapStockPrompt(progressFrame?.task);
	return withRun(
		{
			id,
			index: frame.payload.index,
			agent: frame.payload.agent,
			agentSource: frame.payload.agentSource,
			description: assignmentTitle(assignment) ?? update.description ?? previous?.description,
			status: update.status === "started" ? "running" : update.status,
			task: progressFrame ? progressFrame.task : previous?.task,
			assignment,
			sessionFile: frame.payload.sessionFile ?? previous?.sessionFile,
			lastUpdate: Date.now(),
			parentToolCallId: frame.payload.parentToolCallId ?? previous?.parentToolCallId,
			parentSubagentId: frame.payload.parentSubagentId ?? previous?.parentSubagentId,
			progress: progressFrame?.progress ?? previous?.progress,
			kind: previous?.kind ?? "sub",
		},
		previous,
	);
}

/** New surfaces and token totals stay private until the next roster transition or the end of this push. */
type SurfacePatch = Partial<Pick<SubagentsStore, "surfaces" | "observedTokens">>;

function surfaceFor(state: SubagentsStore, patch: SurfacePatch, id: string) {
	const existing = (patch.surfaces ?? state.surfaces).get(id);
	if (existing) return existing;
	const store = createToolsStore();
	patch.surfaces ??= new Map(state.surfaces);
	patch.surfaces.set(id, store);
	return store;
}

function addTokens(state: SubagentsStore, patch: SurfacePatch, id: string, tokens: number) {
	if (!tokens) return;
	patch.observedTokens ??= new Map(state.observedTokens);
	patch.observedTokens.set(id, (patch.observedTokens.get(id) ?? 0) + tokens);
}

export const createSubagentsStore = (command: TabCommand = activeTabCommand) => {
	const transcripts = createSubagentTranscripts(command);
	let refreshVersion = 0;
	// Ids whose original assignment was already looked up in the transcript: once each, found or not.
	const recovered = new Set<string>();
	const hydrations = new Map<
		string,
		{ completed: boolean; toolCount: number; pending: boolean; load: Promise<void> }
	>();
	const observedUsage = new Map<string, Map<AgentMessage["timestamp"], number>>();
	let cuts: ReadonlyMap<string, RestartCut> = NO_CUTS;
	let deliveredBy: ReadonlyMap<string, unknown> = NO_DELIVERIES;
	// The run each cut ended, bound to the row the first time one is marked after its delivery arrived.
	const boundRuns = new Map<string, { delivery: unknown; run: number | undefined }>();
	const markNode = (node: SubagentNode): SubagentNode => {
		const cut = cuts.get(node.id);
		if (!cut) return node;
		const delivery = deliveredBy.get(node.id);
		let bound = boundRuns.get(node.id);
		if (!bound || bound.delivery !== delivery) {
			bound = { delivery, run: node.run };
			boundRuns.set(node.id, bound);
		}
		return markCut(node, new Map([[node.id, { ...cut, run: bound.run }]]));
	};
	const captureOutput = (id: string, message: AgentMessage): number => {
		if (message.role !== "assistant") return 0;
		const tokens = reportedOutputTokens(message);
		if (!tokens) return 0;
		let usage = observedUsage.get(id);
		if (!usage) {
			usage = new Map();
			observedUsage.set(id, usage);
		}
		const previous = usage.get(message.timestamp) ?? 0;
		if (tokens <= previous) return 0;
		usage.set(message.timestamp, tokens);
		return tokens - previous;
	};
	return createStore<SubagentsStore>()((set, get) => ({
		subagents: new Map(),
		transcripts,
		surfaces: new Map(),
		eventConsumers: 0,
		surfaceVersion: 0,
		observedTokens: new Map(),
		surface: id => {
			const patch: SurfacePatch = {};
			const store = surfaceFor(get(), patch, id);
			if (patch.surfaces) set(patch);
			return store;
		},
		hydrateSurface: id => {
			const existing = hydrations.get(id);
			const tools = get().surface(id);
			const node = get().subagents.get(id);
			const completed = !!node && node.status !== "running" && node.status !== "pending";
			const toolCount = node?.progress?.toolCount ?? 0;
			const observed = tools.getState();
			const missing =
				toolCount > observed.finishedTools.size + observed.liveTools.size ||
				(completed && observed.liveTools.size > 0);
			// A newer snapshot may arrive while replay is loading. Share that load;
			// after it settles, inspect the latest gap and replay it once if needed.
			if (existing?.pending) return existing.load;
			// Snapshot once on first expansion; replay a gap only at a new mount or completion, reading only what the
			// journal gained since (subagent-transcripts.ts). No timer, no progress-frame polling, no repeated completion fetch.
			if (existing && (!missing || existing.completed || (!completed && existing.toolCount >= toolCount)))
				return existing.load;
			const load = Promise.resolve()
				.then(() => transcripts.read(id, { settled: settledMark(get().subagents.get(id)) }))
				.then(read => {
					const status = get().subagents.get(id)?.status;
					tools.getState().hydrateMessages(read.messages, {
						// Persisted messages can lag events already observed before this one-time fetch.
						keepChangedSince: 0,
						turnIsLive: status === "running" || status === "pending",
					});
					const tokens = read.messages.reduce((total, message) => total + captureOutput(id, message), 0);
					const patch: SurfacePatch = {};
					addTokens(get(), patch, id, tokens);
					set({ ...patch, surfaceVersion: get().surfaceVersion + 1 });
				})
				.then(() => {
					hydration.pending = false;
					const latest = get().subagents.get(id);
					const nowCompleted = !!latest && latest.status !== "running" && latest.status !== "pending";
					const latestCount = latest?.progress?.toolCount ?? 0;
					const surface = tools.getState();
					const gap =
						latestCount > surface.finishedTools.size + surface.liveTools.size ||
						(nowCompleted && surface.liveTools.size > 0);
					if (gap && (latestCount > toolCount || (nowCompleted && !completed))) {
						hydrations.delete(id);
						return get().hydrateSurface(id);
					}
				})
				.finally(() => {
					hydration.pending = false;
				});
			const hydration = { completed, toolCount, pending: true, load };
			hydrations.set(id, hydration);
			return load;
		},
		error: null,
		applyFrame: frame => get().applyFrames([frame]),
		applyFrames: frames => {
			let pending: Map<string, AgentSessionEvent[]> | undefined;
			let patch: SurfacePatch = {};
			let changed = false;
			const flush = () => {
				if (!pending?.size) return;
				for (const [id, events] of pending) {
					const surface = surfaceFor(get(), patch, id);
					const { revision, applyEvents } = surface.getState();
					applyEvents(events);
					let tokens = 0;
					for (const event of events) {
						if (event.type === "message_update" || event.type === "message_end")
							tokens += captureOutput(id, event.message);
					}
					addTokens(get(), patch, id, tokens);
					if (surface.getState().revision !== revision || tokens) changed = true;
				}
				pending.clear();
			};

			for (const frame of frames) {
				if (frame.type === "subagent_event") {
					const { id, event } = frame.payload;
					pending ??= new Map();
					// Only independent stream deltas can pass another agent's events. A tool or
					// turn transition must follow all earlier agents, even in an interleaved push.
					if (
						event.type !== "message_update" &&
						event.type !== "tool_execution_update" &&
						(pending.size > 1 || !pending.has(id))
					)
						flush();
					const events = pending.get(id);
					if (events) events.push(event);
					else pending.set(id, [event]);
					continue;
				}
				// A roster subscriber must see exactly the tools and usage preceding the new status.
				flush();
				const rows = get().subagents;
				const node = rosterNode(rows, frame);
				if (!node) continue;
				set({ ...patch, subagents: new Map(rows).set(node.id, markNode(node)) });
				patch = {};
				if (frame.type === "subagent_progress") void get().recoverAssignment(node.id);
			}
			flush();
			if (changed) set({ ...patch, surfaceVersion: get().surfaceVersion + 1 });
			else if (patch.surfaces) set(patch);
		},
		setRestartCuts: (next, nextBy = NO_DELIVERIES) => {
			if (sameCuts(cuts, deliveredBy, next, nextBy)) return;
			cuts = next;
			deliveredBy = nextBy;
			for (const id of boundRuns.keys()) if (!cuts.has(id)) boundRuns.delete(id);
			let changed = false;
			const subagents = new Map<string, SubagentNode>();
			for (const [id, node] of get().subagents) {
				const marked = markNode(unmarkCut(node));
				if (marked.status !== node.status || marked.restartCut !== node.restartCut) changed = true;
				subagents.set(id, marked.status === node.status && marked.restartCut === node.restartCut ? node : marked);
			}
			if (changed) set({ subagents });
		},
		recoverAssignment: async id => {
			const node = get().subagents.get(id);
			if (!node || node.assignment || node.description || recovered.has(id)) return;
			recovered.add(id);
			try {
				let messages = transcripts.held(id)?.messages;
				if (!messages?.length) {
					let response = await command({ type: "get_subagent_messages", subagentId: id, firstPrompt: true });
					if (!response.success)
						response = await command({ type: "get_subagent_transcript", subagentId: id, firstPrompt: true });
					if (!response.success) return;
					messages = (response.data as { messages?: AgentMessage[] } | undefined)?.messages;
				}
				const first = messages?.find(message => message.role === "user");
				const text = first ? messageText(first) : "";
				const assignment = unwrapStockPrompt(text) ?? (text || undefined);
				const latest = get().subagents.get(id);
				if (!assignment || !latest || latest.assignment || latest.description) return;
				set(state => ({
					subagents: new Map(state.subagents).set(id, normalizeSnapshot({ ...latest, assignment })),
				}));
			} catch {
				// Best-effort: the row keeps its role name.
			}
		},
		setSnapshots: snapshots => {
			refreshVersion++;
			const subagents = new Map<string, SubagentNode>();
			for (const snap of snapshots) {
				const normalized = markNode(withRun(normalizeSnapshot(snap), get().subagents.get(snap.id)));
				subagents.set(normalized.id, normalized);
			}
			set({ subagents });
		},
		refresh: async options => {
			const version = ++refreshVersion;
			const before = get().subagents;
			try {
				const res = await command({ type: "get_subagents" });
				// Post-await guard: the poll may have been sent for a tab/session
				// that is no longer foreground — its snapshots must not merge into
				// the new session's store.
				if (version !== refreshVersion || (options?.expect && !options.expect())) return false;
				if (!res.success) {
					if (get().error !== res.error) set({ error: res.error });
					return false;
				}
				const data = res.data as { subagents?: SubagentNode[] } | undefined;
				if (!Array.isArray(data?.subagents)) {
					if (get().error === null) set({ error: "Subagent roster unavailable" });
					return false;
				}
				const current = get().subagents;
				const fetched = new Set<string>();
				const subagents = new Map<string, SubagentNode>();
				let changed = false;
				for (const snap of data.subagents) {
					const normalized = withRun(normalizeSnapshot(snap), current.get(snap.id));
					fetched.add(normalized.id);
					const prev = current.get(normalized.id);
					let next = markNode(normalized);
					if (prev && prev !== before.get(normalized.id)) next = prev;
					else if (prev) {
						const merged = markNode(mergeFetchedSnapshot(normalized, prev));
						// An idle poll returns the same rows: keep identity so selectors
						// and memoized rows don't re-render every 3s.
						next = sameValue(merged, prev) ? prev : merged;
					}
					if (next !== prev) changed = true;
					subagents.set(normalized.id, next);
				}
				// Terminal rows the server has forgotten survive the merge — see the
				// refresh docstring (RPC registry deletes completed/failed agents).
				for (const [id, node] of current) {
					if (!fetched.has(id) && (!LIVE_STATUSES[node.status] || node !== before.get(id)))
						subagents.set(id, node);
				}
				if (!changed && subagents.size === current.size) {
					// Same ids, same objects (every surviving current row was re-set
					// or carried over): only the error may need clearing.
					if (get().error !== null) set({ error: null });
					return true;
				}
				set({ subagents, error: null });
				for (const id of subagents.keys()) void get().recoverAssignment(id);
				return true;
			} catch (cause) {
				// Best-effort poll: frames + hydration remain authoritative. The
				// failure is still recorded so the empty roster can name it.
				if (version !== refreshVersion || (options?.expect && !options.expect())) return false;
				set({ error: cause instanceof Error ? cause.message : String(cause) });
				return false;
			}
		},
		dehydrateCaches: () => {
			const state = get();
			if (state.eventConsumers > 0) return false;
			if (state.surfaces.size === 0 && hydrations.size === 0 && transcripts.size() === 0) return false;
			hydrations.clear();
			transcripts.clear();
			set({ surfaces: new Map(), surfaceVersion: state.surfaceVersion + 1 });
			return true;
		},
		reset: () => {
			refreshVersion++;
			hydrations.clear();
			boundRuns.clear();
			transcripts.clear();
			recovered.clear();
			observedUsage.clear();
			set({
				subagents: new Map(),
				surfaces: new Map(),
				observedTokens: new Map(),
				surfaceVersion: 0,
				eventConsumers: 0,
				error: null,
			});
		},
	}));
};

const defaultSubagentsStore = createSubagentsStore();
export const useSubagentsStore = createScopedStoreHook("subagents", defaultSubagentsStore);
