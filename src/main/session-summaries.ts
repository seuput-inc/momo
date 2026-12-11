/** The core builds and versions this computer's session summaries. Main supplies live tab facts,
 * stock's projected frames and the timer and registry effects the builder needs. */
import {
	assignmentHeadline,
	assignmentTitle,
	stripTitlePrefix,
	unwrapStockPrompt,
} from "../../resources/gui-bridge/modes/subagent-title-contracts";
import { restartEvidence } from "../shared/restart-cuts";
import type { AgentProgress, AgentSessionEvent, SubagentFrame, SubagentSnapshot } from "../shared/rpc-types";
import type { SessionSummary, SummaryDelta, VersionedSummaries } from "../shared/session-summary";
import { hub } from "./core/hub";
import { CoreError, isCoreShutdown } from "./core/process";
import type { SidecarLike } from "./sidecar-types";

export type SummaryFacts = Omit<SessionSummary, "agents">;
export type SummarySidecar = Pick<SidecarLike, "on" | "rpcClient">;

export interface SummarySource {
	sidecar: SummarySidecar;
	facts(): SummaryFacts | null;
}

export const SUMMARY_DEBOUNCE_MS = 120;

interface Timers {
	setTimeout(fn: () => void, ms: number): unknown;
	clearTimeout(handle: unknown): void;
	now(): number;
}

const REAL_TIMERS: Timers = {
	setTimeout: (fn, ms) => setTimeout(fn, ms).unref(),
	clearTimeout: handle => clearTimeout(handle as NodeJS.Timeout),
	now: () => Date.now(),
};

function labels(text: string | undefined) {
	return text === undefined ? undefined : { title: assignmentTitle(text), headline: assignmentHeadline(text) };
}

/** Send only fields a row can use. Raw progress includes tool data and output that never belongs in summaries. */
function agentInput(
	row: Pick<
		SubagentSnapshot,
		| "index"
		| "agent"
		| "agentSource"
		| "parentToolCallId"
		| "parentSubagentId"
		| "sessionFile"
		| "kind"
		| "assignment"
		| "task"
		| "description"
	>,
	progress?: AgentProgress,
	description = row.description,
) {
	return {
		fields: {
			index: row.index,
			agent: row.agent,
			agentSource: row.agentSource,
			parentToolCallId: row.parentToolCallId,
			parentSubagentId: row.parentSubagentId,
			sessionFile: row.sessionFile,
			kind: row.kind,
			model: progress?.resolvedModel,
			role: progress?.modelRole,
			step: progress?.lastIntent ?? progress?.currentTool,
			tokens: progress?.tokens,
			toolCount: progress?.toolCount,
			cost: progress?.cost,
		},
		assignment: labels(row.assignment),
		wrapped: labels(unwrapStockPrompt(row.task)),
		description:
			description === undefined ? undefined : { title: description ? stripTitlePrefix(description) : undefined },
	};
}

interface Checkpoint {
	consumed: number;
	copy: VersionedSummaries | null;
}

export class SessionSummaries {
	readonly #sources: () => Iterable<SummarySource>;
	readonly #timers: Timers;
	readonly #ids = new WeakMap<SummarySidecar, number>();
	readonly #listeners = new Set<(delta: SummaryDelta) => void>();
	readonly #epoch = globalThis.crypto.randomUUID().slice(0, 8);
	#next = 0;
	#instanceId: number | null = null;
	#checkpoint: Checkpoint | null = null;
	#timer: unknown = null;
	#events: { serial: number }[] = [];
	readonly #released = new FinalizationRegistry<number>(source => this.#record({ op: "forget", source }));

	constructor(sources: () => Iterable<SummarySource>, timers: Timers = REAL_TIMERS) {
		this.#sources = sources;
		this.#timers = timers;
	}

	onChange(listener: (delta: SummaryDelta) => void): () => void {
		this.#listeners.add(listener);
		return () => {
			this.#listeners.delete(listener);
		};
	}

	#instance = (): number => {
		if (this.#instanceId !== null) return this.#instanceId;
		const id = hub().nextId();
		this.#instanceId = id;
		try {
			hub().open(
				id,
				"sessionSummaries",
				{
					epoch: this.#epoch,
					debounce: SUMMARY_DEBOUNCE_MS,
					checkpoint: this.#checkpoint,
				},
				{
					item: item => {
						if (item.k === "arm") {
							this.#arm(item.ms as number);
						} else if (item.k === "published") {
							const next = item.checkpoint as Checkpoint;
							const held = this.#checkpoint?.copy;
							if (held && next.copy?.version === held.version) next.copy = held;
							this.#checkpoint = next;
							this.#events = this.#events.filter(event => event.serial > next.consumed);
							if (item.delta) for (const listener of this.#listeners) listener(item.delta as SummaryDelta);
						}
					},
					ask: q => {
						throw new Error(`sessionSummaries has no question ${q}`);
					},
					lost: () => {
						if (this.#instanceId === id) this.#instanceId = null;
					},
				},
			);
		} catch (error) {
			if (this.#instanceId === id) this.#instanceId = null;
			throw error;
		}
		return id;
	};

	#record(event: object): void {
		this.#events.push({ ...event, serial: ++this.#next });
	}

	#arm(ms: number): void {
		if (this.#timer !== null) return;
		this.#timer = this.#timers.setTimeout(() => {
			this.#timer = null;
			try {
				this.#publish();
			} catch (error) {
				this.#retry(error);
			}
		}, ms);
	}

	#retry(error: unknown): void {
		if (isCoreShutdown(error)) return;
		if (!(error instanceof CoreError) || !["core_unavailable", "hub_lost", "hub_unknown"].includes(error.code))
			throw error;
		this.#arm(1_000);
	}

	track(sidecar: SummarySidecar): void {
		if (this.#ids.has(sidecar)) return;
		const source = ++this.#next;
		this.#ids.set(sidecar, source);
		this.#released.register(sidecar, source);
		sidecar.on("subagentFrame", (frame: SubagentFrame) => {
			if (frame.type === "subagent_event") return;
			const at = this.#timers.now();
			if (frame.type === "subagent_lifecycle") {
				const row = frame.payload;
				this.#record({ op: "lifecycle", source, at, id: row.id, status: row.status, ...agentInput(row) });
			} else {
				const row = frame.payload;
				if (!row.progress?.id) return;
				this.#record({
					op: "progress",
					source,
					at,
					id: row.progress.id,
					status: row.progress.status,
					...agentInput(row, row.progress, row.progress.description),
				});
			}
			this.changed();
		});
		sidecar.on("status", (payload: { status?: string } | undefined) => {
			const ticket = ++this.#next;
			this.#record({ op: "status", source, ticket, status: payload?.status ?? "" });
			if (payload?.status === "ready") void this.#readRoster(sidecar, source, ticket);
			this.changed();
		});
		sidecar.on("events", (events: AgentSessionEvent[]) => {
			for (const event of Array.isArray(events) ? events : []) {
				if (event.type !== "message_end") continue;
				const evidence = restartEvidence(event.message);
				if (evidence) this.#record({ op: "evidence", source, ...evidence });
			}
			this.changed();
		});
		sidecar.on("frame", () => this.changed());
	}

	async #readRoster(sidecar: SummarySidecar, source: number, ticket: number): Promise<void> {
		try {
			const answer = await sidecar.rpcClient?.command({ type: "get_subagents" });
			if (!answer?.success) return;
			const rows = (answer.data as { subagents?: SubagentSnapshot[] } | undefined)?.subagents;
			if (!Array.isArray(rows)) return;
			this.#record({
				op: "snapshot",
				source,
				ticket,
				at: this.#timers.now(),
				rows: rows.map(row => ({
					id: row.id,
					status: row.status,
					live: row.live,
					lastUpdate: row.lastUpdate,
					...agentInput(row, row.progress),
				})),
			});
			this.changed();
		} catch {
			// The omp went away again: its next start reads again.
		}
	}

	changed(): void {
		// While a wake is outstanding, the core receives the remaining frames together at publication.
		if (this.#timer !== null) return;
		try {
			hub().callOnce(this.#instance, "changed");
		} catch (error) {
			this.#retry(error);
		}
	}

	current(): VersionedSummaries {
		if (this.#timer !== null) this.#timers.clearTimeout(this.#timer);
		this.#timer = null;
		try {
			return this.#publish();
		} catch (error) {
			this.#retry(error);
			throw error;
		}
	}

	#publish(): VersionedSummaries {
		const sources = [...this.#sources()].map(({ sidecar, facts }) => ({
			source: this.#ids.get(sidecar),
			facts: facts(),
		}));
		// Keep unacknowledged inputs through a failed call. The core consumes each serial once,
		// including when main timed out and its original call was committed later.
		hub().callOnce(this.#instance, "publish", { sources, events: this.#events });
		const copy = this.#checkpoint?.copy;
		if (!copy) throw new Error("The core published no session summaries");
		return copy;
	}
}
