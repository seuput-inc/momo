/**
 * JumpToLatest — the floating pill that returns a scrolled-away transcript to its live edge.
 *
 * Sits at the bottom centre of a `relative` parent (`className` sets its `bottom-*` offset). While `pinned` (the
 * reader is already at the edge) it slides away, ignores the pointer and leaves the tab order and the
 * accessibility tree, so it is only ever there when it has something to do. In a narrow pane it is the arrow alone
 * (`.omp-jump-label`, components.css), so less of the text it floats over is hidden.
 */

import { ArrowDown } from "lucide-react";
import type { ComponentProps } from "react";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";

export interface JumpToLatestProps extends Omit<ComponentProps<"button">, "children" | "aria-label"> {
	/** The reader is at the live edge: hide the pill. */
	pinned: boolean;
}

export function JumpToLatest({ pinned, className, type, ...rest }: JumpToLatestProps) {
	const t = useT();
	const label = t("chat.jumpToLatest");
	return (
		<button
			aria-hidden={pinned || undefined}
			aria-label={label}
			data-jump-to-latest
			className={cx(
				"absolute left-1/2 flex h-9 -translate-x-1/2 items-center gap-2 rounded-full border border-(--sc-line-strong) bg-(--sc-surface-popover) px-4 text-omp-md font-medium text-(--sc-text) transition-[opacity,translate,background-color,border-color] hover:border-(--sc-line-control)",
				// Arrives decelerating, leaves one step shorter and accelerating (it is already at the edge: nothing to see).
				pinned
					? "pointer-events-none translate-y-12 opacity-0 duration-(--sc-duration-instant) ease-(--sc-ease-exit)"
					: "translate-y-0 opacity-100 duration-(--sc-duration-fast) ease-(--sc-ease-enter)",
				className,
			)}
			tabIndex={pinned ? -1 : 0}
			type={type ?? "button"}
			{...rest}
		>
			<ArrowDown aria-hidden className="size-(--sc-icon-sm)" />
			<span className="omp-jump-label">{label}</span>
		</button>
	);
}
