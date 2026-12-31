import { type KeyboardEvent, type Ref, useImperativeHandle, useRef, useState } from "react";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { Kbd } from "../../common";

/** Alt+1..3 by physical key: macOS ⌥ composes characters, so `event.key` is no help. */
function chipIndexForCode(code: string | undefined): number | undefined {
	const match = code ? /^Digit([1-3])$/.exec(code) : null;
	return match ? Number(match[1]) - 1 : undefined;
}

export interface NextPromptChipsHandle {
	/** Move focus onto the first chip (↓ from the empty composer). */
	focusFirst(): void;
}

/** Both composers and the focused chips use the original ranking for Alt+1..3. */
export function takePromptKey(
	event: KeyboardEvent,
	candidates: readonly string[],
	onPick: (text: string) => void,
	row: NextPromptChipsHandle | null,
	touch = false,
): boolean {
	if (event.ctrlKey || event.metaKey || event.shiftKey) return false;
	if (!event.altKey && event.key === "ArrowDown" && row) {
		event.preventDefault();
		row.focusFirst();
		return true;
	}
	const index = event.altKey
		? chipIndexForCode(event.code)
		: !touch && (event.key === "Tab" || event.key === "ArrowRight")
			? 0
			: undefined;
	if (index === undefined || !candidates[index]) return false;
	event.preventDefault();
	onPick(candidates[index]);
	return true;
}

export function PromptHint({ id }: { id: string }) {
	const t = useT();
	return (
		<span className="omp-prompt-hint" id={id}>
			<Kbd shortcut="Tab / ⌥1" />
			<span className="sr-only">{t("input.suggestion.accept")}</span>
		</span>
	);
}

interface NextPromptChipsProps {
	candidates: readonly string[];
	/** A chip was chosen (click, Enter, Space, Alt+N while focused). */
	onPick(text: string): void;
	/** Esc / ↑ on a chip: back to the composer without filling it. */
	onReturn(): void;
	handleRef?: Ref<NextPromptChipsHandle>;
	/** Touch: one sideways-scrolling row with no key hints. */
	touch?: boolean;
	/**
	 * The draft is not empty (or a menu is open): the row keeps its place but is hidden and inert, so typing the first
	 * character never changes the transcript's height (the row used to unmount: the viewport grew by its 36 px).
	 */
	away?: boolean;
}

/**
 * The runner-ups (all suggestions on touch) as one row of small buttons above the composer box.
 * One tab stop (roving tabindex): ←/→ move between chips, Enter/Space/click fill
 * the composer, Esc/↑ hand focus back. Each chip truncates to a max width; its
 * full text is the title and the accessible name.
 */
export function NextPromptChips({
	candidates,
	onPick,
	onReturn,
	handleRef,
	touch = false,
	away = false,
}: NextPromptChipsProps) {
	const t = useT();
	const buttons = useRef<(HTMLButtonElement | null)[]>([]);
	const [active, setActive] = useState(0);
	const firstChip = touch ? 0 : 1;
	const visible = candidates.slice(firstChip, 3);
	const current = Math.min(active, Math.max(0, visible.length - 1));

	const focusChip = (index: number) => {
		setActive(index);
		buttons.current[index]?.focus();
	};
	useImperativeHandle(
		handleRef,
		() => ({
			focusFirst: () => {
				setActive(0);
				buttons.current[0]?.focus();
			},
		}),
		[],
	);

	const onKeyDown = (event: KeyboardEvent<HTMLElement>, index: number) => {
		if (isImeKeyEvent(event)) return;
		const plain = !event.ctrlKey && !event.metaKey && !event.shiftKey;
		if (event.altKey && plain) {
			const target = chipIndexForCode(event.code);
			const text = target === undefined ? undefined : candidates[target];
			if (text !== undefined) {
				event.preventDefault();
				onPick(text);
			}
			return;
		}
		if (!plain || event.altKey) return;
		const last = visible.length - 1;
		const next =
			event.key === "ArrowRight"
				? Math.min(last, index + 1)
				: event.key === "ArrowLeft"
					? Math.max(0, index - 1)
					: event.key === "Home"
						? 0
						: event.key === "End"
							? last
							: undefined;
		if (next !== undefined) {
			event.preventDefault();
			focusChip(next);
			return;
		}
		if (event.key === "Escape" || event.key === "ArrowUp") {
			event.preventDefault();
			event.stopPropagation();
			onReturn();
		}
	};

	if (visible.length === 0) return null;
	return (
		<div
			aria-hidden={away || undefined}
			aria-label={t("input.chips.label")}
			className="omp-next-chips"
			data-away={away || undefined}
			data-touch={touch || undefined}
			inert={away || undefined}
			role="group"
		>
			{visible.map((text, index) => (
				// controls-ok: the omp-next-chip class draws the whole control
				<button
					key={`${index}:${text}`}
					aria-keyshortcuts={touch ? undefined : `Alt+${index + 2}`}
					aria-label={t("input.chips.chip", { index: firstChip + index + 1, text })}
					className="omp-next-chip"
					data-next-chip={index}
					onClick={() => onPick(text)}
					onFocus={() => setActive(index)}
					onMouseDown={touch ? event => event.preventDefault() : undefined}
					onKeyDown={event => onKeyDown(event, index)}
					ref={element => {
						buttons.current[index] = element;
					}}
					tabIndex={index === current ? 0 : -1}
					title={touch ? undefined : text}
					type="button"
				>
					<span className="omp-next-chip-text">{text}</span>
					{!touch && <Kbd shortcut={`⌥${index + 2}`} />}
				</button>
			))}
		</div>
	);
}
