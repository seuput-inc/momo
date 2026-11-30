/**
 * A quiet line across the transcript with a label in the middle, adapted from Orca's `NativeChatDividerRow.tsx` (MIT,
 * see THIRD_PARTY_NOTICES.txt). Marks where the conversation changed footing: a compaction, a branch summary, a
 * handoff, a restart. Momo's change: an optional leading glyph beside the label.
 */

import type { ReactNode } from "react";
import { cx } from "../../../lib/format";

export function DividerRow({
	label,
	icon,
	className,
	children,
}: {
	/** Names the separator for screen readers, and is its text when `children` is absent. */
	label: string;
	icon?: ReactNode;
	className?: string;
	children?: ReactNode;
}) {
	return (
		<div
			aria-label={label}
			className={cx("flex items-center gap-3 py-2 text-sc-xs text-(--sc-text-subtle)", className)}
			data-divider-row=""
			role="separator"
		>
			<span aria-hidden className="h-px flex-1 bg-(--sc-border-subtle)" />
			<span className="flex items-center gap-1">
				{icon ? (
					<span aria-hidden className="flex shrink-0 items-center">
						{icon}
					</span>
				) : null}
				{children ?? label}
			</span>
			<span aria-hidden className="h-px flex-1 bg-(--sc-border-subtle)" />
		</div>
	);
}
