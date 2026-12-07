/**
 * Momo's display components (a2ui-catalog.json): Badge, Progress, Stat, Table, Code and Callout on the kit and the
 * reply's own styles (docs/design/a2ui.md §2 table). They show; none of them writes to the data model.
 */

import { Info, Lightbulb, type LucideIcon, OctagonAlert, TriangleAlert } from "lucide-react";
import { CodeBlock } from "../../../components/chat/CodeBlock";
import { Badge, type BadgeVariant, ProgressBar } from "../../../components/common";
import { cx } from "../../format";
import { useT } from "../../i18n";
import { MarkdownRenderer } from "../../markdown";
import { PREVIEW_SCROLL_CODE } from "../../preview";
import { read, readText, type ViewProps } from "./props";

/** A Table draws at most this many rows (the bridge refuses more literal rows; a bound array is cut here). */
const TABLE_MAX_ROWS = 200;

type Tone = "neutral" | "accent" | "success" | "warning" | "danger";

function tone(value: unknown, fallback: Tone): Tone {
	return value === "neutral" || value === "accent" || value === "success" || value === "warning" || value === "danger"
		? value
		: fallback;
}

const BADGE_VARIANT: Record<Tone, BadgeVariant> = {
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

const DELTA_TEXT: Record<Tone, string> = {
	neutral: "text-(--sc-text-muted)",
	accent: "text-(--sc-accent)",
	success: "text-(--sc-success)",
	warning: "text-(--sc-warning)",
	danger: "text-(--sc-danger)",
};

export function BadgeView({ props }: ViewProps) {
	return (
		<Badge className="w-fit" truncate variant={BADGE_VARIANT[tone(props.tone, "neutral")]}>
			{readText(props.label)}
		</Badge>
	);
}

export function ProgressView({ props }: ViewProps) {
	const raw = read(props.value);
	const max = typeof props.max === "number" && props.max > 0 ? props.max : 100;
	const value = typeof raw === "number" && Number.isFinite(raw) ? Math.min(1, Math.max(0, raw / max)) : 0;
	const label = readText(props.label) || undefined;
	return (
		<ProgressBar
			className="min-w-0"
			color={TONE_COLOR[tone(props.tone, "accent")]}
			height={6}
			label={label}
			labelCase="keep"
			tone="progress"
			value={value}
		/>
	);
}

export function StatView({ props }: ViewProps) {
	const delta = readText(props.delta);
	const caption = readText(props.caption);
	return (
		<div
			className="flex min-w-[8rem] flex-1 flex-col gap-1 self-stretch rounded-(--sc-radius-md) border border-(--sc-line) px-3 py-2.5"
			data-a2ui-stat
		>
			<span className="truncate text-sc-xs text-(--sc-text-muted)">{readText(props.label)}</span>
			<span className="flex min-w-0 flex-wrap items-baseline gap-x-2">
				<span className="min-w-0 text-sc-xl font-semibold break-words tabular-nums text-(--sc-text)">
					{readText(props.value)}
				</span>
				{delta && (
					<span
						className={cx(
							"shrink-0 text-sc-xs font-medium tabular-nums",
							DELTA_TEXT[tone(props.tone, "neutral")],
						)}
					>
						{delta}
					</span>
				)}
			</span>
			{caption && <span className="truncate text-sc-xs text-(--sc-text-muted)">{caption}</span>}
		</div>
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
	const cell = props.compact === true ? "px-2 py-1" : "px-3 py-1.5";
	return (
		<div className="min-w-0 overflow-x-auto" data-a2ui-table>
			<table className="w-full border-collapse text-sc-sm">
				<thead>
					<tr>
						{columns.map(column => (
							<th
								className={cx(
									"border-b border-(--sc-line-strong) font-semibold whitespace-nowrap text-(--sc-text-secondary)",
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
								return (
									<td
										className={cx(
											"align-top text-(--sc-text)",
											cell,
											cellWidth(text),
											ALIGN_TEXT[column.align],
											column.align === "end" && "tabular-nums",
										)}
										key={column.key}
									>
										{text}
									</td>
								);
							})}
						</tr>
					))}
				</tbody>
			</table>
		</div>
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
	info: { color: "var(--sc-info)", Icon: Info, alert: "note" },
	tip: { color: "var(--sc-success)", Icon: Lightbulb, alert: "tip" },
	warning: { color: "var(--sc-warning)", Icon: TriangleAlert, alert: "warning" },
	danger: { color: "var(--sc-danger)", Icon: OctagonAlert, alert: "caution" },
};

/** The reply's alert (`> [!TIP]`): the kind's colour on the rule and the heading only; the body reads as prose. */
export function CalloutView({ props }: ViewProps) {
	const t = useT();
	const kind: CalloutTone =
		props.tone === "tip" || props.tone === "warning" || props.tone === "danger" ? props.tone : "info";
	const { color, Icon, alert } = CALLOUT[kind];
	const title = readText(props.title);
	const icon = <Icon aria-hidden className="mt-[0.2em] size-(--sc-icon-sm) shrink-0" style={{ color }} />;
	return (
		<div
			aria-label={title || t(`markdown.alert.${alert}`)}
			className="flex min-w-0 flex-col gap-1 border-l-2 py-0.5 pl-3"
			data-a2ui-callout={kind}
			role="note"
			style={{ borderColor: color }}
		>
			{title ? (
				<p className="m-0 flex items-start gap-1.5 font-semibold" style={{ color }}>
					{icon}
					{title}
				</p>
			) : null}
			<div className="flex min-w-0 items-start gap-1.5">
				{title ? null : icon}
				<div className="min-w-0 flex-1 text-(--sc-text) [&_.markdown-body>:first-child]:mt-0! [&_.markdown-body>:last-child]:mb-0!">
					<MarkdownRenderer content={readText(props.body)} />
				</div>
			</div>
		</div>
	);
}
