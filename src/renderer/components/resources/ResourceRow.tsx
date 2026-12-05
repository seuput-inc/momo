/**
 * One row of a resource list: a name, what it holds and, when it has rows under it, a disclosure (after Orca's
 * resource usage rows, stablyai/orca `components/status-bar/resources/popover/resource-usage-*.tsx` at d75eb51c,
 * MIT; re-implemented on the kit). The one row every resource list draws: All sessions › Resources and the status
 * bar's Resources popover. Callers supply the actions available for that row.
 */
import type { ReactNode } from "react";
import { cx, formatBytes } from "../../lib/format";
import { DisclosureButton } from "../common";

export interface ResourceRowProps {
	name: ReactNode;
	/** What it holds; omitted for a row without a size (a status line). */
	bytes?: number;
	cpuPercent?: number | null;
	/** Muted words before the size ("3 processes", "main", an error). */
	detail?: ReactNode;
	/** The detail on a line of its own under the name (a long one, as the protections that keep a workspace). */
	detailBelow?: boolean;
	/** Share of the list's largest row, 0..1: a thin bar under the name. */
	share?: number;
	/** Its last readings, oldest first: a small line before the size. */
	history?: readonly number[];
	/** Nesting level (0 = top). */
	depth?: number;
	/** Set together: the row opens to `children`. */
	open?: boolean;
	onToggle?: () => void;
	/** Name in the code face (a process, a file). */
	mono?: boolean;
	actions?: ReactNode;
	children?: ReactNode;
	className?: string;
	attrs?: Record<`data-${string}`, string | number | boolean | undefined>;
	/** The row's tooltip. */
	title?: string;
}

const INDENT_PX = 14;

/** A line through `values`, scaled to their own range; nothing for fewer than two. */
export function Sparkline({ values, className }: { values: readonly number[]; className?: string }) {
	if (values.length < 2) return null;
	const max = Math.max(...values);
	const min = Math.min(...values);
	const span = max - min || 1;
	const points = values
		.map((value, index) => {
			const x = (index / (values.length - 1)) * 40;
			const y = 11 - ((value - min) / span) * 10;
			return `${x.toFixed(1)},${y.toFixed(1)}`;
		})
		.join(" ");
	return (
		<svg
			aria-hidden
			className={cx("h-3 w-10 shrink-0 text-(--sc-accent)", className)}
			data-resource-sparkline
			preserveAspectRatio="none"
			viewBox="0 0 40 12"
		>
			<polyline
				fill="none"
				points={points}
				stroke="currentColor"
				strokeWidth="1.2"
				vectorEffect="non-scaling-stroke"
			/>
		</svg>
	);
}

export function ResourceRow({
	name,
	bytes,
	cpuPercent,
	detail,
	detailBelow,
	share,
	history,
	depth = 0,
	open,
	onToggle,
	mono,
	actions,
	children,
	className,
	attrs,
	title,
}: ResourceRowProps) {
	const label = (
		<span
			className={cx(
				"min-w-0 truncate",
				depth === 0 ? "text-sc-sm font-medium text-(--sc-text)" : "text-sc-xs text-(--sc-text-secondary)",
				mono && "font-mono",
			)}
		>
			{name}
		</span>
	);
	return (
		<li className={cx("flex flex-col", className)} title={title} {...attrs}>
			<div className="flex min-h-7 items-center gap-2 py-0.5 pr-1" style={{ paddingLeft: depth * INDENT_PX }}>
				{onToggle ? (
					<DisclosureButton className="min-w-0 flex-1" onToggle={onToggle} open={open ?? false}>
						{label}
					</DisclosureButton>
				) : (
					<span className="flex min-w-0 flex-1 items-center">{label}</span>
				)}
				{detail !== undefined && !detailBelow && (
					<span className="min-w-0 shrink truncate text-sc-xs text-(--sc-text-muted)">{detail}</span>
				)}
				{actions}
				{cpuPercent !== undefined && (
					<span className="w-12 shrink-0 text-right text-sc-xs tabular-nums text-(--sc-text-secondary)">
						{cpuPercent === null ? "—" : cpuPercent > 0 && cpuPercent < 1 ? "<1%" : `${Math.round(cpuPercent)}%`}
					</span>
				)}
				{history && <Sparkline values={history} />}
				{bytes !== undefined && (
					<span className="w-16 shrink-0 text-right text-sc-xs tabular-nums text-(--sc-text-secondary)">
						{formatBytes(bytes)}
					</span>
				)}
			</div>
			{detail !== undefined && detailBelow && (
				<div
					className="pb-0.5 text-sc-xs text-(--sc-text-muted)"
					style={{ paddingLeft: depth * INDENT_PX + (onToggle ? INDENT_PX : 0) }}
				>
					{detail}
				</div>
			)}
			{share !== undefined && (
				<div
					aria-hidden
					className="mb-0.5 h-0.5 rounded-full bg-(--sc-surface-elevated)"
					style={{ marginLeft: depth * INDENT_PX }}
				>
					<div
						className="h-full rounded-full bg-[color-mix(in_srgb,var(--sc-accent)_45%,transparent)]"
						style={{ width: `${Math.max(1, Math.min(100, share * 100))}%` }}
					/>
				</div>
			)}
			{open && children && <ul className="flex flex-col">{children}</ul>}
		</li>
	);
}
