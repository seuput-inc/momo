/**
 * Side panel's Subagent view: one-line header (agent/model mark, status, tokens, elapsed,
 * open/stop/copy), live transcript (`SubagentTranscript`), and steer form while running.
 */

import { Bot, Maximize2, Square } from "lucide-react";
import { useCallback, useState } from "react";
import { restartCutNote } from "../../../shared/restart-cuts";
import type { AgentMessage, SubagentSnapshot } from "../../../shared/rpc-types";
import { cx, formatElapsed, formatTokens } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { useTabRpc } from "../../lib/tab-rpc";
import { SessionRuntimeProvider, useTabSessionRuntime } from "../../stores/session-runtime-context";
import { useSubagentsStore } from "../../stores/subagents";
import type { PanelSubagent } from "../../stores/ui";
import { CopyButton, EmptyState, IconButton } from "../common";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { SubagentTranscript } from "./SubagentTranscript";
import { isSteerableSubagent, SteerSubagentForm, SubagentTranscriptSheet } from "./SubagentTranscriptSheet";
import { runSubagentAction } from "./subagent-actions";
import {
	isLiveSubagentStatus,
	type StatusMeta,
	statusMeta,
	subagentElapsedMs,
	subagentPrimaryLabel,
} from "./subagent-graph";
import { type SubagentTranscriptState, useSubagentTranscript } from "./use-subagent-transcript";

const DOT_CLASS: Record<StatusMeta["variant"], string> = {
	default: "bg-(--sc-text-subtle)",
	accent: "bg-(--sc-accent)",
	info: "bg-(--sc-info)",
	success: "bg-(--sc-success)",
	error: "bg-(--sc-danger)",
	warning: "bg-(--sc-warning)",
	attention: "bg-(--sc-attention)",
	muted: "bg-(--sc-text-subtle)",
};

/** Prose of a subagent transcript formatted for clipboard copy (tool work omitted). */
export function transcriptToText(
	messages: readonly AgentMessage[],
	labels: { user: string; assistant: string },
): string {
	const turns: string[] = [];
	for (const { role, content } of messages) {
		if (role !== "user" && role !== "assistant") continue;
		const text =
			typeof content === "string"
				? content.trim()
				: Array.isArray(content)
					? content
							.flatMap(part => (part.type === "text" ? [part.text] : []))
							.join("\n")
							.trim()
					: "";
		if (text) turns.push(`${role === "user" ? labels.user : labels.assistant}\n${text}`);
	}
	return turns.join("\n\n");
}

function Gone() {
	const t = useT();
	return (
		<EmptyState
			className="flex-1"
			description={t("panel.subagent.goneHint")}
			icon={<Bot />}
			size="sm"
			title={t("panel.subagent.gone")}
		/>
	);
}

function SubagentHeader({
	agent,
	transcript,
	onOpenFull,
}: {
	agent: SubagentSnapshot;
	transcript: SubagentTranscriptState;
	onOpenFull: () => void;
}) {
	const t = useT();
	const rpc = useTabRpc();
	const refresh = useSubagentsStore(s => s.refresh);
	const now = useNowTick(isLiveSubagentStatus(agent.status));
	const [stopping, setStopping] = useState(false);
	const meta = statusMeta(agent.status);
	const status = t(meta.labelKey);
	const model = agent.progress?.resolvedModel;
	const providerId = model?.includes("/") ? model.slice(0, model.indexOf("/")) : "";
	const label = subagentPrimaryLabel(agent);
	const elapsed = subagentElapsedMs(agent, now);
	const tokens = agent.progress?.tokens ?? 0;
	const stop = useCallback(async () => {
		setStopping(true);
		try {
			if (await runSubagentAction(rpc, agent.id, "abort", t)) void refresh();
		} finally {
			setStopping(false);
		}
	}, [rpc, agent.id, t, refresh]);

	return (
		<div className="omp-subagent-header flex min-h-(--sc-space-10) shrink-0 items-center gap-2 border-b border-(--sc-line) py-1.5 pr-1.5 pl-3">
			<div
				className="flex min-w-0 flex-1 items-center gap-2"
				title={[agent.agent, label, model, restartCutNote(agent)].filter(Boolean).join("\n")}
			>
				{providerId ? (
					<ProviderMark className="size-4" provider={{ id: providerId, name: providerId }} />
				) : (
					<Bot aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
				)}
				<span className="min-w-0 truncate text-sc-sm">
					<span className="font-medium text-(--sc-text)">{agent.agent}</span>
					{label !== agent.agent && <span className="text-(--sc-text-muted)"> · {label}</span>}
				</span>
			</div>
			<div
				className="flex shrink-0 items-center gap-2 text-sc-xs text-(--sc-text-muted) tabular-nums"
				data-subagent-status={agent.status}
			>
				<span className="flex items-center gap-1.5" title={status}>
					<span aria-hidden className={cx("size-1.5 rounded-full", DOT_CLASS[meta.variant])} />
					<span className="omp-subagent-header-status-label">{status}</span>
				</span>
				{tokens > 0 && (
					<span
						className="omp-subagent-header-tokens"
						title={t("workBoard.tokens", { tokens: formatTokens(tokens) })}
					>
						{formatTokens(tokens)}
					</span>
				)}
				{elapsed !== null && elapsed >= 1000 && <span>{formatElapsed(elapsed)}</span>}
			</div>
			<div className="no-drag flex shrink-0 items-center gap-0.5">
				<IconButton icon={<Maximize2 />} label={t("panel.subagent.openFull")} onClick={onOpenFull} size="sm" />
				{isSteerableSubagent(agent) && (
					<IconButton
						icon={<Square />}
						label={t("sidebar.subagents.stop")}
						loading={stopping}
						onClick={() => void stop()}
						size="sm"
					/>
				)}
				<CopyButton
					label={t("panel.subagent.copy")}
					text={() =>
						transcriptToText(transcript.messages, { user: t("panel.subagent.copyTask"), assistant: agent.agent })
					}
				/>
			</div>
		</div>
	);
}

function SubagentView({ agent }: { agent: SubagentSnapshot }) {
	const transcript = useSubagentTranscript(agent);
	const [full, setFull] = useState(false);
	return (
		<div className="omp-subagent-view flex min-h-0 flex-1 flex-col" data-panel-subagent={agent.id}>
			<SubagentHeader agent={agent} onOpenFull={() => setFull(true)} transcript={transcript} />
			<SubagentTranscript live={isLiveSubagentStatus(agent.status)} transcript={transcript} />
			{isSteerableSubagent(agent) && (
				<div className="shrink-0 px-3 pt-1 pb-3">
					<SteerSubagentForm agent={agent} key={agent.id} />
				</div>
			)}
			<SubagentTranscriptSheet agent={full ? agent : null} onClose={() => setFull(false)} />
		</div>
	);
}

function SubagentById({ agentId }: { agentId: string }) {
	const agent = useSubagentsStore(s => s.subagents.get(agentId));
	return agent ? <SubagentView agent={agent} key={agent.id} /> : <Gone />;
}

export function SubagentPanel({ subagent }: { subagent: PanelSubagent | null }) {
	const runtime = useTabSessionRuntime(subagent?.tabId ?? null);
	if (!subagent || !runtime) return <Gone />;
	return (
		<SessionRuntimeProvider runtime={runtime}>
			<SubagentById agentId={subagent.agentId} />
		</SessionRuntimeProvider>
	);
}
