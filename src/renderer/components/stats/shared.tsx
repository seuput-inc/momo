/**
 * Shared building blocks for the Insights › Stats (all sessions) sections:
 * range ids, a frame with loading/error/empty states, the figure strip, and
 * the panels a section is made of (chart, share list, table).
 */

import { BarChart3 } from "lucide-react";
import { Children, type CSSProperties, createContext, type ReactNode, useContext, useMemo } from "react";
import { baseChartOptions } from "../../lib/chart";
import { inlineFailure } from "../../lib/error-detail";
import { cx, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { AsyncSection, Button, Card, EmptyState, ProgressBar, SectionLabel, SettingInfo } from "../common";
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

/** The ten sections of the stats page, in the order of its tabs. */
export type StatsSection =
	| "overview"
	| "models"
	| "providers"
	| "tools"
	| "costs"
	| "errors"
	| "frustration"
	| "gain"
	| "projects"
	| "requests";

/** What a section can ask of the page around it: another section, or the widest range when this one is empty. */
export const StatsPageContext = createContext<{ open?: (section: StatsSection) => void; widen?: () => void }>({});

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
	const { widen } = useContext(StatsPageContext);
	const { data, isLoading: loading, error, serverDown, refetch: onRetry } = query;
	if (empty && data !== null && !error) {
		return (
			<EmptyState
				actions={
					widen && (
						<Button onClick={widen} size="sm" variant="secondary">
							{t("stats.showAllTime")}
						</Button>
					)
				}
				className="min-h-64"
				icon={<BarChart3 />}
				size="sm"
				title={t("stats.emptyRange")}
			/>
		);
	}
	return (
		<AsyncSection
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
			<div className="flex min-w-0 flex-col gap-3">{children}</div>
		</AsyncSection>
	);
}

const TONE_CLASS = {
	default: "text-(--sc-text)",
	warning: "text-(--sc-warning)",
	error: "text-(--sc-danger)",
} as const;

/** "0", "$0", "0%", "—": a figure with nothing in it yet reads quieter than a real one. */
const EMPTY_FIGURE = /^(?:—|\$?0(?:\.0+)?%?)$/;

/** One figure of a `MetricGrid` strip. Only a figure in trouble wears a colour. */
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
		// Each cell draws its right and bottom hairline; the strip's frame clips the outer ones.
		<div className="omp-metric-card -mr-px -mb-px flex min-w-0 flex-col gap-0.5 border-r border-b border-(--sc-line) px-3 py-2">
			<div className="truncate text-sc-xs text-(--sc-text-muted)" title={label}>
				{label}
			</div>
			{/* The detail follows the figure and wraps under it: a clipped "You 0 · Assist…" hides what it explains. */}
			<div className="flex min-w-0 flex-wrap items-baseline gap-x-2">
				<span
					className={cx(
						"max-w-full truncate text-sc-xl font-semibold tracking-(--sc-tracking-tight) tabular-nums",
						empty ? "text-(--sc-text-subtle)" : TONE_CLASS[tone],
					)}
					data-metric-value
					title={value}
				>
					{value}
				</span>
				{sub && <span className="min-w-0 text-sc-xs break-words text-(--sc-text-muted)">{sub}</span>}
			</div>
		</div>
	);
}

/** Cells left over in the last row of `count` figures laid `columns` a row: the last figure takes them too. */
const lastSpan = (count: number, columns: number) => columns - ((count - 1) % columns);

/**
 * The figures of a section as one framed strip, split by hairlines instead of a box each. The strip's own width (not
 * the window's) decides the rows: two figures a row where it is narrow, even rows in between, one row where they all
 * fit. No row ends in an empty cell.
 */
export function MetricGrid({ children }: { children: ReactNode }) {
	const count = Children.toArray(children).length;
	const middle = count > 3 ? Math.ceil(count / 2) : count;
	const wide = count > 6 ? middle : count;
	return (
		<Card className="@container min-w-0 overflow-hidden" padding="none" radius="lg">
			<div
				className={cx(
					"omp-metric-grid grid grid-cols-[repeat(var(--cols),minmax(0,1fr))] [&>:last-child]:[grid-column:span_var(--last)]",
					"[--cols:2] [--last:var(--last-narrow)] @md:[--cols:var(--middle)] @md:[--last:var(--last-middle)]",
					count > 4
						? "@4xl:[--cols:var(--wide)] @4xl:[--last:var(--last-wide)]"
						: "@xl:[--cols:var(--wide)] @xl:[--last:var(--last-wide)]",
				)}
				style={
					{
						"--middle": middle,
						"--wide": wide,
						"--last-narrow": lastSpan(count, 2),
						"--last-middle": lastSpan(count, middle || 1),
						"--last-wide": lastSpan(count, wide || 1),
					} as CSSProperties
				}
			>
				{children}
			</div>
		</Card>
	);
}

/** One framed block of a section: its title (and at most one control) in the frame, then its chart, list or table. */
export function Panel({
	title,
	count,
	action,
	className,
	children,
}: {
	title: string;
	count?: string;
	action?: ReactNode;
	className?: string;
	children: ReactNode;
}) {
	return (
		<Card as="section" className={cx("min-w-0 overflow-hidden", className)} padding="none" radius="lg">
			<header className="flex min-h-10 flex-wrap items-center justify-between gap-x-3 px-3 py-1">
				<SectionLabel size="title">
					{title}
					{count !== undefined && (
						<span className="ml-1.5 font-normal tabular-nums text-(--sc-text-muted)">{count}</span>
					)}
				</SectionLabel>
				{action}
			</header>
			{children}
		</Card>
	);
}

/** Panels side by side, each at least `22rem` wide; they stack where the page is narrower. */
export function PanelRow({ children }: { children: ReactNode }) {
	return <div className="grid min-w-0 grid-cols-[repeat(auto-fit,minmax(min(22rem,100%),1fr))] gap-3">{children}</div>;
}

/** A chart's panel; `height` is the canvas height in px (charts need a fixed box). */
export function ChartPanel({
	height = 200,
	action,
	className,
	...chart
}: ChartCanvasProps & { height?: number; action?: ReactNode; className?: string }) {
	return (
		<Panel action={action} className={className} title={chart.title}>
			<div className="px-3 pb-3">
				<div className="relative w-full" style={{ height }}>
					<ChartCanvas {...chart} />
				</div>
			</div>
		</Panel>
	);
}

export interface ShareRow {
	key: string;
	/** What the row is, in words: the bar's name and the row's tooltip. */
	name: string;
	/** How the name is drawn, when not as plain text. */
	label?: ReactNode;
	value: number;
	/** The value as shown. */
	text: string;
	/** The colour the same thing wears in the chart beside the list; the accent otherwise. */
	color?: string;
}

/** The whole a list's rows are shares of. */
export function sumOf(rows: readonly ShareRow[]): number {
	return rows.reduce((sum, row) => sum + row.value, 0);
}

/** Ranked rows with each one's share of `total` as a bar: which of them the whole is made of. */
export function ShareList({ rows, total }: { rows: ShareRow[]; total: number }) {
	return (
		<ul className="px-3 pb-2">
			{rows.map(row => {
				const share = total > 0 ? row.value / total : 0;
				const percent = share > 0 && share < 0.01 ? "<1%" : `${Math.round(share * 100)}%`;
				return (
					<li className="flex h-7 items-center gap-2 text-sc-sm" data-share-row key={row.key}>
						<span className="w-2/5 min-w-0 truncate text-(--sc-text)" title={row.name}>
							{row.label ?? row.name}
						</span>
						<ProgressBar
							ariaLabel={row.name}
							className="min-w-0 flex-1"
							color={row.color ?? "var(--sc-accent)"}
							value={share}
							valueText=""
						/>
						<span className="w-14 shrink-0 text-right tabular-nums text-(--sc-text)">{row.text}</span>
						<span className="w-9 shrink-0 text-right text-sc-xs tabular-nums text-(--sc-text-muted)">
							{percent}
						</span>
					</li>
				);
			})}
		</ul>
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

/** A panel's table: hairlines between rows, scrolling sideways inside the panel when its columns do not fit. */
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
		<div className="overflow-x-auto border-t border-(--sc-line)">
			<table className="w-full border-collapse text-sc-sm text-(--sc-text-secondary)">
				<thead>
					<tr className="border-b border-(--sc-line)">
						{columns.map(column => (
							<th
								className={cx(
									"px-3 py-1.5 text-sc-xs font-medium whitespace-nowrap text-(--sc-text-muted)",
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
										"px-3 py-1.5 align-top",
										// A row a finger can press is taller on touch (mobile.css).
										onRowClick && "stats-table-cell",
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
		</div>
	);
}

/** The line style every stats series draws with. */
export const SERIES_LINE = { tension: 0.3, pointRadius: 0, borderWidth: 1.5 } as const;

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
			<span
				className="flex flex-col whitespace-nowrap sm:flex-row sm:items-center sm:gap-1.5"
				title={`${row.provider}/${row.model}`}
			>
				<ModelLabel
					className={cx(strong && "font-medium", "whitespace-nowrap text-(--sc-text)")}
					provider={row.provider}
					label={labels.get(`${row.provider}/${row.model}`) ?? { name: row.model }}
				/>
				<span className="text-sc-2xs text-(--sc-text-subtle)">{row.provider}</span>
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
