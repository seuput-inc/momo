import { useCallback, useEffect, useRef, useState } from "react";
import { useT } from "../../lib/i18n";
import {
	FONT_SCALE_MAX,
	FONT_SCALE_MIN,
	type HeldModifiers,
	keysByUse,
	noteKeyUse,
	readKeyUse,
	type TerminalKey,
} from "../../lib/terminal-keys";
import { Button } from "../common";

const REPEAT_DELAY_MS = 400;
const REPEAT_MS = 100;
const KEY = "min-w-(--sc-control-md) aria-pressed:bg-(--sc-selected)";

function storage(): Storage | undefined {
	try {
		return window.localStorage;
	} catch {
		return undefined;
	}
}

/**
 * Touch key bar above the soft keyboard (design §7.2): font-scale controls and a horizontally scrolling key row.
 * Keys fire on pointer-down without stealing focus; held arrows repeat; Ctrl/Alt are sticky modifiers.
 */
export function TerminalKeyBar({
	held,
	fontScale,
	disabled,
	onModifier,
	onKey,
	onFontScale,
}: {
	held: HeldModifiers;
	fontScale: number;
	disabled: boolean;
	onModifier: (modifier: "ctrl" | "alt") => void;
	onKey: (key: TerminalKey) => void;
	onFontScale: (change: "smaller" | "larger" | "reset") => void;
}) {
	const t = useT();
	const repeating = useRef<{ delay?: number; interval?: number }>({});
	const [keys] = useState(() => keysByUse(readKeyUse(storage())));
	const stop = useCallback(() => {
		window.clearTimeout(repeating.current.delay);
		window.clearInterval(repeating.current.interval);
		repeating.current = {};
	}, []);
	useEffect(() => stop, [stop]);

	const press = (key: TerminalKey) => {
		noteKeyUse(storage(), key.id);
		if (key.modifier) {
			onModifier(key.modifier);
			return;
		}
		onKey(key);
		if (!key.repeat) return;
		stop();
		repeating.current.delay = window.setTimeout(() => {
			repeating.current.interval = window.setInterval(() => onKey(key), REPEAT_MS);
		}, REPEAT_DELAY_MS);
	};

	const fontButtons = [
		{ id: "smaller", label: t("panel.terminal.fontSmaller"), text: "A−", disabled: fontScale <= FONT_SCALE_MIN },
		{
			id: "reset",
			label: t("panel.terminal.fontScale", { percent: fontScale }),
			text: `${fontScale}%`,
			cls: "tabular-nums",
		},
		{ id: "larger", label: t("panel.terminal.fontLarger"), text: "A+", disabled: fontScale >= FONT_SCALE_MAX },
	] as const;

	return (
		<div
			className="flex min-w-0 shrink-0 items-center gap-1 border-t border-(--sc-line) bg-(--sc-surface-sidebar) px-2"
			role="toolbar"
			aria-label={t("panel.terminal.keys")}
			data-terminal-keybar
		>
			<div data-terminal-keys className="flex shrink-0 items-center gap-1">
				{fontButtons.map(btn => (
					<Button
						key={btn.id}
						aria-label={btn.label}
						className={"cls" in btn ? `${KEY} ${btn.cls}` : KEY}
						variant="secondary"
						data-terminal-font={btn.id}
						disabled={"disabled" in btn ? btn.disabled : undefined}
						onClick={() => onFontScale(btn.id)}
					>
						{btn.text}
					</Button>
				))}
			</div>
			<div
				data-terminal-keys
				className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto py-1 [scrollbar-width:none]"
			>
				{keys.map(key => (
					<Button
						aria-label={key.aria ? t(key.aria) : undefined}
						aria-pressed={key.modifier ? held[key.modifier] : undefined}
						className={KEY}
						variant="secondary"
						data-terminal-key={key.id}
						disabled={disabled}
						key={key.id}
						onClick={event => {
							if (event.detail === 0) press(key);
						}}
						onKeyUp={stop}
						onMouseDown={event => event.preventDefault()}
						onPointerCancel={stop}
						onPointerDown={event => {
							event.preventDefault();
							press(key);
						}}
						onPointerLeave={stop}
						onPointerUp={stop}
					>
						{key.label}
					</Button>
				))}
			</div>
		</div>
	);
}
