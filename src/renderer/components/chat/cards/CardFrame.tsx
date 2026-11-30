/**
 * A transcript card and its parts, adapted from Orca's `NativeChatCardFrame.tsx` (MIT, see THIRD_PARTY_NOTICES.txt):
 * an optional avatar, a heading line that wraps (kind of card, then its state and trailing controls), a title, the
 * body, and an action bar under a hairline. A card held to a height (a question above the composer, `.omp-prompt-card`)
 * scrolls its body alone: the heading stays and the action bar stays at its foot. The card's fill is the user bubble's (`.omp-user-bubble`), so cards and
 * the person's own prompts read as one family on every theme.
 *
 * Momo's changes: `--sc-*` tokens (the mapping is in styles/tokens.css), the frame takes a `<div>`'s own props so a
 * prompt card can make it a focusable region with its keys, and the status adds the `accent` and `danger` tones and
 * a pulsing dot for work still running.
 */

import type { ComponentPropsWithRef, ReactNode } from "react";
import { cx } from "../../../lib/format";

export interface CardFrameProps extends Omit<ComponentPropsWithRef<"div">, "title"> {
	avatar?: ReactNode;
	/** What kind of card and where it acts; wraps, never truncates. */
	heading?: ReactNode;
	/** The card's state, as a `CardStatus`. */
	status?: ReactNode;
	trailing?: ReactNode;
	title?: ReactNode;
	/** The action bar, as `CardActions`. */
	footer?: ReactNode;
	/** Names the card for screen readers when its title isn't plain text. */
	label?: string;
	children?: ReactNode;
}

export function CardFrame({
	avatar,
	heading,
	status,
	trailing,
	title,
	footer,
	label,
	children,
	className,
	role = "group",
	...rest
}: CardFrameProps) {
	return (
		<div
			aria-label={rest["aria-label"] ?? label ?? (typeof title === "string" ? title : undefined)}
			role={role}
			{...rest}
			className={cx(
				"omp-card-frame @container/card flex w-full min-w-0 flex-col overflow-hidden rounded-(--sc-radius-xl) text-sc-sm text-(--sc-text) shadow-(--sc-shadow-sm)",
				className,
			)}
			data-chat-card-frame=""
		>
			<div className="flex min-h-0 flex-1 gap-3 p-3">
				{avatar}
				<div className="flex min-h-0 min-w-0 flex-1 flex-col">
					{heading || status || trailing ? (
						// A long state or translation wraps under the kind line rather than being cut off.
						<div className="flex flex-wrap items-baseline gap-x-2 text-sc-xs text-(--sc-text-muted)">
							<span className="min-w-0 [overflow-wrap:anywhere]">{heading}</span>
							{status || trailing ? (
								<div className="ms-auto flex min-w-0 flex-wrap items-center justify-end gap-x-1.5">
									{status}
									{trailing}
								</div>
							) : null}
						</div>
					) : null}
					{title ? (
						<div className="shrink-0 font-semibold text-(--sc-text) [overflow-wrap:anywhere]">{title}</div>
					) : null}
					{children ? (
						// Focus rings of the body's controls keep their 2 px inside the scroller.
						<div className="-mx-1 -mb-1 min-h-0 overflow-y-auto overscroll-contain p-1" data-card-body>
							{children}
						</div>
					) : null}
				</div>
			</div>
			{footer ? <div className="shrink-0 border-t border-(--sc-border-subtle) px-3 py-2">{footer}</div> : null}
		</div>
	);
}

export type CardTone = "accent" | "success" | "warning" | "danger" | "muted";

const STATUS_TONE: Record<CardTone, string> = {
	accent: "text-(--sc-accent)",
	success: "text-(--sc-success)",
	warning: "text-(--sc-warning)",
	danger: "text-(--sc-danger)",
	muted: "text-(--sc-text-muted)",
};

/** A card's state as a dot and a word; the word carries the meaning, the colour only repeats it. */
export function CardStatus({
	tone,
	pulse = false,
	children,
}: {
	tone: CardTone;
	/** The dot pulses while the work it names still runs. */
	pulse?: boolean;
	children: ReactNode;
}) {
	return (
		<span
			className={cx(
				"inline-flex min-w-0 items-center gap-1.5 font-semibold [overflow-wrap:anywhere]",
				STATUS_TONE[tone],
			)}
			data-chat-card-status={tone}
		>
			<span aria-hidden className={cx("size-1.5 shrink-0 rounded-full bg-current", pulse && "omp-pulse-dot")} />
			{children}
		</span>
	);
}

/**
 * A card's action bar: quiet controls on the left (`start`), then secondary buttons and at most one filled primary on
 * the right. In a narrow card the right-hand buttons share the row; labels too long for it wrap instead of being cut
 * off. Focus rings use the full-strength focus ring so they clear 3:1 on the card's fill.
 */
export function CardActions({ start, children }: { start?: ReactNode; children?: ReactNode }) {
	return (
		<div
			className="flex min-w-0 flex-wrap items-center gap-2 [&_button:focus-visible]:ring-2 [&_button:focus-visible]:ring-(--sc-focus-ring)"
			data-chat-card-actions
		>
			{start}
			{children ? (
				<div className="ms-auto flex min-w-0 max-w-full flex-wrap items-center justify-end gap-2 *:h-auto *:min-h-8 *:max-w-full *:whitespace-normal @max-[420px]/card:w-full @max-[420px]/card:*:flex-1">
					{children}
				</div>
			) : null}
		</div>
	);
}

/** The card's round avatar slot: a bot's face, a connector's mark or a plain icon. */
export function CardAvatar({ children, compact = false }: { children: ReactNode; compact?: boolean }) {
	return (
		<div
			className={cx(
				"relative flex shrink-0 items-center justify-center rounded-full border border-(--sc-border-subtle) bg-(--sc-surface-2)",
				compact ? "size-6" : "mt-0.5 size-8",
			)}
		>
			{children}
		</div>
	);
}
