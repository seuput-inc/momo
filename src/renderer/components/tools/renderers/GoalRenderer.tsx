import { Target } from "lucide-react";
import { cx, formatDuration, formatTokens, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import type { ToolRendererProps } from "../ToolCard";
import { ToolPreBox, ToolTextPreview } from "./ToolTextPreview";
import {
	asNumber,
	asRecord,
	asString,
	asTrimmedString,
	effectiveResult,
	ToolHeader,
	type TranslateFn,
} from "./tool-frame";

/**
 * Goal tool: objective, op, and token budget. Live results carry
 * GoalToolDetails ({ op, goal?, remainingTokens?, completionBudgetReport? });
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

const OP_LABEL_KEY: Record<string, string> = {
	create: "tools.goal.op.set",
	complete: "tools.goal.op.complete",
	get: "tools.goal.op.check",
	resume: "tools.goal.op.resume",
	drop: "tools.goal.op.drop",
};

function describeOp(t: TranslateFn, op: unknown): string {
	const name = asString(op);
	return name && OP_LABEL_KEY[name] ? t(OP_LABEL_KEY[name]) : (name ?? "?");
}

export function GoalRenderer(props: ToolRendererProps) {
	const { args, isError } = props;
	const t = useT();
	const effective = effectiveResult(props);
	const details = resultDetails(effective);
	const goal = asRecord(details?.goal) ?? null;
	const op = details?.op ?? args.op;
	const status = asString(goal?.status) ?? "";
	const tone: GoalStatusTone = STATUS_TONE[status] ?? "accent";
	const objective = asTrimmedString(goal?.objective) ?? asTrimmedString(args.objective) ?? "";
	const tokensUsed = asNumber(goal?.tokensUsed);
	const tokenBudget = asNumber(goal?.tokenBudget) ?? asNumber(args.token_budget);
	const timeUsedSeconds = asNumber(goal?.timeUsedSeconds) ?? 0;
	const report = asTrimmedString(details?.completionBudgetReport)
		? (asString(details?.completionBudgetReport) ?? "")
		: "";
	const fallback = resultText(effective).trim();

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader className="font-sans">
				<Target
					className="size-(--sc-icon-sm) shrink-0"
					style={{ color: isError ? "var(--sc-danger)" : `var(--sc-${tone})` }}
				/>
				<span className="font-semibold text-(--sc-text)">{t("tools.goal.title")}</span>
				<span className="text-(--sc-text-muted)">{describeOp(t, op)}</span>
				{!isError && (
					<>
						<span className="flex-1" />
						{status && (
							<span
								className={cx(
									"shrink-0 rounded px-1 py-px text-omp-xxs font-semibold",
									tone === "text-muted"
										? "bg-(--sc-selected) text-(--sc-text-muted)"
										: tone === "accent"
											? "bg-(--sc-accent)/15 text-(--sc-accent)"
											: tone === "success"
												? "bg-(--sc-success)/15 text-(--sc-success)"
												: "bg-(--sc-warning)/15 text-(--sc-warning)",
								)}
							>
								{STATUS_LABEL_KEY[status] ? t(STATUS_LABEL_KEY[status]) : status}
							</span>
						)}
						{!status && !goal && details != null && (
							<span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">{t("tools.goal.noActive")}</span>
						)}
					</>
				)}
			</ToolHeader>

			{isError ? (
				<ToolTextPreview text={fallback || t("tools.goal.failed")} isError />
			) : (
				<>
					{objective && (
						<div className="text-omp-sm italic leading-[1.45] text-(--sc-text-muted)">“{objective}”</div>
					)}
					{(tokensUsed != null || tokenBudget != null || timeUsedSeconds > 0) && (
						<div className="text-omp-xs tabular-nums text-(--sc-text-subtle)">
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
					{report && <ToolPreBox className="max-h-40 overflow-auto text-(--sc-text-muted)" text={report} />}
					{!objective && !report && goal == null && fallback && (
						<ToolPreBox className="max-h-40 overflow-auto" text={fallback} />
					)}
				</>
			)}
		</div>
	);
}
