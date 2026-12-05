/**
 * One status line in the transcript, adapted from Orca's `NativeChatEventRow.tsx` (MIT, see THIRD_PARTY_NOTICES.txt):
 * a 14 px mark with its state in a badge at the bottom right, the words on one line (a part that can shrink is cut
 * with an ellipsis), then the action and the time. Where a pointer can hover, those show on hover or keyboard focus
 * and lie over the row's end, so they take no width until shown; a touch screen keeps them in line.
 *
 * With details (Orca's `NativeChatEventDetails`) the whole row is the button that opens them, its chevron after the
 * words; links and the action sit above that button, never inside it. Details are cut at about four lines with Show
 * more, in a quiet fill.
 *
 * Momo's changes: `--sc-*` tokens, Momo's `MessageTimestamp`, Momo's disclosure store (`chat/disclosure-store.ts`),
 * and no transcript Find hook (Momo's Find reads the page, not the transcript's folded rows).
 */
import { ChevronRight, X } from "lucide-react";
import { type ReactNode, useId, useLayoutEffect, useRef, useState } from "react";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useDisclosure } from "../disclosure-store";
import { MessageTimestamp } from "../rows/MessageTimestamp";

export type EventBadge = "running" | "failed" | "done";

/** Hidden until the row is hovered or holds keyboard focus, where a pointer can hover; kept on touch. */
const REVEAL =
	"transition-opacity [@media(hover:hover)]:opacity-0 group-hover/event-row:opacity-100 group-has-[:focus-visible]/event-row:opacity-100";

/** The row's 14 px mark with its state in a badge at the bottom right. */
export function EventIcon({ children, badge }: { children: ReactNode; badge?: EventBadge | null }) {
	return (
		<span className="relative flex size-(--sc-icon-sm) items-center justify-center [&>svg]:size-(--sc-icon-sm)">
			{children}
			{badge ? (
				<span className="absolute -end-1 -bottom-1 flex size-2.5 items-center justify-center rounded-full bg-(--sc-surface-canvas)">
					{badge === "running" ? (
						<span className="size-[7px] animate-spin rounded-full border-[1.5px] border-(--sc-text-muted) border-t-transparent motion-reduce:animate-none" />
					) : badge === "failed" ? (
						<span className="flex size-2 items-center justify-center rounded-full bg-(--sc-danger) text-(--sc-surface-canvas)">
							<X aria-hidden className="size-(--sc-icon-sm)" />
						</span>
					) : (
						<span className="size-2 rounded-full bg-(--sc-success)" />
					)}
				</span>
			) : null}
		</span>
	);
}

/** Details cut at about four lines, with Show more, in a quiet fill. */
function EventDetails({ id, children }: { id: string; children: ReactNode }) {
	const t = useT();
	const body = useRef<HTMLDivElement | null>(null);
	const [cut, setCut] = useState(false);
	const [full, setFull] = useState(false);
	useLayoutEffect(() => {
		const node = body.current;
		if (!node || full) return;
		const measure = () => setCut(node.scrollHeight > node.clientHeight + 1);
		measure();
		if (typeof ResizeObserver === "undefined") return;
		// A narrower transcript can push the words past the cut.
		const observer = new ResizeObserver(measure);
		observer.observe(node);
		return () => observer.disconnect();
	}, [full]);
	return (
		<div className="mt-0.5 mb-1 ms-5 rounded-(--sc-radius-lg) bg-(--sc-surface-sidebar) px-2 pt-1.5 pb-2" id={id}>
			<div
				className={cx(
					"flex flex-col gap-1.5 text-sc-sm leading-5 text-(--sc-text) [overflow-wrap:anywhere]",
					!full && "max-h-[86px] overflow-hidden",
					!full && cut && "[mask-image:linear-gradient(to_bottom,#000_calc(100%-44px),transparent)]",
				)}
				ref={body}
			>
				{children}
			</div>
			{cut || full ? (
				// controls-ok: Orca's event-details Show more, a text link-styled toggle under the clipped words
				<button
					aria-expanded={full}
					className="mt-1.5 rounded-(--sc-radius-xs) text-sc-xs font-medium text-(--sc-text) hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-(--sc-focus-ring)"
					onClick={() => setFull(!full)}
					type="button"
				>
					{full ? t("chat.eventRow.showLess") : t("chat.eventRow.showMore")}
				</button>
			) : null}
		</div>
	);
}

export function EventRow({
	icon,
	badge,
	children,
	label,
	action,
	timestamp,
	details,
	disclosureKey,
	className,
	...data
}: {
	icon: ReactNode;
	/** Its state on the mark; screen readers hear it before the row's words. */
	badge?: EventBadge | null;
	/** The row's words; may hold links and chips. */
	children: ReactNode;
	/** The words as plain text: the row button's name, and its tooltip where the line is cut short. */
	label?: string;
	/** Shown after the words on hover or focus, e.g. an open link. */
	action?: ReactNode;
	timestamp?: number | string | null;
	/** What the row opens to; the whole row is then its button. */
	details?: ReactNode;
	/** Where the transcript remembers whether the details are open. */
	disclosureKey?: string;
	className?: string;
	[data: `data-${string}`]: string | undefined;
}) {
	const t = useT();
	const state =
		badge === "running" ? t("chat.eventRow.running") : badge === "failed" ? t("chat.eventRow.failed") : null;
	const hasTime = timestamp !== undefined && timestamp !== null;
	const detailsId = useId();
	const toggles = details !== undefined && details !== null && details !== false;
	const { open, setOpen } = useDisclosure(disclosureKey, false);
	// Over the row button only links, buttons and the action take a pointer; the rest falls through to it.
	const passThrough = toggles && "pointer-events-none [&_a]:pointer-events-auto [&_button]:pointer-events-auto";
	return (
		<div className={className} {...data}>
			<div className="group/event-row @container/event-row relative flex min-h-6 items-start gap-1.5 text-sc-sm leading-relaxed text-(--sc-text-subtle)">
				{toggles ? (
					// controls-ok: Orca's event row, the whole row is one transparent button under its words and links
					<button
						aria-controls={open ? detailsId : undefined}
						aria-expanded={open}
						aria-label={[label, state].filter(Boolean).join(", ") || undefined}
						className="absolute -inset-x-1 -inset-y-0.5 rounded-(--sc-radius-md) focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-(--sc-focus-ring)"
						onClick={() => setOpen(!open)}
						title={label}
						type="button"
					/>
				) : null}
				<span className={cx("relative mt-[5px] flex shrink-0", passThrough)}>
					<EventIcon badge={badge}>{icon}</EventIcon>
				</span>
				<span
					className={cx(
						"relative flex min-w-0 items-center gap-x-1 overflow-x-clip whitespace-nowrap *:min-w-0 *:overflow-x-clip *:text-ellipsis",
						passThrough,
					)}
				>
					{state && !toggles ? <span className="sr-only">{state}, </span> : null}
					{children}
				</span>
				{action || toggles || hasTime ? (
					<span
						className={cx(
							"relative ms-auto flex h-6 shrink-0 items-center gap-1.5 ps-2",
							"[@media(hover:hover)]:absolute [@media(hover:hover)]:end-0 [@media(hover:hover)]:top-0 [@media(hover:hover)]:bg-(--sc-surface-canvas)",
							toggles && "pointer-events-none",
							!open && REVEAL,
						)}
					>
						{action ? <span className={cx("flex", toggles && "pointer-events-auto")}>{action}</span> : null}
						{toggles ? (
							<ChevronRight
								aria-hidden
								className={cx("size-(--sc-icon-sm) shrink-0 transition-transform", open && "rotate-90")}
							/>
						) : null}
						{hasTime ? (
							// A narrow pane drops the time.
							<span className="hidden @sm/event-row:block">
								<MessageTimestamp value={timestamp} />
							</span>
						) : null}
					</span>
				) : null}
			</div>
			{toggles && open ? <EventDetails id={detailsId}>{details}</EventDetails> : null}
		</div>
	);
}
