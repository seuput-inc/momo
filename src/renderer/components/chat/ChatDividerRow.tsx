/**
 * ChatDividerRow — centered hairline divider pill across the transcript (Orca's `NativeChatDividerRow` parity).
 *
 * Used for session boundaries and phase transitions (compaction summaries, branch summaries,
 * session handoffs, restart follow-ups) so structural events separate turns cleanly instead
 * of stacking heavy bordered boxes.
 */

import type { HTMLAttributes, ReactNode } from "react";
import { cx } from "../../lib/format";

export type ChatDividerTone = "neutral" | "unread" | "accent";

export interface ChatDividerRowProps extends Omit<HTMLAttributes<HTMLDivElement>, "children"> {
	/** Accessible label announced for the separator and shown when `children` is omitted. */
	label: string;
	/** Optional leading 14px glyph inside the centered pill. */
	icon?: ReactNode;
	/** Optional trailing tabular metadata inside the pill. */
	meta?: string;
	/** Visual accent for the hairline and pill framing. */
	tone?: ChatDividerTone;
	/** Custom label content inside the pill; defaults to `label`. */
	children?: ReactNode;
}

export function ChatDividerRow({
	label,
	icon,
	meta,
	tone = "neutral",
	children,
	className,
	...rest
}: ChatDividerRowProps) {
	return (
		<div
			aria-label={label}
			className={cx("omp-divider-row", className)}
			data-divider-row={tone}
			role="separator"
			{...rest}
		>
			<span aria-hidden className="omp-divider-line" />
			<span className="omp-divider-pill">
				{icon ? (
					<span aria-hidden className="omp-divider-icon">
						{icon}
					</span>
				) : null}
				<span className="omp-divider-label">{children ?? label}</span>
				{meta ? <span className="omp-divider-meta tabular-nums">{meta}</span> : null}
			</span>
			<span aria-hidden className="omp-divider-line" />
		</div>
	);
}
