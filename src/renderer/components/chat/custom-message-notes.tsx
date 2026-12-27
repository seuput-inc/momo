/** The transcript's synchronous notes and the summary a work run draws before its card is opened. */
import {
	AlertTriangle,
	ArrowRightLeft,
	ArrowUpRight,
	Brain,
	Check,
	CheckCircle2,
	CirclePause,
	History,
	Lightbulb,
	MessagesSquare,
	ThumbsDown,
	XCircle,
	Zap,
} from "lucide-react";
import { type CSSProperties, useId, useState } from "react";
import { isSilentMailReceipt } from "../../../../resources/gui-bridge/agent-control-contracts";
import {
	type MemoryRecallItem,
	memoryRecallDetails,
	parseRecallText,
} from "../../../../resources/gui-bridge/modes/memory-recall-contracts";
import { asyncJobResults, asyncResultJobs, completionNoticeText } from "../../../shared/async-results";
import type { RestartCut } from "../../../shared/restart-cuts";
import type { AgentMessage } from "../../../shared/rpc-types";
import { cx, resultDetails, resultText, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { rememberedMailOpen, rememberMailOpen } from "../../lib/mail-open";
import { MarkdownRenderer } from "../../lib/markdown";
import { readMailPrefix } from "../../lib/prompt-text";
import { rateRecall, recallRatedKey, useRecallRate } from "../../lib/recall-rated";
import { useMemoryPageStore } from "../../stores/memory-page";
import { useWorkspaceAccess } from "../../stores/session-runtime-context";
import { useUiStore } from "../../stores/ui";
import { pageMayUse } from "../../web/runtime";
import { Badge, type BadgeVariant, Button, Collapse, DisclosureButton, PathText } from "../common";
import { AgentCommunication } from "./AgentCommunication";
import { launchCompletionDaemons } from "./completion-events";
import { agentResultSummary } from "./work/work-view";

export const HEADER_ICON_CLASS = "size-(--sc-icon-sm) shrink-0";

export function str(value: unknown): string | undefined {
	return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

export function advisorVariant(severity: string | undefined): BadgeVariant {
	switch (severity) {
		case "blocker":
			return "error";
		case "concern":
			return "warning";
		default:
			return "muted";
	}
}

export function workNoteLabel(type: string | undefined, t: (key: string) => string): string {
	switch (type) {
		case "advisor":
			return t("chat.custom.advisor");
		case "async-result":
		case "launch-completion":
			return t("chat.workNotes.job");
		case "lsp-late-diagnostic":
			return t("chat.custom.lateDiagnostics");
		case "skill-prompt":
			return t("chat.custom.skill");
		case "handoff":
			return t("chat.custom.handoff");
		default:
			return t("chat.custom.prompt");
	}
}

/** Text visible in an opened prompt. Keep model envelopes and collapsed job output out of the first frame. */
export function customPromptBody(message: AgentMessage): string | undefined {
	const type = message.customType;
	if (type === "skill-prompt" || type === "collab-prompt") return resultText(message.content).trim();
	if (!type?.startsWith("irc:")) return undefined;
	const details = resultDetails(message);
	return str(type === "irc:incoming" ? details?.message : details?.body);
}

const NO_CUTS: ReadonlyMap<string, RestartCut> = new Map();

/** The key a restart-cut job has in `RestartCuts.deliveries`. */
export function cutKey(job: { jobId?: string; agentId?: string }): string {
	return job.jobId ?? job.agentId ?? "";
}

/** The same type marks and metadata are used by standalone cards and the work feed. */
export function workNoteSummary(message: AgentMessage, cuts: ReadonlyMap<string, RestartCut> = NO_CUTS) {
	const details = resultDetails(message);
	const notes = Array.isArray(details?.notes) ? details.notes : [];
	const advisorNotes = notes.filter(
		(note): note is Record<string, unknown> => typeof note === "object" && note !== null,
	);
	const severity = advisorNotes.some(note => note.severity === "blocker")
		? "blocker"
		: advisorNotes.some(note => note.severity === "concern")
			? "concern"
			: str(advisorNotes[0]?.severity);
	const type = message.customType;
	const jobs = asyncResultJobs(message);
	const job = jobs[0];
	const daemons = launchCompletionDaemons(message);
	// A task job a restart cut is no failure: stock's verdict stands only for the jobs it did not cut.
	const cutJob = jobs.find(item => cuts.has(cutKey(item)));
	const cut = cutJob && cuts.get(cutKey(cutJob));
	// A completion's mark states how the job ended: stock's own failed verdict or a non-zero exit.
	const failed =
		jobs.some(item => item.status === "failed" && !cuts.has(cutKey(item))) ||
		daemons.some(item => item.state === "failed" || (item.exitCode !== undefined && item.exitCode !== 0));
	const Icon =
		type === "advisor"
			? Lightbulb
			: type?.startsWith("irc:") || type === "collab-prompt"
				? MessagesSquare
				: type === "async-result" || type === "launch-completion"
					? failed
						? XCircle
						: cut
							? CirclePause
							: CheckCircle2
					: type === "lsp-late-diagnostic"
						? AlertTriangle
						: type === "skill-prompt"
							? Zap
							: ArrowRightLeft;
	const source = type?.startsWith("irc:")
		? (str(type === "irc:autoreply" ? details?.to : details?.from) ?? str(details?.to))
		: type === "advisor"
			? advisorNotes[0]?.advisor === "default"
				? undefined
				: str(advisorNotes[0]?.advisor)
			: (job?.label ??
				job?.jobId ??
				daemons[0]?.name ??
				str(details?.jobId) ??
				str(details?.job) ??
				str(details?.from) ??
				str(details?.name));
	const rawBody = resultText(message);
	let body = str(advisorNotes[0]?.note) ?? str(details?.message) ?? str(details?.body) ?? rawBody;
	if (type === "async-result") {
		const delivered =
			(job?.jobId ? asyncJobResults(rawBody, jobs).get(job.jobId) : undefined) ?? completionNoticeText(rawBody);
		// Stock task/result-summary.ts emits this envelope; only its output is
		// preview text. The renderer cannot import the stock runtime formatter.
		const output = delivered.match(/<output>([\s\S]*?)<\/output>/)?.[1] ?? delivered;
		// A cut one shows what the stop cut it in, never stock's warning.
		body = cut ? (cut.doing ?? cut.intent ?? "") : (agentResultSummary({ output }) ?? completionNoticeText(rawBody));
	} else if (type === "launch-completion") {
		body = completionNoticeText(rawBody);
	}
	return { Icon, source, body, severity, variant: advisorVariant(severity), failed, interrupted: cut !== undefined };
}

/**
 * The idle recap (stock's, shown by bridge `idle-maintenance.ts`): one quiet muted line, not a bordered card, since it
 * only restates where things stand. Never part of a work run.
 */
export function RecapCard({ message }: { message: AgentMessage }) {
	const t = useT();
	const text = resultText(message).trim();
	if (!text) return null;
	return (
		<div className="omp-custom-turn omp-fade-up ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-2">
			<p
				className="omp-transcript-content flex min-w-0 items-start gap-1.5 text-sc-sm text-(--sc-text-muted)"
				data-recap
			>
				<History aria-hidden className={`${HEADER_ICON_CLASS} mt-0.5`} />
				<span className="min-w-0">
					<span className="font-medium">{t("chat.custom.recap")}</span> {text}
				</span>
			</p>
		</div>
	);
}

function RecallRow({
	item,
	excerpt,
	scope,
	timestamp,
}: {
	item: MemoryRecallItem;
	excerpt: string;
	scope: { workspace: string; project: string } | null;
	timestamp: unknown;
}) {
	const t = useT();
	const path = item.path;
	const target = item.scope ?? scope;
	const rateKey = target && path ? recallRatedKey(timestamp, target, path) : "";
	const rate = useRecallRate(rateKey);
	const workspace = useWorkspaceAccess();
	const canRate = pageMayUse("host-admin");
	const when = item.at ? new Date(item.at) : null;
	const date =
		when && !Number.isNaN(when.getTime())
			? when.toLocaleDateString(uiLocale(), { year: "numeric", month: "short", day: "numeric" })
			: null;
	const rateNotHelpful = () => {
		if (!target || !path) return;
		rateRecall(rateKey, () => window.omp.aiMemory.feedback({ ...target, path }, "not_helpful"));
	};
	return (
		<li className="flex min-w-0 flex-col gap-1 py-1.5" data-memory-recall-item={item.kind}>
			<div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5">
				<Badge variant="muted">{t(`chat.custom.memoryRecall.kind.${item.kind}`)}</Badge>
				<span className="min-w-0 font-medium break-words text-(--sc-text-secondary)" data-memory-recall-title>
					{item.title}
				</span>
				{date && <time className="shrink-0 text-sc-xs text-(--sc-text-subtle)">{date}</time>}
			</div>
			{excerpt && (
				<p
					className="min-w-0 text-sc-xs whitespace-pre-wrap break-words text-(--sc-text-muted)"
					data-memory-recall-excerpt
				>
					{excerpt}
				</p>
			)}
			{target && path && workspace && (
				<div className="flex flex-wrap items-center gap-x-2" style={{ "--hit-gap-x": "4px" } as CSSProperties}>
					<Button
						data-memory-recall-open
						icon={<ArrowUpRight aria-hidden />}
						onClick={() => {
							useMemoryPageStore.getState().openPage({ ...target, path });
							useUiStore.getState().openSettings("memory:pages");
						}}
						size="sm"
						variant="ghost"
					>
						{t("chat.custom.memoryRecall.open")}
					</Button>
					{canRate && (
						<Button
							data-memory-recall-rate={rate}
							disabled={rate === "saving" || rate === "done"}
							icon={rate === "done" ? <Check aria-hidden /> : <ThumbsDown aria-hidden />}
							onClick={rateNotHelpful}
							size="sm"
							variant="ghost"
						>
							{t(
								rate === "done"
									? "chat.custom.memoryRecall.rated"
									: rate === "failed"
										? "chat.custom.memoryRecall.rateFailed"
										: "chat.custom.memoryRecall.notHelpful",
							)}
						</Button>
					)}
				</div>
			)}
		</li>
	);
}

/**
 * Memory the bridge handed the model for this prompt (modes/memory-recall.ts, custom type `momo-memory-recall`):
 * one quiet muted line (count and kinds) whose chevron opens one row per note: kind, title, date, the excerpt the
 * model received (parsed from the message content, `parseRecallText`, never copied into `details`), Open in Memory
 * and Not helpful. Starts closed; the toggle is remembered per message (`lib/mail-open.ts`).
 */
export function MemoryRecallNote({ message }: { message: AgentMessage }) {
	const t = useT();
	const bodyId = useId();
	const recall = memoryRecallDetails(resultDetails(message));
	const id = `recall:${message.timestamp ?? ""}:${recall?.items.map(item => item.title).join("|") ?? ""}`;
	const [open, setOpen] = useState(() => rememberedMailOpen(id) ?? false);
	if (!recall) return null;
	const notes = parseRecallText(resultText(message));
	const scope = recall.scope ?? null;
	const kinds = [...new Set(recall.items.map(item => t(`chat.custom.memoryRecall.kind.${item.kind}`)))].join(", ");
	const toggle = () => {
		rememberMailOpen(id, !open);
		setOpen(!open);
	};
	return (
		<div
			className="omp-custom-turn omp-fade-up flex-col ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-1"
			data-memory-recall={recall.items.length}
			data-open={open || undefined}
		>
			<DisclosureButton
				aria-controls={bodyId}
				chevronClassName="size-(--sc-icon-sm) text-(--sc-text-subtle)"
				className="min-h-7 min-w-0 rounded-(--sc-radius-sm) px-1 text-sc-sm text-(--sc-text-muted) transition-colors duration-(--sc-duration-instant) hover:bg-(--sc-hover) hover:text-(--sc-text-secondary)"
				inline
				onToggle={toggle}
				open={open}
			>
				<Brain aria-hidden className={cx(HEADER_ICON_CLASS, "text-[var(--sc-accent)]")} />
				<span className="min-w-0 truncate">
					<span className="font-medium">
						{t(recall.items.length === 1 ? "chat.custom.memoryRecall.one" : "chat.custom.memoryRecall.other", {
							count: recall.items.length,
						})}
					</span>
					{` · ${kinds}`}
				</span>
			</DisclosureButton>
			<Collapse className="flow-root" open={open}>
				<ul
					id={bodyId}
					className="ms-[calc(var(--sc-icon-sm)+0.75rem)] mt-1 flex min-w-0 flex-col divide-y divide-(--sc-line) border-s-2 border-(--sc-line) ps-3 text-sc-sm"
					data-memory-recall-body
				>
					{recall.items.map((item, index) => (
						<RecallRow
							key={`${item.path ?? item.sessionId ?? item.title}:${index}`}
							excerpt={notes[index]?.kind === item.kind ? notes[index].text : ""}
							item={item}
							scope={scope}
							timestamp={message.timestamp}
						/>
					))}
				</ul>
			</Collapse>
		</div>
	);
}

export function MailNote({ message }: { message: AgentMessage }) {
	const t = useT();
	const details = resultDetails(message);
	if (isSilentMailReceipt(details)) return null;
	const savedText = str(details?.text);
	const envelope = savedText && details?.from ? null : readMailPrefix(resultText(message));
	const text = savedText ?? envelope?.body ?? "";
	const kind = str(details?.kind) ?? envelope?.kind ?? "note";
	const from = str(details?.fromTitle) || str(details?.from) || envelope?.from || "";
	const id = str(details?.id) ?? `${str(details?.from) ?? "?"}:${message.timestamp ?? ""}`;
	if (!text) return null;
	const files = Array.isArray(details?.files) ? details.files.filter(item => typeof item === "string") : [];
	const checks = Array.isArray(details?.checks)
		? details.checks.flatMap(item =>
				item && typeof item === "object" && typeof item.command === "string"
					? [{ command: item.command, passed: item.passed === true }]
					: [],
			)
		: [];
	return (
		<AgentCommunication
			id={id}
			kind={kind}
			from={from}
			text={text}
			session={details?.fromBot ? undefined : str(details?.from) || envelope?.session}
			itemNumber={
				typeof details?.itemNumber === "number" &&
				Number.isSafeInteger(details.itemNumber) &&
				details.itemNumber > 0
					? details.itemNumber
					: undefined
			}
		>
			<MarkdownRenderer content={text} />
			{files.length > 0 && (
				<div className="min-w-0">
					<div className="text-sc-xs text-(--sc-text-muted)">{t("chat.custom.mail.files")}</div>
					<ul className="min-w-0 font-mono text-sc-xs">
						{files.map(file => (
							<li key={file} className="flex min-w-0">
								<PathText className="text-inherit" path={file} />
							</li>
						))}
					</ul>
				</div>
			)}
			{checks.length > 0 && (
				<div className="min-w-0">
					<div className="text-sc-xs text-(--sc-text-muted)">{t("chat.custom.mail.checks")}</div>
					<ul className="min-w-0 font-mono text-sc-xs">
						{checks.map(check => (
							<li
								key={check.command}
								className="flex min-w-0 items-center gap-1.5"
								data-check-passed={check.passed}
							>
								{check.passed ? (
									<CheckCircle2 aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-success)" />
								) : (
									<XCircle aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-danger)" />
								)}
								<span className="min-w-0 break-all">{check.command}</span>
								<span className="sr-only">
									{t(check.passed ? "chat.custom.mail.passed" : "chat.custom.mail.failed")}
								</span>
							</li>
						))}
					</ul>
				</div>
			)}
		</AgentCommunication>
	);
}
