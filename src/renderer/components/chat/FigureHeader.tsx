import type { ReactNode } from "react";
import { cx } from "../../lib/format";

/**
 * The one-line header on the top edge of a box (code block, figure, visual): the
 * title on the left, optional quiet metadata beside it, icon actions on the right,
 * `--sc-control-sm` high.
 *
 * `code`: a code block's header as Orca draws it (`NativeChatCodeBlock.tsx`, MIT, see THIRD_PARTY_NOTICES.txt): no band
 * and no rule under it, the language a faint word, the actions at the end.
 */
export function FigureHeader({
	title,
	meta,
	variant = "figure",
	children,
}: {
	title?: string;
	meta?: ReactNode;
	variant?: "figure" | "code";
	children?: ReactNode;
}) {
	const code = variant === "code";
	return (
		<div
			className={cx(
				"flex items-center justify-between gap-2",
				code
					? "omp-code-header min-h-7.5 ps-3.5 pe-1"
					: "omp-figure-header min-h-(--sc-control-sm) border-b border-(--sc-divider) ps-3 pe-1",
			)}
			data-figure-header
		>
			{title !== undefined && (
				<span
					className={cx(
						"min-w-0 truncate text-sc-xs",
						code ? "text-(--sc-text-subtle)" : "font-medium text-(--sc-text-muted)",
					)}
					data-figure-title
				>
					{title}
				</span>
			)}
			{meta !== undefined && (
				<span
					className="omp-figure-meta shrink-0 text-sc-2xs tabular-nums text-(--sc-text-subtle)"
					data-figure-meta
				>
					{meta}
				</span>
			)}
			<div className="ms-auto flex shrink-0 items-center gap-0.5" data-figure-actions>
				{children}
			</div>
		</div>
	);
}
