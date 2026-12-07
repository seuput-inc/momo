/**
 * Shared subagent status metadata, elapsed-time calculation, primary task label,
 * and transcript `task` tool-call ownership registration (`stores/subagent-graph`).
 */

import {
	assignmentHeadline,
	assignmentTitle,
	stripTitlePrefix,
	unwrapStockPrompt,
} from "../../../../resources/gui-bridge/modes/subagent-title-contracts";
import { RESTART_CUT_STATUS } from "../../../shared/restart-cuts";
import type { AgentMessage, SubagentSnapshot } from "../../../shared/rpc-types";
import { useSubagentGraphStore } from "../../stores/subagent-graph";
import type { BadgeVariant } from "../common";

export interface StatusMeta {
	variant: BadgeVariant;
	live: boolean;
	labelKey: string;
}

const STATUS_META: Record<string, StatusMeta> = {
	started: { variant: "info", live: true, labelKey: "subagent.status.started" },
	running: { variant: "info", live: true, labelKey: "subagent.status.started" },
	pending: { variant: "muted", live: true, labelKey: "subagent.status.pending" },
	idle: { variant: "muted", live: true, labelKey: "subagent.status.idle" },
	parked: { variant: "muted", live: true, labelKey: "subagent.status.parked" },
	stale: { variant: "warning", live: false, labelKey: "subagent.status.stale" },
	completed: { variant: "success", live: false, labelKey: "subagent.status.completed" },
	failed: { variant: "error", live: false, labelKey: "subagent.status.failed" },
	aborted: { variant: "muted", live: false, labelKey: "subagent.status.cancelled" },
	cancelled: { variant: "muted", live: false, labelKey: "subagent.status.cancelled" },
	[RESTART_CUT_STATUS]: { variant: "muted", live: false, labelKey: "subagent.status.restartCut" },
};

const UNKNOWN_STATUS_META: StatusMeta = { variant: "muted", live: false, labelKey: "subagent.status.unknown" };

/** Total lookup — unknown/future statuses degrade to a muted "unknown" badge. */
export function statusMeta(status: string): StatusMeta {
	return STATUS_META[status] ?? UNKNOWN_STATUS_META;
}

/** True for non-terminal statuses (drives elapsed timers, pulse dots, running counts). */
export function isLiveSubagentStatus(status: string): boolean {
	return statusMeta(status).live;
}

/** Elapsed runtime from the agent's progress sample, advancing live rows by `now - lastUpdate`. */
export function subagentElapsedMs(agent: SubagentSnapshot, now: number): number | null {
	const live = isLiveSubagentStatus(agent.status);
	const sinceUpdate = live && Number.isFinite(agent.lastUpdate) ? Math.max(0, now - agent.lastUpdate) : null;
	const sampled = agent.progress?.durationMs;
	if (typeof sampled === "number" && Number.isFinite(sampled)) return Math.max(0, sampled + (sinceUpdate ?? 0));
	return sinceUpdate;
}

/** Register every `task` tool call in a transcript page as owned by `agentId`. */
export function registerTranscriptToolCalls(agentId: string, messages: AgentMessage[]): void {
	const ids: string[] = [];
	for (const message of messages) {
		if (message.role !== "assistant" || !Array.isArray(message.content)) continue;
		for (const part of message.content) {
			if (part.type === "toolCall" && part.name === "task") ids.push(part.id);
		}
	}
	if (ids.length > 0) useSubagentGraphStore.getState().registerToolCallOwners(agentId, ids);
}

/** Human task label used by sidebar rows, the agents page, and the transcript sheet. */
export function subagentPrimaryLabel(agent: SubagentSnapshot, maxLength = 60): string {
	const assignment = agent.assignment ?? unwrapStockPrompt(agent.task);
	const raw =
		assignmentTitle(assignment) ??
		(agent.description ? stripTitlePrefix(agent.description) : undefined) ??
		assignmentHeadline(assignment) ??
		agent.agent;
	const text = raw.trim() || agent.agent;
	return text.length > maxLength ? `${text.slice(0, maxLength - 1)}…` : text;
}
