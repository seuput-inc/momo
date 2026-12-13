/**
 * PanelSection — one section of the side panel's summary views (a project session's Work view, a bot's Home; the 5.2
 * work surface, #47): parted from the section above by one hairline (`--sc-line`; none above the first), a head of
 * its name in the muted small text, a figure after it in mono ("3/5", never in a pill), and an `end` slot at the head's
 * end for one quiet word or link that acts on the whole section ("완료 41", "예약 ↗", "+182 −240").
 *
 * `headless` draws no head where the surface already names the section right above it (a bot's Items under the panel's
 * Items tab); the section keeps its accessible name.
 *
 * It holds rows the caller draws (`ListRow size="sm"`, a plain line); it draws no card, no fill and no border of its
 * own beyond the hairline. `name` marks it (`data-panel-section`) for tests and for the panel's own rules.
 */
import type { ReactNode } from "react";
import { cx } from "../../lib/format";

export interface PanelSectionProps {
	/** The section's heading (its accessible name too). */
	label: string;
	/** What the section counts, after the label: a number or a share ("3/5"). */
	figure?: ReactNode;
	/** One quiet word, figure or link at the head's end. */
	end?: ReactNode;
	/** No head line: the section's name is already on screen above it (the tab that shows it). */
	headless?: boolean;
	/** `data-panel-section`. */
	name: string;
	children: ReactNode;
	className?: string;
}

export function PanelSection({ label, figure, end, headless, name, children, className }: PanelSectionProps) {
	return (
		<section
			aria-label={label}
			className={cx("border-t border-(--sc-line) px-4 pt-3.5 pb-3 first:border-t-0", className)}
			data-panel-section={name}
		>
			{!headless && (
				<div className="mb-1.5 flex min-h-4.5 items-baseline gap-1.5 whitespace-nowrap">
					<h3 className="text-sc-xs font-medium text-(--sc-text-muted)">{label}</h3>
					{figure !== undefined && figure !== null && (
						<span className="font-mono text-sc-2xs text-(--sc-text-subtle) tabular-nums">{figure}</span>
					)}
					{end && (
						<span className="ml-auto flex min-w-0 items-center gap-1 text-sc-xs text-(--sc-text-subtle)">
							{end}
						</span>
					)}
				</div>
			)}
			{children}
		</section>
	);
}
