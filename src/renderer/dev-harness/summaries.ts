/**
 * Browser fixture for the session_summaries.rs hub. The harness has no core process, so it projects only
 * the inputs exposed by window.__harness.summaries and publishes the same versioned rows as the host.
 */
import {
	assignmentHeadline,
	assignmentTitle,
	stripTitlePrefix,
	unwrapStockPrompt,
} from "../../../resources/gui-bridge/modes/subagent-title-contracts";
import type { AgentProgress, SubagentFrame, SubagentLifecyclePayload, SubagentSnapshot } from "../../shared/rpc-types";
import {
	type SessionSummary,
	type SummariesChanged,
	type SummaryAgent,
	unsavedSessionKey,
	type VersionedSummaries,
} from "../../shared/session-summary";
import { PROJECT, tabsFixture } from "./fixture";
import { BOARD_BUSY, BOARD_FAMILY } from "./fixture-board";

export interface HarnessSummaries {
	/**
	 * A tab's facts as its owner (the pool) knows them: the given ones over what it had (a new tab starts as an idle
	 * agent tab with no session file yet, summarized under `unsavedSessionKey`); a key set to `undefined` is dropped
	 * (a prompt answered); `null` closes the tab.
	 */
	tab(tabId: string, facts: Partial<SummaryFacts> | null): void;
	/** One frame stock's omp writes to a tab's stdio (`subagent_lifecycle`, `subagent_progress`). */
	frame(tabId: string, frame: SubagentFrame): void;
	/**
	 * Stock's `subagent_progress` for an agent of a tab: `task` is the prompt it was sent (the wrapped assignment, or a
	 * follow-up message's text), `assignment` the original one a first run carries and a later run does not.
	 */
	progress(tabId: string, agent: HarnessSubagent): void;
	/** Stock's `subagent_lifecycle` for an agent of a tab: it started, or its run ended. */
	lifecycle(tabId: string, agent: Pick<SubagentLifecyclePayload, "id" | "index" | "status" | "description">): void;
	/** A tab's omp starts again with `registry` as its subagents (what `get_subagents` answers once it is ready). */
	restart(tabId: string, registry: SubagentSnapshot[]): void;
	/**
	 * A paired computer's summaries as that computer's main built them (plain data: the harness runs no host): the
	 * whole set goes out as that device's change. `[]` is a host with nothing running.
	 */
	host(deviceId: string, sessions: SessionSummary[]): void;
	/** This computer's summaries now, as `window.omp.sessions.summaries()` reads them. */
	current(): VersionedSummaries;
	/** A paired computer's summaries as `host` last set them; null for one never set (an older or offline host). */
	hostCurrent(deviceId: string): VersionedSummaries | null;
}

export interface HarnessSummariesOptions {
	/** The subagents a tab's omp holds when it starts. */
	subagentsOf(tabId: string): SubagentSnapshot[];
	/** A change out of the builder or a host's driver, to push to the page (`SESSION_SUMMARIES_CHANGED`). */
	onChange(change: SummariesChanged): void;
}

/** A subagent of a tab as stock's progress frame carries it. */
export interface HarnessSubagent {
	id: string;
	index: number;
	/** Default `running`. */
	status?: AgentProgress["status"];
	task?: string;
	assignment?: string;
	sessionFile?: string;
	model?: string;
	role?: string;
	tokens?: number;
	cost?: number;
}

type SummaryFacts = Omit<SessionSummary, "agents">;

interface HarnessTab {
	facts: SummaryFacts;
	roster: Map<string, { agent: SummaryAgent; assignment?: string; description?: string }>;
}

function updateAgent(
	roster: HarnessTab["roster"],
	row: Omit<SubagentSnapshot, "lastUpdate"> & { lastUpdate?: number },
	origin: "registry" | "progress" | "lifecycle",
) {
	const { id, status, progress } = row;
	if (status === "completed" || status === "aborted" || status === "cancelled") {
		roster.delete(id);
		return;
	}
	const prior = roster.get(id);
	const existing = origin === "registry" ? undefined : prior;
	const previous = existing?.agent;
	const assignment = row.assignment ?? existing?.assignment ?? unwrapStockPrompt(row.task);
	const description = row.description ?? existing?.description;
	const agent: SummaryAgent = {
		...(origin === "lifecycle"
			? previous
			: {
					kind: row.kind,
					model: progress?.resolvedModel ?? previous?.model,
					role: progress?.modelRole ?? previous?.role,
					step: progress?.lastIntent ?? progress?.currentTool,
					tokens: progress?.tokens,
					toolCount: progress?.toolCount,
					cost: progress?.cost,
				}),
		id,
		index: row.index,
		agent: row.agent,
		agentSource: row.agentSource,
		status:
			origin === "lifecycle" && status === "started"
				? "running"
				: origin === "registry" && status === "running" && row.live === false
					? "stale"
					: status,
		startedAt: prior?.agent.startedAt ?? (row.lastUpdate || Date.now()),
		parentToolCallId: row.parentToolCallId ?? previous?.parentToolCallId,
		parentSubagentId: row.parentSubagentId ?? previous?.parentSubagentId,
		sessionFile: row.sessionFile ?? previous?.sessionFile,
		title:
			assignmentTitle(assignment) ??
			(description ? stripTitlePrefix(description) : undefined) ??
			assignmentHeadline(assignment),
	};
	for (const key of Object.keys(agent) as (keyof SummaryAgent)[]) if (agent[key] === undefined) delete agent[key];
	roster.set(id, { agent, assignment, description });
}

function rank(facts: SummaryFacts): number {
	return facts.ask ? 3 : facts.status === "running" ? 2 : 1;
}

const query = typeof location !== "undefined" ? new URLSearchParams(location.search) : new URLSearchParams();

/**
 * A page whose open session runs a turn: `?board=busy` (not its `&family=1` orchestrator, idle after its turn while the
 * sessions it opened work) and `?card=live` (a card whose test run is still going).
 */
const OPEN_TURN_RUNS = (BOARD_BUSY && !BOARD_FAMILY) || query.get("card") === "live";

export function createHarnessSummaries(options: HarnessSummariesOptions): HarnessSummaries {
	const tabs = new Map<string, HarnessTab>();
	const epoch = crypto.randomUUID().slice(0, 8);
	let version = 0;
	let copy: VersionedSummaries | undefined;
	let timer: ReturnType<typeof setTimeout> | undefined;
	const hosts = new Map<string, VersionedSummaries>();
	let hostVersion = 0;

	function current(): VersionedSummaries {
		clearTimeout(timer);
		timer = undefined;
		const best = new Map<string, SessionSummary>();
		for (const { facts, roster } of tabs.values()) {
			const prior = best.get(facts.sessionPath);
			if (prior && rank(prior) >= rank(facts)) continue;
			best.set(facts.sessionPath, { ...facts, agents: Array.from(roster.values(), entry => entry.agent) });
		}
		const sessions = [...best.values()].sort((a, b) => (a.sessionPath < b.sessionPath ? -1 : 1));
		const before = copy;
		const old = new Map(before?.sessions.map(row => [row.sessionPath, row]));
		const set = sessions.filter(row => JSON.stringify(old.get(row.sessionPath)) !== JSON.stringify(row));
		const remove = [...old.keys()].filter(path => !best.has(path));
		if (before && !set.length && !remove.length) return before;
		copy = { version: `${epoch}.${++version}`, sessions };
		if (before) options.onChange({ change: { base: before.version, version: copy.version, set, remove } });
		return copy;
	}

	function changed() {
		timer ??= setTimeout(current, 120);
	}

	// A registry read resolves asynchronously. Frames can arrive first, or a newer restart can supersede it.
	function restart(tabId: string, registry: SubagentSnapshot[]) {
		const tab = tabs.get(tabId);
		if (!tab) return;
		const roster: HarnessTab["roster"] = new Map();
		tab.roster = roster;
		changed();
		queueMicrotask(() => {
			if (tabs.get(tabId)?.roster !== roster) return;
			for (const row of registry) updateAgent(roster, row, "registry");
			changed();
		});
	}

	function open(tabId: string, facts: SummaryFacts) {
		tabs.set(tabId, { facts, roster: new Map() });
		restart(tabId, options.subagentsOf(tabId));
	}

	const defaults = (tabId: string): SummaryFacts => ({
		sessionPath: unsavedSessionKey(tabId),
		tabId,
		cwd: PROJECT,
		kind: "agent",
		status: "ready",
	});

	for (const info of tabsFixture()) {
		open(info.tabId, {
			...defaults(info.tabId),
			cwd: info.cwd,
			sessionPath: info.sessionPath ?? unsavedSessionKey(info.tabId),
			...(info.sessionId ? { sessionId: info.sessionId } : {}),
			...(info.title ? { title: info.title } : {}),
			...(info.status === "running" || (OPEN_TURN_RUNS && info.tabId === "tab-1")
				? { status: "running" as const }
				: {}),
		});
	}

	const frame = (tabId: string, subagentFrame: SubagentFrame) => {
		const roster = tabs.get(tabId)?.roster;
		if (!roster || subagentFrame.type === "subagent_event") return;
		if (subagentFrame.type === "subagent_lifecycle") updateAgent(roster, subagentFrame.payload, "lifecycle");
		else {
			const { progress } = subagentFrame.payload;
			if (!progress?.id) return;
			updateAgent(
				roster,
				{ ...subagentFrame.payload, id: progress.id, status: progress.status, description: progress.description },
				"progress",
			);
		}
		changed();
	};

	return {
		tab(tabId, facts) {
			if (facts === null) {
				if (tabs.delete(tabId)) changed();
				return;
			}
			const existing = tabs.get(tabId);
			const next = Object.fromEntries(
				Object.entries({ ...(existing?.facts ?? defaults(tabId)), ...facts }).filter(
					([, value]) => value !== undefined,
				),
			) as unknown as SummaryFacts;
			if (existing) existing.facts = next;
			else open(tabId, next);
			changed();
		},
		frame,
		progress(tabId, agent) {
			const task = agent.task ?? agent.assignment ?? "";
			const status = agent.status ?? "running";
			frame(tabId, {
				type: "subagent_progress",
				payload: {
					index: agent.index,
					agent: "task",
					agentSource: "bundled",
					task,
					assignment: agent.assignment,
					detached: true,
					...(agent.sessionFile ? { sessionFile: agent.sessionFile } : {}),
					progress: {
						index: agent.index,
						id: agent.id,
						agent: "task",
						agentSource: "bundled",
						status,
						task,
						assignment: agent.assignment,
						...(agent.model ? { resolvedModel: agent.model } : {}),
						...(agent.role ? { modelRole: agent.role } : {}),
						recentTools: [],
						recentOutput: [],
						toolCount: 2,
						requests: 1,
						tokens: agent.tokens ?? 1200,
						cost: agent.cost ?? 0,
						durationMs: 60_000,
					},
				},
			});
		},
		lifecycle(tabId, agent) {
			frame(tabId, {
				type: "subagent_lifecycle",
				payload: { ...agent, agent: "task", agentSource: "bundled", detached: true },
			});
		},
		host(deviceId, sessions) {
			const set = { version: `harness-host.${++hostVersion}`, sessions };
			hosts.set(deviceId, set);
			options.onChange({ device: deviceId, change: set });
		},
		restart,
		current,
		hostCurrent: deviceId => hosts.get(deviceId) ?? null,
	};
}
