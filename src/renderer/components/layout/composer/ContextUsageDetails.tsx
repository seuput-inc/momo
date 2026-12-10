import { ArrowUpRight, BarChart3, GitFork, Minimize2, RotateCw } from "lucide-react";
import { useEffect, useMemo } from "react";
import type { RpcContextReportResult } from "../../../../shared/rpc-types";
import { buildCurrentCommandMenu } from "../../../lib/command-registry";
import { type ContextTone, type ContextUsageView, promptCacheText } from "../../../lib/context-usage";
import { cx, formatTokens } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { openHandoffDialog } from "../../../stores/fork-handoff";
import { useMessagesStore } from "../../../stores/messages";
import { useModelStore } from "../../../stores/model";
import { useSessionStore } from "../../../stores/session";
import { toastError } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { readUsage } from "../../chat/UsageRow";
import { Button, ProgressBar, SkeletonRows } from "../../common";

interface UsageCategory {
	color: string;
	key: "files" | "messages" | "system" | "tools";
	tokens: number;
}

function approximateTokens(tokens: number): string {
	return tokens > 0 ? `~${formatTokens(tokens)}` : "0";
}

export default function ContextUsageDetails({
	sheet,
	view,
	hasReading,
	tone,
	compactAt,
	report,
	loading,
	error,
	dismiss,
	onRetry,
	onReady,
}: {
	sheet: boolean;
	view: ContextUsageView;
	hasReading: boolean;
	tone: ContextTone;
	compactAt?: number;
	report?: RpcContextReportResult;
	loading: boolean;
	error: boolean;
	dismiss: () => void;
	onRetry: () => void;
	onReady: () => void;
}) {
	const t = useT();
	const { capacityKnown, contextWindow, percent, remainingTokens, usedTokens } = view;
	const { breakdown, promptCache } = report ?? {};
	const capacity = hasReading ? contextWindow : report?.contextWindow;
	// A reading the backend measured (one request's own usage) is said as it is; only an estimate reads "~".
	const measured = breakdown?.anchored === true;
	const reading = !hasReading
		? formatTokens(null)
		: measured
			? formatTokens(usedTokens)
			: approximateTokens(usedTokens);
	const compacting = useSessionStore(state => state.isCompacting);
	const sidecarReady = useSessionStore(state => state.status === "ready");
	const nativeBackend = useModelStore(state => state.nativeBackend);
	const lastRequest = useMessagesStore(
		state =>
			state.liveMessages.findLast(message => message.role === "assistant" && !!message.usage) ??
			state.messages.findLast(message => message.role === "assistant" && !!message.usage),
	);
	const usage = lastRequest && readUsage(lastRequest);
	const promptTokens = usage ? usage.input + usage.cacheRead + usage.cacheWrite : 0;
	useEffect(onReady, [onReady]);
	const categories = useMemo<UsageCategory[]>(() => {
		if (!breakdown) return [];
		return [
			{
				color: "var(--sc-text-subtle)",
				key: "system",
				tokens: breakdown.systemPromptTokens + breakdown.systemContextTokens + breakdown.skillsTokens,
			},
			// Stock's `/context` counts the context files (AGENTS.md, CLAUDE.md, …) as a category of their own.
			{ color: "var(--sc-syntax-string)", key: "files", tokens: breakdown.instructionFilesTokens },
			{ color: "var(--sc-info)", key: "tools", tokens: breakdown.systemToolsTokens },
			{ color: "var(--sc-accent)", key: "messages", tokens: breakdown.messagesTokens },
		].filter(category => category.tokens > 0) as UsageCategory[];
	}, [breakdown]);

	/** One action at a time: the registry's own `/compact` (maintenance guard, hydrate, toasts). */
	const compactNow = async () => {
		const compact = buildCurrentCommandMenu([]).find(item => item.name === "compact");
		if (compact?.affordance.kind !== "action") return;
		dismiss();
		try {
			await compact.affordance.run();
		} catch (cause) {
			toastError({ title: t("contextUsage.compactFailed"), error: cause });
		}
	};

	return (
		<>
			<div className={cx(sheet ? "pb-2" : "border-b border-(--sc-line) bg-(--sc-surface-sidebar) px-4 py-3")}>
				<div className="flex items-baseline justify-between gap-3">
					<span className="flex items-center text-sc-md font-medium text-(--sc-text)">
						{t("contextUsage.title")}{" "}
						{capacityKnown && (
							<strong
								className={cx(
									"ml-1.5 rounded-full px-1.5 py-px font-mono text-sc-xs font-semibold tabular-nums",
									tone === "danger"
										? "bg-(--sc-danger-soft) text-(--sc-danger-on-soft)"
										: tone === "warning"
											? "bg-(--sc-warning-soft) text-(--sc-warning-on-soft)"
											: "bg-(--sc-accent-soft) text-(--sc-accent-on-soft)",
								)}
							>{`${Math.round(percent)}%`}</strong>
						)}
					</span>
					<span className="shrink-0 font-mono text-sc-sm font-semibold tabular-nums" data-context-figure>
						{capacity ? `${reading} / ${formatTokens(capacity)}` : reading}
					</span>
				</div>
				{/* What is left, said once, where touch and the keyboard read it too; the compaction point beside it. */}
				{capacityKnown && (
					<p className="mt-1 text-sc-xs text-(--sc-text-muted) tabular-nums" data-context-left>
						<span data-context-remaining>
							{t("contextUsage.left", { tokens: formatTokens(remainingTokens) })}
						</span>
						{compactAt !== undefined && (
							<>
								{" · "}
								<span data-context-compacts>
									{t("contextUsage.compactsAt", { point: formatTokens(compactAt) })}
								</span>
							</>
						)}
					</p>
				)}
			</div>

			<div className={sheet ? "pt-1" : "px-4 py-3"}>
				{capacityKnown && (
					<ProgressBar
						ariaLabel={t("contextUsage.progress", { percent: Math.round(percent) })}
						ariaValueText={t("contextUsage.left", { tokens: formatTokens(remainingTokens) })}
						segments={
							categories.length > 0
								? categories.map(category => ({
										value: category.tokens,
										label: t(`contextUsage.category.${category.key}`),
										color: category.color,
									}))
								: [{ value: usedTokens, label: t("contextUsage.used"), color: "var(--sc-accent)" }]
						}
						total={contextWindow}
						value={percent / 100}
					/>
				)}

				{!capacityKnown && (
					<div className="rounded-(--sc-radius-md) bg-(--sc-surface-elevated) px-2.5 py-2 text-sc-sm text-(--sc-text-muted)">
						{t(hasReading ? "contextUsage.windowUnknown" : "contextUsage.noReading")}
					</div>
				)}

				{loading && categories.length === 0 ? (
					<SkeletonRows className="py-2" label={t("contextUsage.loading")} widths={[66, 44, 58]} />
				) : error && categories.length === 0 ? (
					<div className="flex flex-col items-start gap-2 py-4">
						<p role="alert" className="text-sc-sm text-(--sc-text-muted)">
							{t("contextUsage.unavailable")}
						</p>
						<Button icon={<RotateCw aria-hidden />} onClick={onRetry} size="sm" variant="secondary">
							{t("common.retry")}
						</Button>
					</div>
				) : categories.length > 0 ? (
					<div className={cx("mt-3", sheet ? "space-y-2" : "space-y-1.5")}>
						{categories.map(category => {
							// A share of the window, held to it like the headline percent: an estimate past the window
							// (a backend that measures nothing) never reads as "107%" beside "100%".
							const share =
								capacityKnown && contextWindow > 0
									? Math.min(100, Math.max(1, Math.round((category.tokens / contextWindow) * 100)))
									: null;
							return (
								<div className="flex items-center gap-2.5" key={category.key}>
									<span
										aria-hidden="true"
										className="size-2 shrink-0 rounded-full"
										style={{ backgroundColor: category.color }}
									/>
									<span className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text-secondary)">
										{t(`contextUsage.category.${category.key}`)}
									</span>
									<span className="shrink-0 font-mono text-sc-sm font-medium text-(--sc-text) tabular-nums">
										{approximateTokens(category.tokens)}
									</span>
									{share !== null && (
										<span className="w-8 shrink-0 text-right font-mono text-sc-xs text-(--sc-text-subtle) tabular-nums">
											{`${share}%`}
										</span>
									)}
								</div>
							);
						})}
					</div>
				) : null}
				{usage && (
					<div className="mt-3 border-t border-(--sc-line) pt-2 text-sc-xs">
						<p className="mb-1 font-medium text-(--sc-text-secondary)">{t("contextUsage.lastRequest")}</p>
						<dl className="grid grid-cols-2 gap-x-3 gap-y-1 tabular-nums">
							{(["input", "output", "cacheRead", "cacheWrite"] as const).map(key => (
								<div key={key} className="flex justify-between gap-1">
									<dt>{t(`stats.requests.detail.${key}`)}</dt>
									<dd>{formatTokens(usage[key])}</dd>
								</div>
							))}
							{promptTokens > 0 && (
								<div className="flex justify-between gap-1">
									<dt>{t("stats.col.cacheHitRate")}</dt>
									<dd>{Math.round((100 * usage.cacheRead) / promptTokens)}%</dd>
								</div>
							)}
						</dl>
					</div>
				)}
				{promptCache && (
					<div
						className="mt-3 flex items-center gap-2 rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-sidebar) px-2.5 py-1.5 text-sc-xs text-(--sc-text-muted) tabular-nums"
						data-prompt-cache={promptCache.state}
					>
						<span
							aria-hidden
							className={cx(
								"size-1.5 shrink-0 rounded-full",
								promptCache.state === "warm" ? "bg-(--sc-success)" : "bg-(--sc-text-subtle)",
							)}
						/>
						<span className="min-w-0 truncate">{promptCacheText(promptCache, Date.now(), t)}</span>
					</div>
				)}
			</div>
			<div
				className={
					sheet
						? "-mx-1 mt-2 flex flex-col gap-0.5 border-t border-(--sc-line) pt-2"
						: "flex flex-wrap gap-1 border-t border-(--sc-line) bg-(--sc-surface-sidebar) px-2 py-2"
				}
				data-context-actions={sheet ? "sheet" : "popover"}
			>
				{!nativeBackend && (
					<>
						<Button
							className={sheet ? "min-h-(--sc-row-action) w-full justify-start" : undefined}
							disabled={compacting || !sidecarReady}
							icon={<Minimize2 aria-hidden className="text-(--sc-text-muted)" />}
							loading={compacting}
							onClick={() => void compactNow()}
							size="sm"
							variant="ghost"
						>
							{t("contextUsage.compact")}
						</Button>
						<Button
							className={sheet ? "min-h-(--sc-row-action) w-full justify-start" : undefined}
							disabled={compacting || !sidecarReady}
							icon={<GitFork aria-hidden className="text-(--sc-text-muted)" />}
							onClick={() => {
								dismiss();
								openHandoffDialog();
							}}
							size="sm"
							variant="ghost"
						>
							{t("contextUsage.handoff")}
						</Button>
					</>
				)}
				<Button
					className={cx("w-full justify-start", sheet && "min-h-(--sc-row-action)")}
					icon={<BarChart3 aria-hidden className="text-(--sc-text-muted)" />}
					onClick={() => {
						dismiss();
						useUiStore.getState().openInsights("stats", "session");
					}}
					size="sm"
					trailingIcon={<ArrowUpRight aria-hidden className="ml-auto text-(--sc-text-subtle)" />}
					variant="ghost"
				>
					{t("contextUsage.fullReport")}
				</Button>
			</div>
		</>
	);
}
