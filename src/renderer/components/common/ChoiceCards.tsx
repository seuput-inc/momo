/**
 * ChoiceCards — one value among a few options that each need a line of explanation (an MCP server's transport and
 * scope) or a picture (a theme), drawn as a grid of cards: a title, an optional icon and a muted hint. It is a radio
 * group with the keyboard model of `SegmentedChoice`: one tab stop (the held card, or the first enabled one while
 * nothing is held), arrow keys move between the enabled cards and pick as they move. A short value with no hint is a
 * `SegmentedChoice`. Name the group with `aria-label` or `aria-labelledby`.
 *
 * A card with a `preview` is a picture to pick: the preview fills a bordered frame (hidden from assistive tech, the
 * title names the card), the held one ringed in the accent with a check in its corner, the title under it on up to two
 * lines. `tooltip` says more about a card in a kit `Tooltip` (hover, keyboard focus, a long press), never as a native
 * title alone. `className` is the grid.
 */

import { Check } from "lucide-react";
import type { KeyboardEvent, ReactNode } from "react";
import { cx } from "../../lib/format";
import { Tooltip } from "./Tooltip";

export interface ChoiceCard<V extends string> {
	value: V;
	title: ReactNode;
	hint?: ReactNode;
	icon?: ReactNode;
	/** A picture of the choice (a theme's colours), drawn in the card's frame above the title. */
	preview?: ReactNode;
	/** More about the choice, in a Tooltip on the card. */
	tooltip?: ReactNode;
	disabled?: boolean;
}

export interface ChoiceCardsProps<V extends string> {
	/** Compact swatches show only the icon, with the title as their accessible name and tooltip. */
	swatch?: boolean;
	options: readonly ChoiceCard<V>[];
	value: V | null;
	onChange: (next: V) => void;
	/** Each card carries its value in this attribute (`data-mcp-transport="stdio"`) for tests and callers. */
	optionAttr: `data-${string}`;
	/** The group's id; a `FieldLabel` names it by `aria-labelledby`. */
	id?: string;
	"aria-label"?: string;
	"aria-labelledby"?: string;
	disabled?: boolean;
	className?: string;
}

const NEXT: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

const FOCUS_RING =
	"focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-(--sc-focus-ring) disabled:cursor-not-allowed disabled:opacity-50";

export function ChoiceCards<V extends string>({
	options,
	value,
	onChange,
	optionAttr,
	swatch,
	disabled,
	className,
	...aria
}: ChoiceCardsProps<V>) {
	const enabled = options.filter(option => !disabled && !option.disabled);
	const tabStop = enabled.find(option => option.value === value)?.value ?? enabled[0]?.value;

	const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		const step = NEXT[event.key];
		if (step === undefined) return;
		const cards = Array.from(event.currentTarget.querySelectorAll<HTMLElement>("[role=radio]"));
		const at = cards.indexOf(event.target as HTMLElement);
		const origin = at >= 0 ? options[at]?.value : value;
		event.preventDefault();
		const from = enabled.findIndex(option => option.value === origin);
		const next = enabled[(from + step + enabled.length) % enabled.length];
		if (!next) return;
		cards[options.indexOf(next)]?.focus();
		if (next.value !== value) onChange(next.value);
	};

	const card = (option: ChoiceCard<V>) => {
		const checked = option.value === value;
		const button = (
			<button
				{...{ [optionAttr]: option.value }}
				aria-checked={checked}
				className={cx(
					"min-w-0 text-left transition-colors duration-(--sc-duration-fast)",
					FOCUS_RING,
					swatch
						? "group/choice flex h-10 items-center justify-center rounded-(--sc-radius-md) enabled:hover:bg-(--sc-hover)"
						: option.preview
							? "group/choice flex flex-col gap-1.5 rounded-(--sc-radius-lg) p-1"
							: cx(
									"flex flex-col items-start gap-1 rounded-(--sc-radius-lg) border px-2.5 py-2",
									checked
										? "border-(--sc-accent) bg-(--sc-selected)"
										: "border-(--sc-line) bg-transparent enabled:hover:border-(--sc-line-strong)",
								),
				)}
				disabled={disabled || option.disabled}
				key={option.value}
				onClick={() => {
					if (!checked) onChange(option.value);
				}}
				role="radio"
				tabIndex={option.value === tabStop ? 0 : -1}
				type="button"
			>
				{swatch ? (
					<>
						{option.icon}
						<span className="sr-only">{option.title}</span>
					</>
				) : option.preview ? (
					<>
						<span
							aria-hidden
							className={cx(
								"relative flex h-20 overflow-hidden rounded-(--sc-radius-md) border",
								checked
									? "border-(--sc-accent) ring-2 ring-(--sc-accent-soft)"
									: "border-(--sc-line) group-hover/choice:border-(--sc-line-strong)",
							)}
						>
							{option.preview}
							{checked && (
								<span className="absolute top-1 right-1 flex size-4 items-center justify-center rounded-(--sc-radius-full) bg-(--sc-accent) text-(--sc-accent-fg)">
									<Check className="size-(--sc-icon-sm)" />
								</span>
							)}
						</span>
						{/* A name wraps to a second line rather than cutting off: "High Contrast Light" outgrew a tablet's card. */}
						<span className="flex items-start gap-1 px-0.5 text-sc-sm leading-snug text-(--sc-text-secondary)">
							{option.icon}
							<span className="line-clamp-2 min-w-0 break-words">{option.title}</span>
						</span>
					</>
				) : (
					<span className="flex min-w-0 items-center gap-1.5 text-sc-sm font-medium text-(--sc-text)">
						{option.icon}
						{option.title}
					</span>
				)}
				{!swatch && option.hint ? (
					<span
						className={cx(
							"text-sc-xs leading-snug text-(--sc-text-muted)",
							option.preview ? "px-0.5" : undefined,
						)}
					>
						{option.hint}
					</span>
				) : null}
			</button>
		);
		const tooltip = option.tooltip ?? (swatch && option.title);
		return tooltip ? (
			<Tooltip content={tooltip} key={option.value}>
				{button}
			</Tooltip>
		) : (
			button
		);
	};

	return (
		<div {...aria} className={cx("grid", !swatch && "gap-2", className)} onKeyDown={onKeyDown} role="radiogroup">
			{options.map(card)}
		</div>
	);
}
