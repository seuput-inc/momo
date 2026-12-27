import { ArrowUpRight, BarChart3, GitFork, Minimize2, RotateCw } from "lucide-react";
import { type ReactNode, useEffect, useMemo } from "react";
import type { RpcContextReportResult } from "../../../../shared/rpc-types";
import { buildCurrentCommandMenu } from "../../../lib/command-registry";
import { type ContextUsageView, formatWindow, promptCacheText } from "../../../lib/context-usage";
import { cx, formatTokens } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useIsBotTab } from "../../../stores/bots";
import { openHandoffDialog } from "../../../stores/fork-handoff";
import { useMessagesStore } from "../../../stores/messages";
import { useModelStore } from "../../../stores/model";
import { useSessionStore } from "../../../stores/session";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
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
	ring,
	compactAt,
	report,
	measured,
	loading,
	error,
	dismiss,
	onRetry,
	onReady,
}: {
	sheet: boolean;
	view: ContextUsageView;
	hasReading: boolean;
	ring: ReactNode;
	compactAt?: number;
	report?: RpcContextReportResult;
	measured: boolean;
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
	const reading = !hasReading
		? formatTokens(null)
		: measured
			? formatTokens(usedTokens)
			: approximateTokens(usedTokens);
	const compacting = useSessionStore(state => state.isCompacting);
	const canCompact = useSessionStore(state => state.canCompact);
	const sidecarReady = useSessionStore(state => state.status === "ready");
	const nativeBackend = useModelStore(state => state.nativeBackend);
	const botChat = useIsBotTab(useRuntimeTabId());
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
			<div
				className={cx(
					"grid grid-cols-[auto_1fr_auto] items-center gap-x-3 tabular-nums",
					sheet ? "pb-2" : "px-4 pt-4",
				)}
			>
				<span className="col-start-2 row-start-1 text-sc-md font-semibold">{t("contextUsage.title")} </span>
				{capacityKnown && (
					<strong
						data-context-meter
						className="relative col-start-1 row-span-2 row-start-1 grid size-12 place-items-center text-sc-xs font-semibold"
					>
						{ring}
						{`${Math.round(percent)}%`}
					</strong>
				)}
				<span className="col-start-3 row-start-1 text-right text-sc-md font-semibold" data-context-figure>
					{capacity ? `${reading} / ${formatWindow(capacity)}` : reading}
				</span>
				{/* What is left, said once, where touch and the keyboard read it too; the compaction point beside it. */}
				{capacityKnown && (
					<p className="col-span-2 col-start-2 row-start-2 text-sc-xs text-(--sc-text-muted)" data-context-left>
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
					<div className="mt-2 divide-y divide-(--sc-line) tabular-nums">
						{categories.map(category => {
							// A share of the window, held to it like the headline percent: an estimate past the window
							// (a backend that measures nothing) never reads as "107%" beside "100%".
							const share =
								capacityKnown && contextWindow > 0
									? Math.min(100, (category.tokens / contextWindow) * 100)
									: null;
							return (
								<div
									className="flex min-h-(--sc-control-sm) items-center gap-2.5"
									data-context-category={category.key}
									key={category.key}
								>
									<span
										aria-hidden="true"
										className="size-2 shrink-0 rounded-full"
										style={{ backgroundColor: category.color }}
									/>
									<span className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text-secondary)">
										{t(`contextUsage.category.${category.key}`)}
									</span>
									<span className="shrink-0 text-sc-sm font-medium text-(--sc-text)">
										{approximateTokens(category.tokens)}
									</span>
									{share !== null && (
										<span className="w-[5ch] shrink-0 text-right text-sc-xs text-(--sc-text-muted)">
											{share < 1 ? "<1%" : `${Math.round(share)}%`}
										</span>
									)}
								</div>
							);
						})}
					</div>
				) : null}
				{usage && (
					<div className="mt-2 border-t border-(--sc-line) pt-2 text-sc-xs">
						{/* Every call of a turn resends the conversation, so a turn's sum passes what the window holds. */}
						<p className="mb-1 font-medium text-(--sc-text-secondary)">
							{t(usage.aggregate ? "contextUsage.lastTurn" : "contextUsage.lastRequest")}
						</p>
						<dl className="grid grid-cols-2 gap-x-3 gap-y-1 tabular-nums">
							{(["input", "output", "cacheRead", "cacheWrite"] as const).map(key => (
								<div key={key} className="flex flex-wrap justify-between gap-x-1 text-(--sc-text-muted)">
									<dt>{t(`stats.requests.detail.${key}`)}</dt>
									<dd className="font-medium text-(--sc-text)">{formatTokens(usage[key])}</dd>
								</div>
							))}
							{promptTokens > 0 && (
								<div className="flex flex-wrap justify-between gap-x-1 text-(--sc-text-muted)">
									<dt>{t("stats.col.cacheHitRate")}</dt>
									<dd className="font-medium text-(--sc-text)">
										{Math.round((100 * usage.cacheRead) / promptTokens)}%
									</dd>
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
				{canCompact && (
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
				)}
				{!nativeBackend && !botChat && (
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
				)}
				<Button
					className={cx("w-full justify-start", sheet && "min-h-(--sc-row-action)")}
					icon={<BarChart3 aria-hidden className="text-(--sc-text-muted)" />}
					onClick={() => {
						dismiss();
						useUiStore.getState().openSessionInfo();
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
