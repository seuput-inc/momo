import { Target } from "lucide-react";
import { cx, formatDuration, formatTokens } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import type { ToolRendererProps } from "../ToolCard";
import { resultBodyText, resultDetails } from "./result";
import { ToolTextPreview } from "./ToolTextPreview";

/**
 * Goal tool: objective, op, and token budget. Live results carry
 * GoalToolDetails ({ op, goal?, remainingTokens?, completionBudgetReport? })
 * where goal = { objective, status, tokenBudget?, tokensUsed, timeUsedSeconds };
 * hydrated history falls back to the content text.
 */

type GoalStatusTone = "accent" | "success" | "warning" | "text-muted";

const STATUS_TONE: Record<string, GoalStatusTone> = {
	active: "accent",
	complete: "success",
	"budget-limited": "warning",
	paused: "text-muted",
	dropped: "text-muted",
};

const STATUS_LABEL_KEY: Record<string, string> = {
	active: "modesPanel.goal.statusValue.active",
	complete: "modesPanel.goal.statusValue.complete",
	"budget-limited": "modesPanel.goal.statusValue.budgetLimited",
	paused: "modesPanel.goal.statusValue.paused",
	dropped: "modesPanel.goal.statusValue.dropped",
};

function describeOp(t: (key: string, params?: Record<string, string | number>) => string, op: unknown): string {
	switch (op) {
		case "create":
			return t("tools.goal.op.set");
		case "complete":
			return t("tools.goal.op.complete");
		case "get":
			return t("tools.goal.op.check");
		case "resume":
			return t("tools.goal.op.resume");
		case "drop":
			return t("tools.goal.op.drop");
		default:
			return typeof op === "string" ? op : "?";
	}
}

export function GoalRenderer({ args, result, isError, isPartial, partialResult }: ToolRendererProps) {
	const t = useT();
	const effective = isPartial ? partialResult : result;
	const details = resultDetails(effective);
	const goal =
		details?.goal != null && typeof details.goal === "object" ? (details.goal as Record<string, unknown>) : null;
	const op = details?.op ?? args.op;
	const status = typeof goal?.status === "string" ? goal.status : "";
	const tone: GoalStatusTone = STATUS_TONE[status] ?? "accent";
	const objective =
		(typeof goal?.objective === "string" && goal.objective.trim()) ||
		(typeof args.objective === "string" && args.objective.trim()) ||
		"";
	const tokensUsed = typeof goal?.tokensUsed === "number" ? goal.tokensUsed : undefined;
	const tokenBudget =
		(typeof goal?.tokenBudget === "number" ? goal.tokenBudget : undefined) ??
		(typeof args.token_budget === "number" ? args.token_budget : undefined);
	const timeUsedSeconds = typeof goal?.timeUsedSeconds === "number" ? goal.timeUsedSeconds : 0;
	const report =
		typeof details?.completionBudgetReport === "string" && details.completionBudgetReport.trim()
			? details.completionBudgetReport
			: "";
	const fallback = resultBodyText(effective).trim();

	if (isError) {
		return (
			<div className="flex flex-col gap-1.5">
				<div className="flex items-center gap-1.5 text-omp-sm">
					<Target className="size-(--sc-icon-sm) shrink-0 text-[var(--sc-danger)]" />
					<span className="font-semibold text-[var(--sc-text)]">{t("tools.goal.title")}</span>
					<span className="text-[var(--sc-text-muted)]">{describeOp(t, op)}</span>
				</div>
				<ToolTextPreview text={fallback || t("tools.goal.failed")} isError />
			</div>
		);
	}

	return (
		<div className="flex flex-col gap-1.5">
			<div className="flex items-center gap-1.5 text-omp-sm">
				<Target className="size-(--sc-icon-sm) shrink-0" style={{ color: `var(--sc-${tone})` }} />
				<span className="font-semibold text-[var(--sc-text)]">{t("tools.goal.title")}</span>
				<span className="text-[var(--sc-text-muted)]">{describeOp(t, op)}</span>
				<span className="flex-1" />
				{status && (
					<span
						className={cx(
							"shrink-0 rounded px-1 py-px text-omp-xxs font-semibold",
							tone === "text-muted"
								? "bg-[var(--sc-selected)] text-[var(--sc-text-muted)]" // surface-ok: tiny status pill
								: tone === "accent"
									? "bg-[var(--sc-accent)]/15 text-[var(--sc-accent)]"
									: tone === "success"
										? "bg-[var(--sc-success)]/15 text-[var(--sc-success)]"
										: "bg-[var(--sc-warning)]/15 text-[var(--sc-warning)]",
						)}
					>
						{STATUS_LABEL_KEY[status] ? t(STATUS_LABEL_KEY[status]) : status}
					</span>
				)}
				{!status && !goal && details != null && (
					<span className="shrink-0 text-omp-xs text-[var(--sc-text-subtle)]">{t("tools.goal.noActive")}</span>
				)}
			</div>
			{objective && (
				<div className="text-omp-sm italic leading-[1.45] text-[var(--sc-text-muted)]">“{objective}”</div>
			)}
			{(tokensUsed != null || tokenBudget != null || timeUsedSeconds > 0) && (
				<div className="text-omp-xs tabular-nums text-[var(--sc-text-subtle)]">
					{tokensUsed != null && tokenBudget != null
						? t("tools.goal.tokensOf", {
								used: formatTokens(tokensUsed),
								budget: formatTokens(tokenBudget),
								left: formatTokens(Math.max(0, tokenBudget - tokensUsed)),
							})
						: tokensUsed != null
							? t("tools.goal.tokensOnly", { count: formatTokens(tokensUsed) })
							: tokenBudget != null
								? t("tools.goal.budgetOnly", { count: formatTokens(tokenBudget) })
								: ""}
					{timeUsedSeconds > 0 &&
						t("tools.goal.elapsedSuffix", { duration: formatDuration(timeUsedSeconds * 1000) })}
				</div>
			)}
			{report && (
				<pre className="max-h-40 overflow-auto whitespace-pre-wrap rounded bg-[var(--sc-surface-elevated)] px-2 py-1.5 font-mono text-omp-sm leading-[1.45] text-[var(--sc-text-muted)]">
					{report}
				</pre>
			)}
			{!objective && !report && goal == null && fallback && (
				<pre className="max-h-40 overflow-auto whitespace-pre-wrap rounded bg-[var(--sc-surface-elevated)] px-2 py-1.5 font-mono text-omp-sm leading-[1.45] text-[var(--sc-tool-output)]">
					{fallback}
				</pre>
			)}
		</div>
	);
}
