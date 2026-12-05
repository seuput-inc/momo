/**
 * ChatJumpPill — Orca-grade floating viewport jump pill with unread new-rows awareness.
 *
 * Floats at the bottom centre of the transcript when the reader has scrolled away from the
 * live edge (`!pinned`). Clicking returns to the tail without stealing keyboard focus from
 * the composer (`onMouseDown` preventDefault). While scrolled up, newly arrived finalized
 * rows surface as a calm unread count badge (`+N New`) beside the arrow; in narrow panes
 * with no unread rows it collapses cleanly to a circular icon button.
 */

import { ArrowDown } from "lucide-react";
import type { ComponentProps, MouseEvent } from "react";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";

export interface ChatJumpPillProps extends Omit<ComponentProps<"button">, "children" | "aria-label"> {
	/** The reader is at the live edge: hide the pill. */
	pinned: boolean;
	/** Number of finalized rows that arrived while the reader was unpinned. */
	unreadCount?: number;
	/** Whether the assistant turn is currently streaming live output below the fold. */
	streaming?: boolean;
}

/** Keeps focus where the reader was typing: a pointer press never moves it to the pill. */
function keepComposerFocus(event: MouseEvent<HTMLButtonElement>): void {
	event.preventDefault();
}

export function ChatJumpPill({
	pinned,
	unreadCount = 0,
	streaming = false,
	className,
	type,
	onMouseDown,
	...rest
}: ChatJumpPillProps) {
	const t = useT();
	const hasUnread = unreadCount > 0;
	const showLiveCue = hasUnread || streaming;
	const jumpLabel = t("chat.jumpToLatest");
	const newLabel = t("chat.newSince");
	const accessibleLabel = hasUnread ? `${jumpLabel} · +${unreadCount} ${newLabel}` : jumpLabel;

	return (
		/* controls-ok: floating glass transcript jump pill (.omp-jump-pill) */
		<button
			aria-hidden={pinned || undefined}
			aria-label={accessibleLabel}
			data-has-unread={showLiveCue ? "true" : undefined}
			data-jump-to-latest=""
			className={cx(
				"omp-floating omp-jump-pill absolute left-1/2 z-(--sc-z-sticky) flex h-8 -translate-x-1/2 cursor-pointer items-center gap-1.5 rounded-full border border-(--sc-line) px-3 text-sc-xs font-medium text-(--sc-text) transition-[opacity,translate,background-color,border-color] hover:border-(--sc-line-strong) hover:bg-(--sc-surface-popover)",
				pinned
					? "pointer-events-none translate-y-10 opacity-0 duration-(--sc-duration-instant) ease-(--sc-ease-exit)"
					: "translate-y-0 opacity-100 duration-(--sc-duration-fast) ease-(--sc-ease-enter)",
				className,
			)}
			onMouseDown={event => {
				keepComposerFocus(event);
				onMouseDown?.(event);
			}}
			tabIndex={pinned ? -1 : 0}
			type={type ?? "button"}
			{...rest}
		>
			{showLiveCue ? (
				<span
					aria-hidden
					className={cx("omp-jump-pill-dot", streaming && "is-streaming")}
					data-jump-unread-dot=""
				/>
			) : null}
			{hasUnread ? (
				<span className="omp-jump-pill-badge tabular-nums" data-jump-unread-count="">
					+{unreadCount} {newLabel}
				</span>
			) : null}
			<span className="omp-jump-label">{jumpLabel}</span>
			<ArrowDown aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
		</button>
	);
}
