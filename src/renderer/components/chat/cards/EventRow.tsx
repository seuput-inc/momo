/**
 * One status line in the transcript, adapted from Orca's `NativeChatEventRow.tsx` (MIT, see THIRD_PARTY_NOTICES.txt):
 * a 14 px mark with its state in a badge at the bottom right, the words on one line (a part that can shrink is cut
 * with an ellipsis), then the action and the time. Where a pointer can hover, those show on hover or keyboard focus
 * and lie over the row's end, so they take no width until shown; a touch screen keeps them in line.
 *
 * Momo's changes: `--sc-*` tokens, Momo's `MessageTimestamp`, and no details disclosure yet (the rows that open to
 * details, the work card's notes, keep their own control under the work-board rules).
 */
import { X } from "lucide-react";
import type { ReactNode } from "react";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { MessageTimestamp } from "../rows/MessageTimestamp";

export type EventBadge = "running" | "failed" | "done";

/** Hidden until the row is hovered or holds keyboard focus, where a pointer can hover; kept on touch. */
const REVEAL =
	"transition-opacity [@media(hover:hover)]:opacity-0 group-hover/event-row:opacity-100 group-has-[:focus-visible]/event-row:opacity-100";

/** The row's 14 px mark with its state in a badge at the bottom right. */
export function EventIcon({ children, badge }: { children: ReactNode; badge?: EventBadge | null }) {
	return (
		<span className="relative flex size-3.5 items-center justify-center [&>svg]:size-3.5">
			{children}
			{badge ? (
				<span className="absolute -end-1 -bottom-1 flex size-2.5 items-center justify-center rounded-full bg-(--sc-bg)">
					{badge === "running" ? (
						<span className="size-[7px] animate-spin rounded-full border-[1.5px] border-(--sc-text-muted) border-t-transparent motion-reduce:animate-none" />
					) : badge === "failed" ? (
						<span className="flex size-2 items-center justify-center rounded-full bg-(--sc-danger) text-(--sc-bg)">
							<X aria-hidden className="size-1.5" strokeWidth={4} />
						</span>
					) : (
						<span className="size-2 rounded-full bg-(--sc-success)" />
					)}
				</span>
			) : null}
		</span>
	);
}

export function EventRow({
	icon,
	badge,
	children,
	action,
	timestamp,
	className,
	...data
}: {
	icon: ReactNode;
	/** Its state on the mark; screen readers hear it before the row's words. */
	badge?: EventBadge | null;
	/** The row's words; may hold links and chips. */
	children: ReactNode;
	/** Shown after the words on hover or focus, e.g. an open link. */
	action?: ReactNode;
	timestamp?: number | string | null;
	className?: string;
	[data: `data-${string}`]: string | undefined;
}) {
	const t = useT();
	const state =
		badge === "running" ? t("chat.eventRow.running") : badge === "failed" ? t("chat.eventRow.failed") : null;
	const hasTime = timestamp !== undefined && timestamp !== null;
	return (
		<div className={className} {...data}>
			<div className="group/event-row @container/event-row relative flex min-h-6 items-start gap-1.5 text-sc-sm leading-relaxed text-(--sc-text-subtle)">
				<span className="relative mt-[5px] flex shrink-0">
					<EventIcon badge={badge}>{icon}</EventIcon>
				</span>
				<span className="relative flex min-w-0 items-center gap-x-1 overflow-x-clip whitespace-nowrap *:min-w-0 *:overflow-x-clip *:text-ellipsis">
					{state ? <span className="sr-only">{state}, </span> : null}
					{children}
				</span>
				{action || hasTime ? (
					<span
						className={cx(
							"relative ms-auto flex h-6 shrink-0 items-center gap-1.5 ps-2",
							"[@media(hover:hover)]:absolute [@media(hover:hover)]:end-0 [@media(hover:hover)]:top-0 [@media(hover:hover)]:bg-(--sc-bg)",
							REVEAL,
						)}
					>
						{action ? <span className="flex">{action}</span> : null}
						{hasTime ? (
							// A narrow pane drops the time.
							<span className="hidden @sm/event-row:block">
								<MessageTimestamp value={timestamp} />
							</span>
						) : null}
					</span>
				) : null}
			</div>
		</div>
	);
}
