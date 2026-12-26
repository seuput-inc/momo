/**
 * Shared building blocks for the Insights › Stats (all sessions) sections:
 * range ids, a frame with loading/error/empty states, metric cards, a data
 * table, a chart container, and section headings.
 */

import { type ReactNode, useMemo } from "react";
import { baseChartOptions, chartColors, withAlpha } from "../../lib/chart";
import { inlineFailure } from "../../lib/error-detail";
import { cx, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { AsyncSection, Card, SectionLabel, SettingInfo } from "../common";
import { ChartCanvas, type ChartCanvasProps } from "../common/ChartCanvas";
import { ModelLabel } from "../settings/ModelLabel";
import { compactModelLabels } from "../settings/providers/provider-marks";

export const STATS_RANGES = ["1h", "24h", "7d", "30d", "90d", "all"] as const;
export type StatsRange = (typeof STATS_RANGES)[number];

/** Stock pi-ai `StopReason` ids with a label of their own. */
const STOP_REASON_KEY: Record<string, string> = {
	stop: "stats.stopReason.stop",
	length: "stats.stopReason.length",
	toolUse: "stats.stopReason.toolUse",
	error: "stats.stopReason.error",
	aborted: "stats.stopReason.aborted",
};

/** A request's stop reason in words; an id a newer omp adds shows as is. */
export function stopReasonLabel(
	t: (key: string) => string,
	row: { stopReason: string; errorMessage: string | null },
): string {
	const reason = row.stopReason || (row.errorMessage ? "error" : "stop");
	return Object.hasOwn(STOP_REASON_KEY, reason) ? t(STOP_REASON_KEY[reason]) : reason;
}

type Translate = ReturnType<typeof useT>;

/** One stats read as `useStats` returns it: what a section's frame shows its states from. */
export interface StatsQuery {
	data: unknown;
	isLoading: boolean;
	error: string | null;
	/** `error` is main's localized sentence for a stats server that isn't answering. */
	serverDown: boolean;
	refetch: () => void;
}

export function RouteFrame({ query, empty, children }: { query: StatsQuery; empty?: boolean; children: ReactNode }) {
	const t = useT();
	const { data, isLoading: loading, error, serverDown, refetch: onRetry } = query;
	return (
		<AsyncSection
			empty={empty}
			emptyLabel={t("stats.emptyRange")}
			error={error}
			errorTitle={serverDown ? t("stats.serverDown") : inlineFailure(error, t("stats.unavailable")).message}
			errorDescription={
				serverDown && error ? <span className="text-sc-sm text-(--sc-text-muted)">{error}</span> : undefined
			}
			hasData={data !== null}
			loading={loading}
			loadingLabel={t("stats.loading")}
			onRetry={onRetry}
			retryLabel={t("common.retry")}
			staleLabel={t("stats.stale")}
		>
			{children}
		</AsyncSection>
	);
}

const TONE_CLASS = {
	default: "text-(--sc-text)",
	accent: "text-(--sc-accent)",
	success: "text-(--sc-success)",
	warning: "text-(--sc-warning)",
	error: "text-(--sc-danger)",
} as const;

/** "0", "$0", "0%", "—": a figure with nothing in it yet reads quieter than a real one. */
const EMPTY_FIGURE = /^(?:—|\$?0(?:\.0+)?%?)$/;

export function MetricCard({
	label,
	value,
	sub,
	tone = "default",
}: {
	label: string;
	value: string;
	sub?: string;
	tone?: keyof typeof TONE_CLASS;
}) {
	const empty = EMPTY_FIGURE.test(value);
	return (
		<Card className="omp-metric-card flex min-w-0 flex-col gap-1 px-4 py-3" padding="none">
			<div className="truncate text-sc-xs text-(--sc-text-muted)" title={label}>
				{label}
			</div>
			<div
				className={cx(
					"truncate text-sc-2xl font-semibold tracking-(--sc-tracking-tight) tabular-nums",
					empty ? "text-(--sc-text-subtle)" : TONE_CLASS[tone],
				)}
				data-metric-value
				title={value}
			>
				{value}
			</div>
			{/* The detail wraps: a clipped "You 0 · Assist…" hides the figure it explains. */}
			{sub && <div className="text-sc-xs break-words text-(--sc-text-muted)">{sub}</div>}
		</Card>
	);
}

/**
 * Grid for MetricCards: as many ≥9rem columns as the page's own width holds (not the window's). Cards of a row share
 * its height; each row is as tall as its own tallest card, so a row of figures with no detail line stays short instead
 * of borrowing another row's blank line. Where only two columns fit, an odd last card takes the whole row instead of
 * leaving an empty cell.
 */
export function MetricGrid({ children }: { children: ReactNode }) {
	return (
		<div className="omp-metric-grid @container grid grid-cols-[repeat(auto-fill,minmax(9rem,1fr))] gap-3 [&>:last-child:nth-child(odd)]:@max-md:col-span-full">
			{children}
		</div>
	);
}

export interface StatColumn<T> {
	key: string;
	label: string;
	align?: "left" | "right";
	/** What the column's figure means (a formula), behind an (i) glyph beside its header. */
	info?: string;
	render: (row: T) => ReactNode;
}

export function StatTable<T>({
	columns,
	rows,
	keyFor,
	onRowClick,
}: {
	columns: StatColumn<T>[];
	rows: T[];
	keyFor: (row: T) => string;
	/** Makes rows clickable (e.g. opening a detail sheet). */
	onRowClick?: (row: T) => void;
}) {
	return (
		<Card className="overflow-x-auto" padding="none">
			<table className="w-full border-collapse text-sc-sm text-(--sc-text-secondary)">
				<thead>
					<tr className="border-b border-(--sc-line)">
						{columns.map(column => (
							<th
								className={cx(
									"px-3 py-2 text-sc-xs font-medium whitespace-nowrap text-(--sc-text-muted)",
									column.align === "right" ? "text-right" : "text-left",
								)}
								key={column.key}
								scope="col"
							>
								{column.info ? (
									<span className="inline-flex items-center gap-1">
										{column.label}
										<SettingInfo text={column.info} />
									</span>
								) : (
									column.label
								)}
							</th>
						))}
					</tr>
				</thead>
				<tbody>
					{rows.map(row => (
						<tr
							className={cx(
								"border-b border-(--sc-line) last:border-b-0",
								onRowClick &&
									"cursor-pointer hover:bg-(--sc-hover) focus-visible:bg-(--sc-selected) active:bg-(--sc-pressed)",
							)}
							key={keyFor(row)}
							onClick={onRowClick ? () => onRowClick(row) : undefined}
							tabIndex={onRowClick ? 0 : undefined}
							onKeyDown={
								onRowClick
									? event => {
											if (isImeKeyEvent(event)) return;
											if (event.key === "Enter" || event.key === " ") {
												event.preventDefault();
												onRowClick(row);
											}
										}
									: undefined
							}
						>
							{columns.map(column => (
								<td
									className={cx(
										"px-3 py-2 align-top stats-table-cell",
										column.align === "right" && "text-right whitespace-nowrap tabular-nums",
									)}
									key={column.key}
								>
									{column.render(row)}
								</td>
							))}
						</tr>
					))}
				</tbody>
			</table>
		</Card>
	);
}

/** A section heading of a stats page. */
export function StatsTitle({ children }: { children: ReactNode }) {
	return (
		<SectionLabel className="mt-8 mb-3 first:mt-0" size="title">
			{children}
		</SectionLabel>
	);
}

/** Bordered chart container under its heading; `height` is the canvas height in px (charts need a fixed box). */
export function ChartBox({ height = 260, ...chart }: ChartCanvasProps & { height?: number }) {
	return (
		<>
			<StatsTitle>{chart.title}</StatsTitle>
			<Card padding="lg">
				<div className="relative w-full" style={{ height }}>
					<ChartCanvas {...chart} />
				</div>
			</Card>
		</>
	);
}

/** The line style every stats series draws with. */
export const SERIES_LINE = { tension: 0.3, pointRadius: 0, borderWidth: 1.5 } as const;

/** A one-series bar chart of ranked rows, each bar in its own series color. */
export function rankedBars<T>(label: string, rows: T[], name: (row: T) => string, value: (row: T) => number) {
	const colors = chartColors();
	return {
		labels: rows.map(name),
		datasets: [
			{
				label,
				data: rows.map(value),
				backgroundColor: rows.map((_, index) => withAlpha(colors[index % colors.length], 0.6)),
				borderColor: rows.map((_, index) => colors[index % colors.length]),
				borderWidth: 1,
			},
		],
	};
}

/** The base chart options with the y axis's ticks written by `format`, both axes stacked when `stacked`. */
export function yTickOptions(format: (value: number) => string, stacked = false) {
	const base = baseChartOptions();
	const stack = stacked ? { stacked } : {};
	return {
		...base,
		scales: {
			x: { ...base.scales.x, ...stack },
			y: {
				...base.scales.y,
				...stack,
				ticks: { ...base.scales.y.ticks, callback: (value: number | string) => format(Number(value)) },
			},
		},
	};
}

/** Input, output and cache tokens of a stats row together. */
export function totalTokens(row: {
	totalInputTokens: number;
	totalOutputTokens: number;
	totalCacheReadTokens: number;
	totalCacheWriteTokens: number;
}): number {
	return row.totalInputTokens + row.totalOutputTokens + row.totalCacheReadTokens + row.totalCacheWriteTokens;
}

/** A stats time as the tables show it: month, day and time of day (with seconds when `seconds`). */
export function statTime(timestamp: number, seconds = false): string {
	return new Date(timestamp).toLocaleString(uiLocale(), {
		month: "short",
		day: "numeric",
		hour: "2-digit",
		minute: "2-digit",
		...(seconds ? { second: "2-digit" as const } : {}),
	});
}

/** The When column: a row's time, muted. */
export function whenColumn<T extends { timestamp: number }>(t: Translate, seconds = false): StatColumn<T> {
	return {
		key: "time",
		label: t("stats.col.when"),
		render: row => (
			<span className="whitespace-nowrap text-(--sc-text-muted)">{statTime(row.timestamp, seconds)}</span>
		),
	};
}

type ModelRow = { provider: string; model: string };

/** The rows' models' compact labels, keyed `provider/model`. */
export function useModelLabels(rows: readonly ModelRow[] | undefined) {
	return useMemo(
		() => compactModelLabels((rows ?? []).map(row => ({ provider: row.provider, id: row.model }))),
		[rows],
	);
}

/** The Model column: a row's model by its compact label, its provider under it. */
export function modelColumn<T extends ModelRow>(
	t: Translate,
	labels: ReturnType<typeof useModelLabels>,
	strong = false,
): StatColumn<T> {
	return {
		key: "model",
		label: t("stats.col.model"),
		render: row => (
			<span title={`${row.provider}/${row.model}`}>
				<ModelLabel
					className={cx(strong && "font-medium", "whitespace-nowrap text-(--sc-text)")}
					provider={row.provider}
					label={labels.get(`${row.provider}/${row.model}`) ?? { name: row.model }}
				/>
				<span className="block text-sc-2xs text-(--sc-text-subtle)">{row.provider}</span>
			</span>
		),
	};
}

/** The tokens-per-second column. */
export function speedColumn<T extends { avgTokensPerSecond: number | null }>(t: Translate): StatColumn<T> {
	return {
		key: "speed",
		label: t("stats.col.tps"),
		align: "right",
		render: row => (row.avgTokensPerSecond !== null ? Math.round(row.avgTokensPerSecond) : "—"),
	};
}
