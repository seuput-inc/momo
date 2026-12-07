/**
 * Side panel › Jobs: async background jobs of the session and its subagents (`/jobs`) as stock's tree,
 * active subtrees first. Only top-level jobs owned by the session offer Cancel.
 */

import { Bot, ChevronRight, Hourglass } from "lucide-react";
import { useId, useState } from "react";
import type { RpcAsyncJobItem, RpcJobRow } from "../../../shared/rpc-types";
import { useJobs, useJobsRead } from "../../hooks/use-background-jobs";
import { AnsiText } from "../../lib/ansi";
import { formatClock, formatDuration, formatElapsed } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { PREVIEW_SCROLL_LG } from "../../lib/preview";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSubagentsStore } from "../../stores/subagents";
import { toastError } from "../../stores/toast";
import { Badge, type BadgeVariant, Button, EmptyState, SkeletonRows } from "../common";
import { PANEL_ROW_SURFACE, PanelToolbar } from "./PanelChrome";
import { PanelErrorBanner } from "./panel-primitives";
import { subagentPrimaryLabel } from "./subagent-graph";

const STATUS_VARIANT: Record<RpcAsyncJobItem["status"], BadgeVariant> = {
	running: "success",
	completed: "default",
	failed: "error",
	cancelled: "warning",
};

const JOB_SKELETON_WIDTHS = [58, 72, 46] as const;
const ROW_INSET_PX = 12;
const ROW_INDENT_PX = 20;

const isLiveJob = (job: RpcAsyncJobItem) => job.status === "running" || job.cancellationPending === true;

/** Splits top-level subtrees into still-working vs settled while keeping each subtree intact. */
export function splitJobRows(rows: readonly RpcJobRow[]): { running: RpcJobRow[]; recent: RpcJobRow[] } {
	const groups: RpcJobRow[][] = [];
	for (const row of rows) {
		const group = groups.at(-1);
		if (row.depth === 0 || !group) groups.push([row]);
		else group.push(row);
	}
	const works = (group: RpcJobRow[]) => group.some(row => row.kind === "job" && isLiveJob(row.job));
	return {
		running: groups.filter(works).flat(),
		recent: groups.filter(group => !works(group)).flat(),
	};
}

export function JobsPanel() {
	const t = useT();
	const rpc = useTabRpc();
	const { rows: rawRows, updatedAt, error } = useJobs(jobsFeed => jobsFeed);
	const readJobs = useJobsRead();
	const [retrying, setRetrying] = useState(false);
	const [cancelling, setCancelling] = useState<string | null>(null);
	const sectionId = useId();
	const loading = rawRows === null && error === null;
	const rows = rawRows ?? [];
	const subagents = useSubagentsStore(state => state.subagents);
	const agentTitle = (id: string) => {
		const agent = subagents.get(id);
		return agent ? subagentPrimaryLabel(agent, 48) : undefined;
	};

	const { running, recent } = splitJobRows(rows);
	const now = useNowTick(running.length > 0);

	const retry = async () => {
		setRetrying(true);
		try {
			await readJobs();
		} finally {
			setRetrying(false);
		}
	};

	const cancelJob = async (jobId: string) => {
		setCancelling(jobId);
		try {
			const response = await rpc.command({ type: "cancel_job", jobId });
			if (!response.success) throw new Error(response.error);
			await readJobs();
		} catch (cause) {
			toastError({ title: t("jobs.cancelFailed"), error: cause });
		} finally {
			setCancelling(null);
		}
	};

	const renderRow = (row: RpcJobRow) => {
		const indent = ROW_INDENT_PX * row.depth;
		const rowStyle = { paddingInlineStart: ROW_INSET_PX + indent, paddingInlineEnd: ROW_INSET_PX };
		const connector = row.depth > 0 && (
			<span
				aria-hidden
				className="pointer-events-none absolute top-0 h-5 w-2.5 rounded-bl-(--sc-radius-sm) border-b border-l border-(--sc-line)"
				style={{ insetInlineStart: ROW_INSET_PX + indent - ROW_INDENT_PX / 2 }}
			/>
		);
		if (row.kind === "agent") {
			const name = agentTitle(row.agentId) ?? row.agentId;
			return (
				<li
					aria-label={t("jobs.subagentGroup", { name })}
					className="relative flex min-w-0 items-center gap-1.5 pb-1 text-sc-xs text-(--sc-text-muted)"
					data-job-agent-id={row.agentId}
					data-job-depth={row.depth}
					key={`agent:${row.agentId}`}
					style={rowStyle}
				>
					{connector}
					<Bot aria-hidden className="size-(--sc-icon-sm) shrink-0" />
					<span className="min-w-0 truncate" title={name}>
						{name}
					</span>
				</li>
			);
		}
		const { job } = row;
		const live = isLiveJob(job);
		const preview = job.errorPreview ?? job.resultPreview;
		const title = (job.type === "task" && job.agentId ? agentTitle(job.agentId) : undefined) ?? job.label;
		return (
			<li
				className="relative pb-1 job-group"
				data-job-depth={row.depth}
				data-job-id={job.id}
				key={job.id}
				style={rowStyle}
			>
				{connector}
				<div className={`${PANEL_ROW_SURFACE} border border-(--sc-line) bg-(--sc-surface-sidebar)`}>
					<div className="flex min-w-0 items-start gap-2">
						<span title={title} className="line-clamp-2 min-w-0 flex-1 text-sc-sm break-words text-(--sc-text)">
							{title}
						</span>
						{!(job.status === "running" && !job.cancellationPending) && (
							<Badge dot variant={STATUS_VARIANT[job.status]}>
								{t(job.cancellationPending ? "jobs.cancelling" : `jobs.status.${job.status}`)}
							</Badge>
						)}
						{job.status === "running" && row.cancellable && (
							<Button
								className="shrink-0"
								size="sm"
								variant="secondary"
								disabled={job.cancellationPending || cancelling === job.id}
								onClick={() => void cancelJob(job.id)}
							>
								{t("common.cancel")}
							</Button>
						)}
					</div>
					<div className="mt-0.5 flex min-w-0 items-center gap-1.5 text-sc-xs text-(--sc-text-muted)">
						<span className="shrink-0">{t(`jobs.type.${job.type}`)}</span>
						<span aria-hidden>·</span>
						<span className="shrink-0 tabular-nums">
							{live
								? formatElapsed(Math.max(0, now - job.startTime))
								: job.endedAt !== undefined
									? formatDuration(Math.max(0, job.endedAt - job.startTime))
									: t("jobs.durationUnavailable")}
						</span>
					</div>
					{preview && (
						<details className="group/job mt-1 job-details" open={live}>
							<summary className="flex min-h-(--sc-control-sm) cursor-pointer list-none items-center gap-1 rounded-(--sc-radius-sm) text-sc-xs text-(--sc-text-muted) hover:text-(--sc-text) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring) [&::-webkit-details-marker]:hidden">
								<ChevronRight aria-hidden className="size-(--sc-icon-sm) shrink-0 group-open/job:rotate-90" />
								{t("jobs.result")}
							</summary>
							<pre
								className={`${PREVIEW_SCROLL_LG} mt-1 rounded-(--sc-radius-sm) bg-(--sc-surface-elevated) p-2 font-mono text-sc-xs whitespace-pre-wrap break-words text-(--sc-text-secondary)`}
							>
								<AnsiText text={preview} />
							</pre>
							{job.previewTruncated && (
								<p className="mt-1 text-sc-xs text-(--sc-text-subtle)">{t("diffPanel.previewLimited")}</p>
							)}
						</details>
					)}
				</div>
			</li>
		);
	};

	const renderSection = (id: string, title: string, items: RpcJobRow[]) =>
		items.length > 0 && (
			<section aria-labelledby={id}>
				<h3
					className="flex items-center gap-2 px-3 pt-3 pb-1 text-sc-xs font-medium text-(--sc-text-muted)"
					id={id}
				>
					{title}
					<Badge>{items.filter(row => row.kind === "job").length}</Badge>
				</h3>
				<ul>{items.map(renderRow)}</ul>
			</section>
		);

	return (
		<div className="flex min-h-0 flex-1 flex-col overflow-y-auto pb-3">
			{error && (
				<PanelErrorBanner error={error} onRetry={() => void retry()} retrying={retrying} title={t("jobs.error")} />
			)}
			{loading ? (
				<SkeletonRows className="px-1 py-2" label={t("jobs.loading")} widths={JOB_SKELETON_WIDTHS} />
			) : rows.length === 0 ? (
				!error && <EmptyState className="flex-1" icon={<Hourglass />} size="sm" title={t("jobs.empty")} />
			) : (
				<>
					{updatedAt && (
						<PanelToolbar className="text-sc-xs text-(--sc-text-subtle)">
							{t("jobs.updated", { time: formatClock(updatedAt) })}
						</PanelToolbar>
					)}
					{renderSection(`${sectionId}-running`, t("jobs.running"), running)}
					{renderSection(`${sectionId}-recent`, t("jobs.recentLimited"), recent)}
				</>
			)}
		</div>
	);
}
