/**
 * Momo's display components (a2ui-catalog.json): Badge, Progress, Stat, Table, Code and Callout on the kit and the
 * reply's own styles (docs/design/a2ui.md §2 table). They show; none of them writes to the data model.
 */

import { ArrowDown, ArrowUp, Info, Lightbulb, type LucideIcon, OctagonAlert, TriangleAlert } from "lucide-react";
import { CodeBlock } from "../../../components/chat/CodeBlock";
import { Badge, type BadgeVariant, Card, ProgressBar } from "../../../components/common";
import { cx, uiLocale } from "../../format";
import { useT } from "../../i18n";
import { MarkdownRenderer } from "../../markdown";
import { PREVIEW_SCROLL_CODE } from "../../preview";
import { read, readText, type ViewProps } from "./props";

/** A Table draws at most this many rows (the bridge refuses more literal rows; a bound array is cut here). */
const TABLE_MAX_ROWS = 200;

type Tone = "neutral" | "accent" | "success" | "warning" | "danger";

export function tone(value: unknown, fallback: Tone): Tone {
	return value === "neutral" || value === "accent" || value === "success" || value === "warning" || value === "danger"
		? value
		: fallback;
}

// Keep the dense 16px badge above the responsive audit's text floor.
export const BADGE_TEXT = "text-sc-xs! leading-none!";

export const BADGE_VARIANT: Record<Tone, BadgeVariant> = {
	neutral: "default",
	accent: "accent",
	success: "success",
	warning: "warning",
	danger: "error",
};

const TONE_COLOR: Record<Tone, string> = {
	neutral: "var(--sc-text-muted)",
	accent: "var(--sc-accent)",
	success: "var(--sc-success)",
	warning: "var(--sc-warning)",
	danger: "var(--sc-danger)",
};

export function BadgeView({ props }: ViewProps) {
	return (
		<Badge
			className={cx("w-fit tabular-nums", BADGE_TEXT)}
			size="xs"
			truncate
			variant={BADGE_VARIANT[tone(props.tone, "neutral")]}
		>
			{readText(props.label)}
		</Badge>
	);
}

export function ProgressView({ props }: ViewProps) {
	const raw = read(props.value);
	const max = typeof props.max === "number" && Number.isFinite(props.max) && props.max > 0 ? props.max : 100;
	const amount = typeof raw === "number" && Number.isFinite(raw) ? Math.min(max, Math.max(0, raw)) : 0;
	const value = amount / max;
	const label = readText(props.label);
	const percent = `${Math.round(value * 100)}%`;
	const count =
		props.max === undefined ? "" : `${amount.toLocaleString(uiLocale())} / ${max.toLocaleString(uiLocale())}`;
	return (
		<div className="min-w-0 space-y-1 tabular-nums" data-a2ui-progress>
			<div className="flex flex-wrap items-baseline gap-x-1.5 text-sc-xs">
				{label && <span className="min-w-0 flex-1 wrap-anywhere text-(--sc-text-secondary)">{label}</span>}
				{count && <span className="wrap-anywhere text-(--sc-text-muted)">{count}</span>}
				<strong className="min-w-[5ch] text-right font-semibold">{percent}</strong>
			</div>
			<ProgressBar
				ariaLabel={label || percent}
				ariaValueText={count ? `${count} · ${percent}` : percent}
				color={TONE_COLOR[tone(props.tone, "accent")]}
				tone="progress"
				value={value}
				valueText=""
			/>
		</div>
	);
}

const TREND = { width: 64, height: 20, max: 120 };

/** The figure's recent values as one line: the delta and caption say it in words, so it is decoration to a reader. */
function Trend({ values, color }: { values: readonly number[]; color: string }) {
	const low = Math.min(...values);
	const span = Math.max(...values) - low;
	const points = values.map((value, index) => {
		const x = (index / (values.length - 1)) * TREND.width;
		// A flat line sits in the middle; the 1.5 px margin keeps the stroke whole at both edges.
		const y = span ? 1.5 + (1 - (value - low) / span) * (TREND.height - 3) : TREND.height / 2;
		return `${x.toFixed(1)},${y.toFixed(1)}`;
	});
	return (
		<svg
			aria-hidden
			className="ms-auto h-5 w-16 shrink-0 self-center"
			data-a2ui-trend=""
			preserveAspectRatio="none"
			viewBox={`0 0 ${TREND.width} ${TREND.height}`}
		>
			<polyline
				fill="none"
				points={points.join(" ")}
				stroke={color}
				strokeLinecap="round"
				strokeLinejoin="round"
				strokeWidth="1.5"
				vectorEffect="non-scaling-stroke"
			/>
		</svg>
	);
}

export function StatView({ props }: ViewProps) {
	const value = readText(props.value);
	// The catalog supplies a formatted string. Keep the exact text and only separate a trailing unit.
	const parts = /^([+−-]?[0-9][0-9., ]*)([%‰°a-zA-Z가-힣/]+)$/u.exec(value);
	const delta = readText(props.delta);
	const Direction = /^\+\s*\d/.test(delta) ? ArrowUp : /^[-−]\s*\d/.test(delta) ? ArrowDown : null;
	const caption = readText(props.caption);
	const rawTrend = read(props.trend);
	const trend = (Array.isArray(rawTrend) ? rawTrend : [])
		.filter((point): point is number => typeof point === "number" && Number.isFinite(point))
		.slice(-TREND.max);
	return (
		<Card
			className="flex min-w-0 flex-col gap-0.5 px-2 py-1.5 tabular-nums"
			data-a2ui-stat
			padding="none"
			surface="2"
		>
			<span className="truncate text-sc-xs text-(--sc-text-muted)">{readText(props.label)}</span>
			<span className="flex min-w-0 flex-wrap items-baseline gap-x-1.5 gap-y-0.5">
				<span className="min-w-0 text-sc-xl font-semibold wrap-anywhere text-(--sc-text)">
					{parts ? (
						<>
							{parts[1]}
							<span className="ms-0.5 text-sc-sm font-medium text-(--sc-text-secondary)">{parts[2]}</span>
						</>
					) : (
						value
					)}
				</span>
				{delta && (
					<Badge
						className={cx("max-w-full", BADGE_TEXT)}
						size="xs"
						variant={BADGE_VARIANT[tone(props.tone, "neutral")]}
						data-a2ui-delta
					>
						{Direction && <Direction aria-hidden />}
						<span className="truncate" title={delta}>
							{delta}
						</span>
					</Badge>
				)}
				{trend.length > 1 && <Trend color={TONE_COLOR[tone(props.tone, "neutral")]} values={trend} />}
			</span>
			{caption && <span className="truncate text-sc-xs text-(--sc-text-muted)">{caption}</span>}
		</Card>
	);
}

interface Column {
	key: string;
	label: string;
	align: "start" | "center" | "end";
}

const ALIGN_TEXT: Record<Column["align"], string> = { start: "text-start", center: "text-center", end: "text-end" };

function cellText(value: unknown): string {
	return typeof value === "string" || typeof value === "number" || typeof value === "boolean" ? String(value) : "";
}

/**
 * Like a reply's table (markdown.tsx `TableCell`): a cell of a word or two stays on one line and a longer one keeps
 * room to read in a few lines, so a phone's narrow column scrolls the table sideways instead of stacking each word.
 */
function cellWidth(text: string): string {
	return text.length <= 24 ? "whitespace-nowrap" : "min-w-[14em]";
}

export function TableView({ props }: ViewProps) {
	const columns: Column[] = (Array.isArray(props.columns) ? props.columns : []).flatMap(
		(column: Record<string, unknown>) =>
			typeof column?.key === "string"
				? [
						{
							key: column.key,
							label: readText(column.label),
							align: column.align === "center" || column.align === "end" ? column.align : "start",
						},
					]
				: [],
	);
	const rawRows = read(props.rows);
	const rows = (Array.isArray(rawRows) ? rawRows : [])
		.slice(0, TABLE_MAX_ROWS)
		.map(row => (typeof row === "object" && row !== null ? (row as Record<string, unknown>) : {}));
	const cell = props.compact === true ? "px-1.5 py-0.5" : "px-2 py-1";
	return (
		<Card className="min-w-0 overflow-x-auto" padding="none" data-a2ui-table>
			<table className="w-full border-collapse text-sc-sm tabular-nums">
				<thead>
					<tr>
						{columns.map(column => (
							<th
								className={cx(
									"border-b border-(--sc-line) font-semibold whitespace-nowrap text-(--sc-text-secondary)",
									cell,
									ALIGN_TEXT[column.align],
								)}
								key={column.key}
								scope="col"
							>
								{column.label}
							</th>
						))}
					</tr>
				</thead>
				<tbody>
					{rows.map((row, index) => (
						<tr className="border-b border-(--sc-line) last:border-b-0" key={index}>
							{columns.map(column => {
								const text = cellText(row[column.key]);
								const status =
									text.length > 0 && text.length <= 24 && /^(status|state|상태)$/i.test(column.key);
								return (
									<td
										className={cx(
											"align-middle text-(--sc-text)",
											cell,
											cellWidth(text),
											ALIGN_TEXT[column.align],
										)}
										key={column.key}
									>
										{status ? (
											<Badge className={BADGE_TEXT} size="xs">
												{text}
											</Badge>
										) : (
											text
										)}
									</td>
								);
							})}
						</tr>
					))}
				</tbody>
			</table>
		</Card>
	);
}

export function CodeView({ props }: ViewProps) {
	return (
		<CodeBlock
			chrome="reply"
			className="min-w-0"
			code={readText(props.code)}
			guessLanguage={false}
			language={typeof props.language === "string" ? props.language : undefined}
			maxHeightClass={PREVIEW_SCROLL_CODE}
			showCopy={props.copyable !== false}
			showLineNumbers={false}
		/>
	);
}

type CalloutTone = "info" | "tip" | "warning" | "danger";

/** Each kind's colour, glyph and the reply alert's name (markdown.alert.*), which names a note without a title. */
const CALLOUT: Record<CalloutTone, { color: string; Icon: LucideIcon; alert: string }> = {
	info: { color: "info", Icon: Info, alert: "note" },
	tip: { color: "success", Icon: Lightbulb, alert: "tip" },
	warning: { color: "warning", Icon: TriangleAlert, alert: "warning" },
	danger: { color: "danger", Icon: OctagonAlert, alert: "caution" },
};

/** The reply's alert (`> [!TIP]`): the kind's colour on the rule and the heading only; the body reads as prose. */
export function CalloutView({ props }: ViewProps) {
	const t = useT();
	const kind: CalloutTone =
		props.tone === "tip" || props.tone === "warning" || props.tone === "danger" ? props.tone : "info";
	const { color, Icon, alert } = CALLOUT[kind];
	const title = readText(props.title);
	const ink = `var(--sc-${color}-on-soft)`;
	return (
		<div
			aria-label={title || t(`markdown.alert.${alert}`)}
			className="flex min-w-0 items-start gap-1.5 rounded-(--sc-radius-md) border-l-2 px-2 py-1.5"
			data-a2ui-callout={kind}
			role="note"
			style={{ borderColor: `var(--sc-${color})`, backgroundColor: `var(--sc-${color}-soft)`, color: ink }}
		>
			<Icon aria-hidden className="mt-0.5 size-(--sc-icon-md) shrink-0" />
			<div className="min-w-0 flex-1 space-y-0.5 wrap-anywhere">
				{title && <p className="m-0 text-sc-sm font-semibold">{title}</p>}
				<div className="text-sc-sm text-(--sc-text) [&_.markdown-body]:[font:inherit]! [&_.markdown-body>:first-child]:mt-0! [&_.markdown-body>:last-child]:mb-0!">
					<MarkdownRenderer content={readText(props.body)} />
				</div>
			</div>
		</div>
	);
}
