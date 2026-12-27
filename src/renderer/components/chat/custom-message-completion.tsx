/** Completion verdicts and their disclosure controls arrive with the transcript, including on the first live frame. */
import { CheckCircle2, CirclePause, XCircle, Zap } from "lucide-react";
import { type ReactNode, useState } from "react";
import { asyncJobResults, asyncResultJobs } from "../../../shared/async-results";
import type { AgentMessage } from "../../../shared/rpc-types";
import { cx, formatDuration, headLines, resultText } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { Collapse, DisclosureButton, LinkButton } from "../common";
import { exitCodeOf, launchCompletionDaemons } from "./completion-events";
import { cutKey } from "./custom-message-notes";
import { useDeliveryCuts } from "./work/use-restart-cuts";

export function CompletionCard({ message, inProcess = false }: { message: AgentMessage; inProcess?: boolean }) {
	if (message.customType === "async-result") return <AsyncResultCard inProcess={inProcess} message={message} />;
	if (message.customType === "launch-completion")
		return <LaunchCompletionCard inProcess={inProcess} message={message} />;
	return null;
}

/** Body text capped at `lines` with a "+N more lines" / "Show less" toggle. */
function CollapsibleText({ text, lines, className }: { text: string; lines: number; className?: string }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const { head, omitted } = headLines(text, lines);
	return (
		<div>
			<pre
				className={cx(
					"font-mono text-omp-sm leading-[1.55] break-words whitespace-pre-wrap text-[var(--sc-tool-output)]",
					!open && "max-h-60 overflow-hidden",
					open && "max-h-80 overflow-auto",
					className,
				)}
			>
				{open ? text : head}
			</pre>
			{omitted > 0 && (
				<LinkButton
					aria-expanded={open}
					className="mt-0.5 block text-omp-xs font-medium"
					onClick={() => setOpen(v => !v)}
					tone="muted"
				>
					{open ? t("chat.custom.showLess") : t("chat.custom.moreLines", { count: omitted })}
				</LinkButton>
			)}
		</div>
	);
}

function CompletionRows({ children, inProcess }: { children: ReactNode; inProcess: boolean }) {
	return (
		<div
			className={
				inProcess ? "py-0.5" : "omp-custom-turn omp-fade-up ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-2"
			}
		>
			<div className={cx("space-y-0.5", !inProcess && "omp-transcript-content")}>{children}</div>
		</div>
	);
}

function CompletionRow({
	cut,
	failed,
	label,
	meta,
	output,
}: {
	/** A restart ended it: neutral, never the failed mark. */
	cut?: boolean;
	failed?: boolean;
	label: string;
	meta?: string;
	output?: string;
}) {
	const [open, setOpen] = useState(false);
	const Icon = cut ? CirclePause : failed === undefined ? Zap : failed ? XCircle : CheckCircle2;
	const content = (
		<>
			<Icon
				aria-hidden="true"
				className={[
					"size-(--sc-icon-sm)",
					cx(
						"shrink-0",
						cut || failed === undefined
							? "text-(--sc-text-muted)"
							: failed
								? "text-[var(--sc-danger)]"
								: "text-[var(--sc-success)]",
					),
				]
					.filter(Boolean)
					.join(" ")}
			/>
			<span className="min-w-0 truncate text-omp-md font-medium text-[var(--sc-text)]">{label}</span>
			{meta && (
				<span className="min-w-0 truncate text-omp-xs text-[var(--sc-text-subtle)] tabular-nums">{meta}</span>
			)}
		</>
	);
	const rowClass = "flex min-h-8 w-full items-center gap-2 rounded-(--sc-radius-md) px-1.5 py-1 text-left";
	if (!output) return <div className={rowClass}>{content}</div>;
	return (
		<div>
			<DisclosureButton
				chevron="end"
				chevronClassName="ms-auto size-(--sc-icon-sm) text-[var(--sc-text-subtle)]"
				className={cx(
					"cursor-pointer transition-colors duration-(--sc-duration-instant) hover:bg-(--sc-hover) active:bg-(--sc-pressed)",
					rowClass,
				)}
				onToggle={() => setOpen(value => !value)}
				open={open}
			>
				{content}
			</DisclosureButton>
			<Collapse open={open}>
				<div className="pb-2 pl-6">
					<CollapsibleText className="mt-0.5" lines={3} text={output} />
				</div>
			</Collapse>
		</div>
	);
}

// ---------------------------------------------------------------------------
// async-result — completed background bash/task job rows
// ---------------------------------------------------------------------------

/**
 * Stock's background job kinds (pi-coding-agent tools/details/wait.ts `JobSnapshot["type"]`), named like the
 * tool that started them.
 */
const JOB_KIND_LABELS: Record<string, string> = {
	bash: "tools.label.bash",
	task: "tools.label.task",
	eval: "tools.label.eval",
};

function AsyncResultCard({ message, inProcess }: { message: AgentMessage; inProcess: boolean }) {
	const t = useT();
	const jobs = asyncResultJobs(message);
	const results = asyncJobResults(resultText(message.content), jobs);
	const cuts = useDeliveryCuts(message);

	// A batch without job rows must not invent one: the delivery text is the
	// only truthful summary left.
	if (jobs.length === 0) {
		return (
			<CompletionRows inProcess={inProcess}>
				<CompletionRow label={resultText(message.content) || t("chat.exec.finished")} />
			</CompletionRows>
		);
	}

	return (
		<CompletionRows inProcess={inProcess}>
			{jobs.map((job, index) => {
				const id = job.jobId ?? "unknown";
				const output = job.jobId ? results.get(job.jobId) : undefined;
				// A task job a restart cut reads as that, not as stock's failure with its sub-second duration and warning.
				const cut = cuts.get(cutKey(job));
				const failed = job.status === "failed" && !cut;
				const exitCode = cut ? undefined : exitCodeOf(output);
				// Stock's TUI writes the kind as a "[task]" token; here it reads as the tool's own name.
				const kind = job.type ? JOB_KIND_LABELS[job.type] : undefined;
				const meta = [
					t(cut ? "chat.work.cutByRestart" : failed ? "chat.custom.asyncFailed" : "chat.custom.asyncDone"),
					exitCode !== undefined && exitCode !== 0 ? t("chat.exec.exit", { code: exitCode }) : undefined,
					kind ? t(kind) : undefined,
					job.label && job.label !== id ? id : undefined,
					!cut && job.durationMs != null ? formatDuration(job.durationMs) : undefined,
				]
					.filter(Boolean)
					.join(" · ");
				return (
					<CompletionRow
						cut={cut !== undefined}
						failed={failed}
						key={job.jobId ?? index}
						label={job.label ?? id}
						meta={meta}
						output={cut ? (cut.doing ?? cut.intent) : output}
					/>
				);
			})}
		</CompletionRows>
	);
}

function LaunchCompletionCard({ message, inProcess }: { message: AgentMessage; inProcess: boolean }) {
	const t = useT();
	const daemons = launchCompletionDaemons(message);
	if (daemons.length === 0) {
		return (
			<CompletionRows inProcess={inProcess}>
				<CompletionRow label={resultText(message.content) || t("chat.exec.finished")} />
			</CompletionRows>
		);
	}
	return (
		<CompletionRows inProcess={inProcess}>
			{daemons.map(daemon => {
				const failed = daemon.state === "failed" || (daemon.exitCode !== undefined && daemon.exitCode !== 0);
				const duration =
					daemon.startedAt !== undefined && daemon.exitedAt !== undefined
						? formatDuration(daemon.exitedAt - daemon.startedAt)
						: undefined;
				const meta = [
					daemon.exitCode !== undefined ? t("chat.exec.exit", { code: daemon.exitCode }) : undefined,
					duration,
				]
					.filter(Boolean)
					.join(" · ");
				return <CompletionRow failed={failed} key={daemon.name} label={daemon.name} meta={meta} />;
			})}
		</CompletionRows>
	);
}
