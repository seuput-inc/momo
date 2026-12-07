import { Ban, CheckCircle2, CircleAlert, CircleX, Clock3, MessageCircle, SquareTerminal, Users } from "lucide-react";
import type { ReactNode } from "react";
import { cx, formatDuration, resultDetails, resultText, sanitizeToolText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { PREVIEW_SCROLL_SM } from "../../../lib/preview";
import { ProgressBar, Spinner } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { ToolPreBox, ToolSurface } from "./ToolTextPreview";
import {
	asNonEmptyString,
	asNumber,
	asRecord,
	asString,
	asStringArray,
	clipText,
	effectiveResult,
	mapDefined,
	ToolColorDot,
	ToolErrorBox,
	ToolHeader,
	type TranslateFn,
	translateOrFallback,
} from "./tool-frame";

type JobStatus = "running" | "completed" | "failed" | "cancelled";

interface JobRow {
	id: string;
	type?: string;
	status: JobStatus;
	label?: string;
	durationMs?: number;
	exitCode?: number;
	resultText?: string;
	errorText?: string;
	/** The task agent's own completion estimate (0–100) while running. */
	completionPercent?: number;
	resolvedModel?: string;
	advisor?: boolean;
}

interface AgentRow {
	id: string;
	live: boolean;
	activity?: string;
	ageMs?: number;
	parentId?: string;
}

interface DaemonRow {
	name: string;
	state?: string;
	pid?: number;
	startedAt?: number;
	exitedAt?: number;
	detached?: boolean;
	persist?: boolean;
}

export interface CoordMessage {
	from?: string;
	body?: string;
	ts?: number;
	replyTo?: string;
}

export interface CoordReceipt {
	to: string;
	outcome?: string;
	error?: string;
}

export interface CoordCancelled {
	id: string;
	status?: string;
}

function asJob(value: unknown): JobRow | undefined {
	const row = asRecord(value);
	const id = asString(row?.id);
	const status = row?.status;
	if (!row || id === undefined) return undefined;
	if (status !== "running" && status !== "completed" && status !== "failed" && status !== "cancelled")
		return undefined;
	const duration = asNumber(row.durationMs);
	const pct = asNumber(row.completionPercent);
	return {
		id,
		type: asNonEmptyString(row.type),
		status,
		label: asNonEmptyString(row.label),
		durationMs: duration !== undefined ? Math.max(0, duration) : undefined,
		exitCode: asNumber(row.exitCode),
		resultText: asNonEmptyString(row.resultText),
		errorText: asNonEmptyString(row.errorText),
		completionPercent: pct !== undefined ? Math.min(100, Math.max(0, pct)) : undefined,
		resolvedModel: asNonEmptyString(row.resolvedModel),
		advisor: row.advisor === true,
	};
}

function asAgent(value: unknown): AgentRow | undefined {
	const row = asRecord(value);
	const id = asString(row?.id);
	if (!row || id === undefined) return undefined;
	const age = asNumber(row.ageMs);
	return {
		id,
		live: row.live !== false,
		activity: asNonEmptyString(row.activity),
		ageMs: age !== undefined ? Math.max(0, age) : undefined,
		parentId: asNonEmptyString(row.parentId),
	};
}

function asDaemon(value: unknown): DaemonRow | undefined {
	const row = asRecord(value);
	const name = asString(row?.name);
	if (!row || name === undefined) return undefined;
	return {
		name,
		state: asNonEmptyString(row.state),
		pid: asNumber(row.pid),
		startedAt: asNumber(row.startedAt),
		exitedAt: asNumber(row.exitedAt),
		detached: row.detached === true,
		persist: row.persist === true,
	};
}

export function asCoordMessage(value: unknown): CoordMessage | undefined {
	const row = asRecord(value);
	if (!row) return undefined;
	return {
		from: asNonEmptyString(row.from),
		body: asNonEmptyString(row.body),
		ts: asNumber(row.ts),
		replyTo: asNonEmptyString(row.replyTo),
	};
}

export function parseCoordCancelled(value: unknown): CoordCancelled[] {
	return mapDefined(value, item => {
		const row = asRecord(item);
		const id = asString(row?.id);
		return row && id !== undefined ? { id, status: asString(row.status) } : undefined;
	});
}

export function parseCoordReceipts(value: unknown): CoordReceipt[] {
	return mapDefined(value, item => {
		const row = asRecord(item);
		const to = asString(row?.to);
		return row && to !== undefined ? { to, outcome: asString(row.outcome), error: asString(row.error) } : undefined;
	});
}

const JOB_STATUS_COLOR: Record<JobStatus, string> = {
	completed: "var(--sc-success)",
	failed: "var(--sc-danger)",
	cancelled: "var(--sc-warning)",
	running: "var(--sc-accent)",
};

function StatusIcon({ status }: { status: JobStatus }) {
	if (status === "running") return <Spinner className="inline-flex shrink-0" inheritColor size="sm" />;
	if (status === "completed") return <CheckCircle2 aria-hidden className="size-(--sc-icon-sm) shrink-0" />;
	if (status === "failed") return <CircleX aria-hidden className="size-(--sc-icon-sm) shrink-0" />;
	return <Ban aria-hidden className="size-(--sc-icon-sm) shrink-0" />;
}

function shortText(value: string | undefined, max = 240): string {
	return value ? clipText(sanitizeToolText(value), max) : "";
}

function statusLabel(t: TranslateFn, status: string): string {
	return translateOrFallback(t, "tools.coordination.status", status, shortText(status, 80));
}

function Section({ children }: { children: ReactNode }) {
	return <ToolSurface className="max-h-56 overflow-auto">{children}</ToolSurface>;
}

function InlineLogPre({ text }: { text: string }) {
	return (
		<pre
			className={cx(
				"mt-1 whitespace-pre-wrap break-words border-t border-(--sc-line) pt-1 font-mono text-omp-xs text-(--sc-tool-output)",
				PREVIEW_SCROLL_SM,
			)}
		>
			{shortText(text, 4_000)}
		</pre>
	);
}

function JobRowView({ job, t }: { job: JobRow; t: TranslateFn }) {
	const color = JOB_STATUS_COLOR[job.status];
	return (
		<div className="flex min-w-0 items-center gap-2 py-1 font-mono text-omp-sm">
			<span className="shrink-0" style={{ color }}>
				<StatusIcon status={job.status} />
			</span>
			<span className="shrink-0 font-semibold text-(--sc-text)">{shortText(job.id, 120)}</span>
			{job.type && <span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">{shortText(job.type, 80)}</span>}
			{job.label && (
				<span className="min-w-0 flex-1 truncate text-(--sc-text-muted)" title={shortText(job.label, 240)}>
					{shortText(job.label)}
				</span>
			)}
			{job.status === "running" && job.completionPercent !== undefined && (
				<ProgressBar
					ariaLabel={t("tools.coordination.estimate")}
					className="w-20 shrink-0"
					tone="progress"
					height={4}
					value={job.completionPercent / 100}
				/>
			)}
			{job.resolvedModel && (
				<span className="max-w-40 shrink-0 truncate text-omp-xs text-(--sc-text-subtle)" title={job.resolvedModel}>
					{job.resolvedModel}
				</span>
			)}
			{job.advisor && (
				<span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">{t("tools.coordination.advisor")}</span>
			)}
			<span className="shrink-0 text-omp-xs" style={{ color }}>
				{statusLabel(t, job.status)}
			</span>
			{job.durationMs !== undefined && (
				<span className="shrink-0 text-omp-xs tabular-nums text-(--sc-text-subtle)">
					{formatDuration(job.durationMs)}
				</span>
			)}
			{job.exitCode !== undefined && (
				<span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">
					{t("tools.coordination.exit", { code: job.exitCode })}
				</span>
			)}
		</div>
	);
}

function JobSection({
	jobs,
	t,
	preview = true,
	footer,
}: {
	jobs: JobRow[];
	t: TranslateFn;
	preview?: boolean;
	footer?: ReactNode;
}) {
	if (jobs.length === 0) return null;
	return (
		<Section>
			{jobs.map(job => {
				const text = preview ? (job.errorText ?? job.resultText) : undefined;
				return (
					<div key={job.id}>
						<JobRowView job={job} t={t} />
						{text && (
							<ToolPreBox
								ansi
								className={cx("mt-1 break-words text-omp-xs", PREVIEW_SCROLL_SM)}
								text={shortText(text, 4_000)}
							/>
						)}
					</div>
				);
			})}
			{footer}
		</Section>
	);
}

function AgentRowView({ agent, t }: { agent: AgentRow; t: TranslateFn }) {
	const color = agent.live ? "var(--sc-accent)" : "var(--sc-warning)";
	return (
		<div className="flex min-w-0 items-center gap-2 py-1 font-mono text-omp-sm">
			<ToolColorDot color={color} />
			<span className="shrink-0 font-semibold text-(--sc-text)">{shortText(agent.id, 120)}</span>
			{agent.activity && (
				<span className="min-w-0 flex-1 truncate text-(--sc-text-muted)">{shortText(agent.activity)}</span>
			)}
			{agent.parentId && (
				<span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">← {shortText(agent.parentId, 80)}</span>
			)}
			<span className="shrink-0 text-omp-xs" style={{ color }}>
				{agent.live ? t("tools.coordination.agentRunning") : t("tools.coordination.agentStale")}
			</span>
			{agent.ageMs !== undefined && (
				<span className="shrink-0 text-omp-xs tabular-nums text-(--sc-text-subtle)">
					{formatDuration(agent.ageMs)}
				</span>
			)}
		</div>
	);
}

function DaemonRowView({ daemon, t }: { daemon: DaemonRow; t: TranslateFn }) {
	const elapsed =
		daemon.startedAt !== undefined ? Math.max(0, (daemon.exitedAt ?? Date.now()) - daemon.startedAt) : undefined;
	return (
		<div className="flex min-w-0 items-center gap-2 py-1 font-mono text-omp-sm">
			<SquareTerminal aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
			<span className="shrink-0 font-semibold text-(--sc-text)">{shortText(daemon.name, 120)}</span>
			{daemon.state && (
				<span className="shrink-0 text-omp-xs text-(--sc-text-muted)">{shortText(daemon.state, 80)}</span>
			)}
			{daemon.pid !== undefined && (
				<span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">
					{t("tools.coordination.pid", { pid: daemon.pid })}
				</span>
			)}
			{elapsed !== undefined && (
				<span className="ml-auto shrink-0 text-omp-xs tabular-nums text-(--sc-text-subtle)">
					{formatDuration(elapsed)}
				</span>
			)}
		</div>
	);
}

function CancelledSection({ rows, t }: { rows: CoordCancelled[]; t: TranslateFn }) {
	if (rows.length === 0) return null;
	return (
		<Section>
			{rows.map(row => (
				<div className="flex items-center gap-2 py-1 font-mono text-omp-sm" key={row.id}>
					<Ban aria-hidden className="size-(--sc-icon-sm) text-(--sc-warning)" />
					<span className="font-semibold text-(--sc-text)">{shortText(row.id, 120)}</span>
					<span className="text-omp-xs text-(--sc-warning)">{statusLabel(t, row.status ?? "cancelled")}</span>
				</div>
			))}
		</Section>
	);
}

/** Renderer for the upstream `wait` coordination tool. */
export function WaitRenderer(props: ToolRendererProps) {
	const t = useT();
	const effective = effectiveResult(props);
	const details = resultDetails(effective);
	const jobs = mapDefined(details?.jobs, asJob);
	const agents = mapDefined(details?.agents, asAgent);
	const waited = asCoordMessage(details?.waited);
	const cancelled = parseCoordCancelled(details?.cancelled);
	const text = shortText(resultText(effective));
	const running = jobs.filter(job => job.status === "running").length;
	const failed = jobs.filter(job => job.status === "failed").length;
	const Icon = waited ? MessageCircle : running > 0 ? Clock3 : failed > 0 ? CircleAlert : CheckCircle2;

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<Icon aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-status-subagents)" />
				<span className="font-semibold text-(--sc-text)">{t("tools.coordination.wait")}</span>
				{details?.interrupted === true && (
					<span className="text-omp-xs text-(--sc-text-subtle)">{t("tools.coordination.interrupted")}</span>
				)}
				{jobs.length > 0 && (
					<span className="text-omp-xs text-(--sc-text-subtle)">
						{t("tools.coordination.jobs", { count: jobs.length })}
					</span>
				)}
				{agents.length > 0 && (
					<span className="text-omp-xs text-(--sc-text-subtle)">
						{t("tools.coordination.agents", { count: agents.length })}
					</span>
				)}
				{props.isPartial && (
					<span className="ml-auto text-omp-xs text-(--sc-accent)">{t("tools.coordination.waiting")}</span>
				)}
			</ToolHeader>
			{waited && (
				<ToolSurface className="py-1.5 font-sans">
					<div className="flex items-center gap-2 font-mono text-omp-xs text-(--sc-text-subtle)">
						<MessageCircle aria-hidden className="size-(--sc-icon-sm)" />
						{waited.from && <span className="font-semibold text-(--sc-text)">{shortText(waited.from, 120)}</span>}
						{waited.replyTo && <span>{t("tools.coordination.reply")}</span>}
					</div>
					{waited.body && (
						<div className="mt-0.5 whitespace-pre-wrap text-(--sc-text-muted)">
							{shortText(waited.body, 2_000)}
						</div>
					)}
				</ToolSurface>
			)}
			<JobSection jobs={jobs} t={t} />
			{agents.length > 0 && (
				<Section>
					{agents.map(agent => (
						<AgentRowView agent={agent} key={agent.id} t={t} />
					))}
				</Section>
			)}
			<CancelledSection rows={cancelled} t={t} />
			{!waited && jobs.length === 0 && agents.length === 0 && cancelled.length === 0 && text && (
				<ToolPreBox className="text-omp-xs" text={text} />
			)}
		</div>
	);
}

/** Renderer for `read proc://…` snapshots introduced by the upstream protocol. */
export function ProcReadRenderer(props: ToolRendererProps & { id: string; procDetails?: unknown }) {
	const { id, isError, isPartial, procDetails } = props;
	const t = useT();
	const effective = effectiveResult(props);
	const proc = asRecord(procDetails);
	const job = asJob(proc?.job);
	const allJobs = job ? [job] : mapDefined(proc?.jobs, asJob);
	const agents = mapDefined(proc?.agents, asAgent);
	const daemon = asDaemon(proc?.daemon);
	const daemons = mapDefined(proc?.daemons, asDaemon);
	const lines = asStringArray(proc?.terminalRows);
	const procLog = asNonEmptyString(proc?.log);
	const log = procLog ?? resultText(effective);
	const daemonOutput = lines.length > 0 ? lines.join("\n") : log;
	const title = id ? `${t("tools.coordination.process")} ${shortText(id, 120)}` : t("tools.coordination.processes");

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<SquareTerminal aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
				<span className="font-semibold text-(--sc-text)">{title}</span>
				{daemon?.state && <span className="text-omp-xs text-(--sc-text-muted)">{daemon.state}</span>}
				{isPartial && (
					<span className="ml-auto text-omp-xs text-(--sc-accent)">{t("tools.coordination.reading")}</span>
				)}
			</ToolHeader>
			{isError ? <ToolErrorBox>{shortText(resultText(effective), 4_000)}</ToolErrorBox> : null}
			<JobSection footer={job && procLog ? <InlineLogPre text={procLog} /> : undefined} jobs={allJobs} t={t} />
			{daemon && (
				<Section>
					<DaemonRowView daemon={daemon} t={t} />
					{daemonOutput && <InlineLogPre text={daemonOutput} />}
				</Section>
			)}
			{daemons.length > 0 && (
				<Section>
					{daemons.map(item => (
						<DaemonRowView daemon={item} key={item.name} t={t} />
					))}
				</Section>
			)}
			{agents.length > 0 && (
				<Section>
					{agents.map(agent => (
						<AgentRowView agent={agent} key={agent.id} t={t} />
					))}
				</Section>
			)}
			{!isError && allJobs.length === 0 && !daemon && daemons.length === 0 && agents.length === 0 && log && (
				<ToolPreBox className={cx("break-words text-omp-xs", PREVIEW_SCROLL_SM)} text={shortText(log, 4_000)} />
			)}
		</div>
	);
}

/** Renderer for `write agent://…` peer messages and `write proc://…` controls. */
export function ProtocolWriteRenderer(props: ToolRendererProps & { target: string; content?: string }) {
	const { target, content, isError, isPartial } = props;
	const t = useT();
	const effective = effectiveResult(props);
	const outer = resultDetails(effective);
	const isAgent = /^agent:\/\//i.test(target);
	const targetId = target.replace(/^(?:agent|proc):\/\//i, "");
	const action = targetId.endsWith("/kill") ? "kill" : targetId.endsWith("/mode") ? "mode" : "stdin";
	const id = targetId.replace(/\/(?:kill|mode)$/, "") || t("tools.coordination.processes");
	const protocolDetails = asRecord(outer?.[isAgent ? "message" : "proc"]);
	const daemon = asDaemon(protocolDetails?.daemon);
	const jobs = mapDefined(protocolDetails?.jobs, asJob);
	const cancelled = parseCoordCancelled(protocolDetails?.cancelled);
	const receipts = parseCoordReceipts(protocolDetails?.receipts);
	const title = isAgent ? t("tools.coordination.message") : `${t("tools.coordination.process")} ${action}`;
	const fallbackText =
		!isError && !content && !daemon && jobs.length === 0 && cancelled.length === 0 && receipts.length === 0
			? resultText(effective)
			: "";

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				{isAgent ? (
					<MessageCircle aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-status-subagents)" />
				) : (
					<SquareTerminal aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
				)}
				<span className="font-semibold text-(--sc-text)">{title}</span>
				<span className="min-w-0 truncate text-omp-xs text-(--sc-text-muted)">
					{shortText(isAgent ? targetId : id, 120)}
				</span>
				{isPartial && <Spinner className="ml-auto inline-flex text-(--sc-accent)" inheritColor size="sm" />}
			</ToolHeader>
			{content && (
				<ToolSurface className="whitespace-pre-wrap py-1.5 font-sans text-(--sc-text-muted)">
					{shortText(content, 2_000)}
				</ToolSurface>
			)}
			{isError && <ToolErrorBox>{shortText(resultText(effective), 4_000)}</ToolErrorBox>}
			{daemon && (
				<Section>
					<DaemonRowView daemon={daemon} t={t} />
				</Section>
			)}
			<JobSection jobs={jobs} preview={false} t={t} />
			<CancelledSection rows={cancelled} t={t} />
			{receipts.length > 0 && (
				<Section>
					{receipts.map(row => (
						<div className="flex items-center gap-2 py-1 font-mono text-omp-sm" key={row.to}>
							<Users aria-hidden className="size-(--sc-icon-sm) text-(--sc-status-subagents)" />
							<span className="text-(--sc-text)">{shortText(row.to, 120)}</span>
							<span className="text-omp-xs text-(--sc-text-muted)">{shortText(row.outcome ?? "sent", 80)}</span>
						</div>
					))}
				</Section>
			)}
			{fallbackText && <ToolPreBox className="text-omp-xs" text={shortText(fallbackText, 4_000)} />}
		</div>
	);
}
