/** The line between two panes of the home repo page: drag it, or focus it and press the arrow keys. */
import { useRef } from "react";
import { PANE_LIMITS } from "../../stores/home-repo";

export function PaneDivider({
	side,
	width,
	label,
	onWidth,
}: {
	/** Which side of the line the resized pane is on. */
	side: "left" | "right";
	width: number;
	label: string;
	onWidth: (width: number) => void;
}) {
	const drag = useRef<{ x: number; width: number } | null>(null);
	const sign = side === "left" ? 1 : -1;
	return (
		<div
			aria-label={label}
			aria-orientation="vertical"
			aria-valuemax={PANE_LIMITS[side].max}
			aria-valuemin={PANE_LIMITS[side].min}
			aria-valuenow={width}
			className="omp-home-divider"
			data-home-divider={side}
			onKeyDown={event => {
				const step = event.key === "ArrowRight" ? 16 : event.key === "ArrowLeft" ? -16 : 0;
				if (!step) return;
				event.preventDefault();
				onWidth(width + step * sign);
			}}
			onPointerCancel={() => {
				drag.current = null;
			}}
			onPointerDown={event => {
				if (event.button !== 0) return;
				drag.current = { x: event.clientX, width };
				event.currentTarget.setPointerCapture(event.pointerId);
			}}
			onPointerMove={event => {
				if (drag.current) onWidth(drag.current.width + (event.clientX - drag.current.x) * sign);
			}}
			onPointerUp={() => {
				drag.current = null;
			}}
			role="separator"
			tabIndex={0}
		/>
	);
}
