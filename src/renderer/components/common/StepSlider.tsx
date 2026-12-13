/**
 * StepSlider — one of 2–8 named steps along a ladder that grows (a thinking level), picked by dragging, by a click on
 * the track or by the arrow keys.
 *
 * One `role="slider"` whose value is the step's index and whose `aria-valuetext` is the step's name; ←/↓ and →/↑ move
 * one step, Home and End jump to the ends. A key picks at once; a drag shows the step under the pointer and picks it
 * on release, so crossing five steps sends one pick; a click a script sends to a step's dot picks that step. `label`
 * is drawn above as a button that opens every step as a dense two-column list (its number, its name, the held one
 * checked): one press picks any step, the names a long ladder cannot spell under its track included, and closes the
 * list. The held step's name (or its more specific `valueLabel`) sits beside the label and `end` after
 * that (a toggle that belongs to the same value). Under the track each step has a dot; every step is named
 * while they fit (six), a longer ladder names its ends and two between, and the first and last names sit on the
 * track's edges so none is cut.
 *
 * The further the held step, the more the thumb glows and the more sparks leave it along the filled track
 * (`.omp-step-slider-*`, components.css): compositor-only loops that reduced motion takes away.
 * Each dot carries its value in `optionAttr`, and the held one `data-held`, for tests and callers.
 */

import { Check, ChevronsUpDown } from "lucide-react";
import {
	type CSSProperties,
	type KeyboardEvent,
	type PointerEvent,
	type ReactNode,
	useEffect,
	useId,
	useRef,
	useState,
} from "react";
import { cx } from "../../lib/format";
import { Button } from "./Button";
import { Popover } from "./Popover";

export interface StepSliderOption<V extends string> {
	value: V;
	label: string;
}

export interface StepSliderProps<V extends string> {
	/** The visible name, drawn above the track. */
	label: string;
	options: readonly StepSliderOption<V>[];
	/** The held step; null while none is. */
	value: V | null;
	/** A more specific readout for the held step, leaving its track and list labels short. */
	valueLabel?: string;
	onChange: (next: V) => void;
	optionAttr: `data-${string}`;
	/** The held step stands in for one the ladder does not offer: a press on it still picks it. */
	reselect?: boolean;
	/** Ends the header line, after the held step's name. */
	end?: ReactNode;
	disabled?: boolean;
	className?: string;
	/** Hooks on the root and on the label (`data-thinking-level`, `data-thinking-label`). */
	rootAttrs?: Record<`data-${string}`, string | boolean>;
	labelAttrs?: Record<`data-${string}`, string | boolean>;
}

/** The most sparks a thumb gives off, at the last step. */
const MAX_SPARKS = 6;
/** Every step is named up to this many; a longer ladder names four. */
const ALL_LABELS_MAX = 6;

/** The steps named under the track: all while they fit, else the ends and two spread between them. */
export function stepSliderLabelled(count: number): number[] {
	if (count <= ALL_LABELS_MAX) return Array.from({ length: count }, (_, index) => index);
	const last = count - 1;
	return [...new Set([0, Math.round(last / 3), Math.round((2 * last) / 3), last])];
}

const KEY_TARGET: Record<string, (index: number, last: number) => number> = {
	ArrowRight: index => index + 1,
	ArrowUp: index => index + 1,
	ArrowLeft: index => index - 1,
	ArrowDown: index => index - 1,
	PageUp: index => index + 1,
	PageDown: index => index - 1,
	Home: () => 0,
	End: (_, last) => last,
};

export function StepSlider<V extends string>({
	label,
	options,
	value,
	valueLabel,
	onChange,
	optionAttr,
	reselect,
	end,
	disabled,
	className,
	rootAttrs,
	labelAttrs,
}: StepSliderProps<V>) {
	const labelId = useId();
	const trackRef = useRef<HTMLDivElement>(null);
	/** The step under the pointer while a drag is on. */
	const [drag, setDrag] = useState<number | null>(null);
	/** A press picked on release; the click that follows it must not pick again. */
	const pointerPicked = useRef(false);
	const [listOpen, setListOpen] = useState(false);
	const listAnchor = useRef<HTMLButtonElement>(null);
	const last = options.length - 1;
	const heldIndex = options.findIndex(option => option.value === value);
	const shown = drag ?? heldIndex;
	const shownLabel = options[shown]?.value === value && valueLabel ? valueLabel : options[shown]?.label;
	const position = shown < 0 || last <= 0 ? 0 : shown / last;
	const labelled = new Set(stepSliderLabelled(options.length));

	const pick = (index: number) => {
		const next = options[Math.max(0, Math.min(last, index))];
		if (next && (next.value !== value || reselect)) onChange(next.value);
	};
	const indexAt = (clientX: number): number => {
		const box = trackRef.current?.getBoundingClientRect();
		if (!box || box.width <= 0) return Math.max(0, heldIndex);
		return Math.max(0, Math.min(last, Math.round(((clientX - box.left) / box.width) * last)));
	};
	const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
		if (disabled || event.button > 0) return;
		event.currentTarget.setPointerCapture?.(event.pointerId);
		setDrag(indexAt(event.clientX));
	};
	const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
		if (drag !== null) setDrag(indexAt(event.clientX));
	};
	const onPointerUp = (event: PointerEvent<HTMLDivElement>) => {
		if (drag === null) return;
		setDrag(null);
		pointerPicked.current = true;
		pick(indexAt(event.clientX));
	};
	/** A click with no press before it (a script's, an assistive tool's): the press already picked otherwise. */
	const onDotClick = (index: number) => {
		if (!disabled && !pointerPicked.current) pick(index);
	};
	const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		const target = KEY_TARGET[event.key];
		if (disabled || !target || event.altKey || event.ctrlKey || event.metaKey) return;
		event.preventDefault();
		// With no step held yet, the first key lands on an end instead of stepping from nowhere.
		pick(heldIndex < 0 ? (target(0, last) > 0 ? last : 0) : target(heldIndex, last));
	};

	// The list opens on the held step, not on its first row.
	useEffect(() => {
		if (!listOpen) return;
		// A task later: the popover has placed its panel by then, so the focus does not scroll the page to it.
		const timer = setTimeout(() =>
			document.querySelector<HTMLElement>('[data-step-list] [aria-selected="true"]')?.focus(),
		);
		return () => clearTimeout(timer);
	}, [listOpen]);
	/** The arrows walk the list's options (it reads down its columns); Home and End reach its ends. */
	const onListKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		const rows = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('[role="option"]'));
		const at = rows.indexOf(document.activeElement as HTMLElement);
		const perColumn = Math.ceil(rows.length / 2);
		const to =
			event.key === "ArrowDown"
				? at + 1
				: event.key === "ArrowUp"
					? at - 1
					: event.key === "ArrowRight"
						? at + perColumn
						: event.key === "ArrowLeft"
							? at - perColumn
							: event.key === "Home"
								? 0
								: event.key === "End"
									? rows.length - 1
									: null;
		if (to === null) return;
		event.preventDefault();
		rows[Math.max(0, Math.min(rows.length - 1, to))]?.focus();
	};

	const sparks = shown <= 0 ? 0 : Math.round(position * MAX_SPARKS);
	const style = { "--step-pos": position } as CSSProperties;
	return (
		<div
			className={cx("omp-step-slider flex flex-col gap-1", disabled && "opacity-50", className)}
			data-step-slider
			style={style}
			{...rootAttrs}
		>
			<div className="flex min-h-(--sc-button-sm) min-w-0 items-center gap-2">
				{/* The label opens every step as a list: one press picks any of them, wherever the thumb is. */}
				<Button
					aria-expanded={listOpen}
					aria-haspopup="listbox"
					className="-ml-2 min-w-0 gap-1! px-2! text-(--sc-text)!"
					data-step-list-trigger
					disabled={disabled}
					onClick={() => setListOpen(open => !open)}
					ref={listAnchor}
					size="sm"
					variant="ghost"
				>
					<span className="min-w-0 truncate" id={labelId} {...labelAttrs}>
						{label}
					</span>
					<ChevronsUpDown aria-hidden className="text-(--sc-text-muted)" />
				</Button>
				<Popover
					anchorRef={listAnchor}
					ariaLabel={label}
					className="p-1!"
					onClose={() => setListOpen(false)}
					open={listOpen}
					placement="top-start"
				>
					{/* Two columns read downwards, each step its number, name and, held, a check. */}
					<div
						aria-labelledby={labelId}
						className="grid grid-flow-col gap-x-1 gap-y-px"
						data-step-list
						onKeyDown={onListKeyDown}
						role="listbox"
						style={{ gridTemplateRows: `repeat(${Math.ceil(options.length / 2)}, auto)` }}
					>
						{options.map((option, index) => (
							// controls-ok: a listbox option, whose box is the row.
							<button
								aria-selected={index === heldIndex}
								className={cx(
									"omp-pressable flex h-(--sc-control-sm) min-w-28 items-center gap-2 rounded-(--sc-radius-sm) px-2 text-left text-sc-sm text-(--sc-text) hover:bg-(--sc-hover)",
									index === heldIndex && "bg-(--sc-selected) font-medium",
								)}
								data-step-list-option={option.value}
								key={option.value}
								onClick={() => {
									setListOpen(false);
									pick(index);
								}}
								role="option"
								type="button"
							>
								<span
									aria-hidden
									className="w-3 shrink-0 text-right text-sc-2xs text-(--sc-text-muted) tabular-nums"
								>
									{index + 1}
								</span>
								<span className="min-w-0 flex-1 truncate">{option.label}</span>
								<Check
									aria-hidden
									className={cx("size-(--sc-icon-sm) shrink-0", index !== heldIndex && "invisible")}
								/>
							</button>
						))}
					</div>
				</Popover>
				<span className="min-w-0 flex-1" />
				{/* The slider says its own value; this is the sighted reading of it. */}
				<span aria-hidden className="shrink-0 text-sc-sm font-medium text-(--sc-text) tabular-nums" data-step-value>
					{shownLabel}
				</span>
				{end}
			</div>
			<div
				aria-disabled={disabled || undefined}
				aria-labelledby={labelId}
				aria-orientation="horizontal"
				aria-valuemax={last}
				aria-valuemin={0}
				aria-valuenow={Math.max(0, shown)}
				aria-valuetext={shownLabel ?? ""}
				className="omp-step-slider-body"
				data-dragging={drag !== null || undefined}
				onClick={() => {
					pointerPicked.current = false;
				}}
				onKeyDown={onKeyDown}
				onPointerCancel={() => setDrag(null)}
				onPointerDown={onPointerDown}
				onPointerMove={onPointerMove}
				onPointerUp={onPointerUp}
				role="slider"
				tabIndex={disabled ? -1 : 0}
			>
				<div className="omp-step-slider-track" ref={trackRef}>
					<span className="omp-step-slider-rail" />
					<span className="omp-step-slider-fill" />
					{options.map((option, index) => (
						<span
							className="omp-step-slider-dot"
							data-held={index === heldIndex || undefined}
							data-on={index <= shown || undefined}
							key={option.value}
							onClick={() => onDotClick(index)}
							style={{ left: `${last > 0 ? (index / last) * 100 : 0}%` }}
							{...{ [optionAttr]: option.value }}
						/>
					))}
					{shown >= 0 && (
						<span className="omp-step-slider-carrier">
							{position > 0 && <span className="omp-step-slider-glow" />}
							{sparks > 0 && (
								<span className="omp-step-slider-sparks" data-step-sparks={sparks}>
									{Array.from({ length: sparks }, (_, index) => (
										<i key={index} />
									))}
								</span>
							)}
							<span className="omp-step-slider-thumb" />
						</span>
					)}
				</div>
				<div aria-hidden className="omp-step-slider-labels">
					{options.map((option, index) =>
						labelled.has(index) ? (
							<span
								data-edge={index === 0 ? "start" : index === last ? "end" : undefined}
								data-on={index === shown || undefined}
								key={option.value}
								style={index === 0 || index === last ? undefined : { left: `${(index / last) * 100}%` }}
							>
								{option.label}
							</span>
						) : null,
					)}
				</div>
			</div>
		</div>
	);
}
