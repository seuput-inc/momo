/**
 * Agents › Live: the session's subagents (running, parked, finished) with status, elapsed time, model, progress note,
 * transcript sheet, inline-confirmed stop, revive, pause/resume all, and abort turn.
 */

import { Bot, Check, MessageSquare, Pause, Play, RotateCcw, Square, X } from "lucide-react";
import { memo, useCallback, useEffect, useMemo, useState } from "react";
import { RESTART_CUT_STATUS, restartCutNote } from "../../../shared/restart-cuts";
import type { SubagentSnapshot } from "../../../shared/rpc-types";
import { formatElapsed } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { abortActiveTurn } from "../../lib/messages";
import { useNowTick } from "../../lib/now-tick";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { useSubagentsStore } from "../../stores/subagents";
import { useUiStore } from "../../stores/ui";
import { Badge, EmptyState, IconButton, ListRow } from "../common";
import { SubagentTranscriptSheet } from "../panels/SubagentTranscriptSheet";
import { runSubagentAction } from "../panels/subagent-actions";
import { isLiveSubagentStatus, statusMeta, subagentElapsedMs, subagentPrimaryLabel } from "../panels/subagent-graph";
import { compactModelLabel, compactModelText, modelRefOf } from "../settings/providers/provider-marks";
import { ActionButton, agentSourceLabel, ErrorEmpty, rpcOk, useAction } from "./shared";

const statusOrder = (status: string) =>
	isLiveSubagentStatus(status)
		? 0
		: status === "failed"
			? 1
			: status === "cancelled" || status === "aborted" || status === RESTART_CUT_STATUS
				? 2
				: 3;

const AgentRow = memo(function AgentRow(p: {
	agent: SubagentSnapshot;
	now: number;
	actionState: "idle" | "confirming" | "working";
	ready: boolean;
	onView: () => void;
	onAbort: () => void;
	onAbortConfirm: () => void;
	onAbortCancel: () => void;
	onRevive: () => void;
}) {
	const { agent, now, actionState, ready } = p;
	const t = useT();
	const meta = statusMeta(agent.status);
	const elapsed = subagentElapsedMs(agent, now);
	const title = subagentPrimaryLabel(agent);
	const stoppable = (meta.live || agent.status === "stale") && agent.kind !== "advisor";
	const revivable = agent.status === "parked" && agent.kind !== "advisor";
	const notConnected = !ready ? t("agentHub.notConnected") : undefined;
	const description = [
		agent.agent,
		agent.agentSource && agentSourceLabel(t, agent.agentSource),
		t(agent.kind === "advisor" ? "agentHub.hub.readOnly" : "agentHub.hub.kind.sub"),
		agent.progress?.resolvedModel && compactModelText(compactModelLabel(modelRefOf(agent.progress.resolvedModel))),
		agent.progress?.description !== title && agent.progress?.description,
		!agent.progress?.description && restartCutNote(agent),
	]
		.filter(Boolean)
		.join(" · ");
	return (
		<ListRow
			actions={
				<>
					<IconButton
						icon={<MessageSquare />}
						label={t("agentHub.hub.viewMessages")}
						onClick={p.onView}
						size="sm"
					/>
					{stoppable &&
						(actionState === "confirming" ? (
							<>
								<IconButton
									autoFocus
									disabled={!ready}
									icon={<Check />}
									label={t("agentHub.hub.confirmAbort")}
									onClick={p.onAbortConfirm}
									size="sm"
									variant="danger"
								/>
								<IconButton
									icon={<X />}
									label={t("agentHub.hub.cancelAbort")}
									onClick={p.onAbortCancel}
									size="sm"
								/>
							</>
						) : (
							<IconButton
								disabled={actionState === "working" || !ready}
								icon={<Square />}
								label={t("agentHub.hub.abortAgent")}
								onClick={p.onAbort}
								size="sm"
								title={notConnected}
							/>
						))}
					{revivable && (
						<IconButton
							disabled={actionState === "working" || !ready}
							icon={<RotateCcw />}
							label={t("agentHub.hub.reviveAgent")}
							onClick={p.onRevive}
							size="sm"
							title={notConnected}
						/>
					)}
				</>
			}
			description={description}
			leading={
				<Badge dot pulse={meta.live} variant={meta.variant}>
					{t(meta.labelKey)}
				</Badge>
			}
			meta={elapsed !== null && elapsed >= 1000 ? formatElapsed(elapsed) : undefined}
			onClick={p.onView}
			selected={actionState === "confirming"}
			title={title}
			titleText={title}
		/>
	);
});

export function LiveAgents() {
	const tabRpc = useTabRpc();
	const t = useT();
	const ready = useSessionStore(s => s.status) === "ready";
	const agentsPaused = useSessionStore(s => s.agentsPaused);
	const subagents = useSubagentsStore(s => s.subagents);
	const loadError = useSubagentsStore(s => s.error);
	const openAgents = useUiStore(s => s.openAgents);
	const { busy, run } = useAction<"pause" | "stop">();
	const [viewingId, setViewingId] = useState<string | null>(null);
	const [rowAction, setRowAction] = useState<{ id: string; state: "confirming" | "working" } | null>(null);

	useEffect(() => {
		if (viewingId !== null && !subagents.has(viewingId)) setViewingId(null);
	}, [viewingId, subagents]);

	const sorted = useMemo(
		() => [...subagents.values()].sort((a, b) => statusOrder(a.status) - statusOrder(b.status) || b.index - a.index),
		[subagents],
	);
	const counts = useMemo(() => {
		const map = new Map<string, number>();
		for (const agent of subagents.values()) map.set(agent.status, (map.get(agent.status) ?? 0) + 1);
		return map;
	}, [subagents]);
	const hasRunning = sorted.some(a => isLiveSubagentStatus(a.status));
	const now = useNowTick(hasRunning);
	const refresh = useCallback(() => (ready ? useSubagentsStore.getState().refresh() : undefined), [ready]);

	const runRowAction = useCallback(
		async (id: string, action: "abort" | "revive") => {
			if (!ready) return;
			setRowAction({ id, state: "working" });
			try {
				if (await runSubagentAction(tabRpc, id, action, t)) await refresh();
			} finally {
				setRowAction(null);
			}
		},
		[ready, t, refresh, tabRpc],
	);

	const notConnected = !ready ? t("agentHub.notConnected") : undefined;
	return (
		<div className="flex flex-col gap-4">
			{(sorted.length > 0 || agentsPaused) && (
				<div className="flex flex-wrap items-center gap-2">
					{[...counts].map(([status, count]) => {
						const meta = statusMeta(status);
						return (
							<Badge dot key={status} pulse={meta.live} variant={meta.variant}>
								{t(meta.labelKey)} {count}
							</Badge>
						);
					})}
					<div className="ml-auto flex items-center gap-2">
						<ActionButton
							aria-pressed={agentsPaused}
							disabled={!ready}
							icon={agentsPaused ? <Play /> : <Pause />}
							loading={busy === "pause"}
							onClick={() =>
								ready &&
								busy !== "pause" &&
								void run(
									"pause",
									async () => {
										const data = rpcOk<{ paused?: boolean; pausedAt?: number } | undefined>(
											await tabRpc.setAgentsPaused(!agentsPaused),
										);
										const paused = data?.paused ?? !agentsPaused;
										useSessionStore.setState({
											agentsPaused: paused,
											agentsPausedAt: paused ? (data?.pausedAt ?? Date.now()) : null,
										});
									},
									{ errorTitle: t("agentHub.hub.pauseFailed") },
								)
							}
							title={notConnected ?? t(agentsPaused ? "agentHub.hub.resumeAgents" : "cmd.pause.desc")}
						>
							{t(agentsPaused ? "agentHub.hub.resumeAgents" : "agentHub.hub.pauseAgents")}
						</ActionButton>
						{hasRunning && (
							<ActionButton
								disabled={!ready}
								disabledReason={notConnected}
								icon={<Square />}
								loading={busy === "stop"}
								onClick={() =>
									ready &&
									void run("stop", () => abortActiveTurn(undefined, undefined, "agents-page"), {
										errorTitle: t("agentHub.hub.abortFailed"),
									})
								}
							>
								{t("agentHub.hub.abortTurn")}
							</ActionButton>
						)}
					</div>
				</div>
			)}

			{sorted.length === 0 ? (
				loadError ? (
					<ErrorEmpty
						error={loadError}
						icon={<Bot />}
						onRetry={() => void refresh()}
						retryDisabled={!ready}
						retryDisabledReason={notConnected}
						title={t("subagent.loadFailed")}
					/>
				) : (
					<EmptyState
						actions={
							<ActionButton onClick={() => openAgents("definitions")}>
								{t("agents.live.viewDefinitions")}
							</ActionButton>
						}
						description={t("subagent.emptyHint")}
						icon={<Bot />}
						title={t("subagent.empty")}
					/>
				)
			) : (
				<div className="flex flex-col gap-0.5">
					{sorted.map(agent => (
						<AgentRow
							actionState={rowAction?.id === agent.id ? rowAction.state : "idle"}
							agent={agent}
							key={agent.id}
							now={now}
							onAbort={() => setRowAction({ id: agent.id, state: "confirming" })}
							onAbortCancel={() => setRowAction(null)}
							onAbortConfirm={() => void runRowAction(agent.id, "abort")}
							onRevive={() => void runRowAction(agent.id, "revive")}
							onView={() => setViewingId(agent.id)}
							ready={ready}
						/>
					))}
				</div>
			)}

			<SubagentTranscriptSheet
				agent={viewingId !== null ? (subagents.get(viewingId) ?? null) : null}
				onClose={() => setViewingId(null)}
			/>
		</div>
	);
}
