/**
 * What one bot writes to another in a room: under a thin rule down its left, and folded to its first lines when it is
 * longer than those. The lines are counted as they are laid out, so a narrow window folds what a wide one shows whole.
 */
import { type ReactNode, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useT } from "../../../lib/i18n";
import { Button } from "../../common";

/** A post of more lines than this is folded to as many. */
export const FOLD_LINES = 5;

/** The laid out lines of `box`'s words, counted no further than `max`; null where nothing is laid out. */
function linesOf(box: HTMLElement, max: number): number | null {
	if (box.clientWidth === 0 || !box.clientHeight) return null;
	const words = document.createTreeWalker(box, NodeFilter.SHOW_TEXT);
	const range = document.createRange();
	let lines = 0;
	let bottom = Number.NEGATIVE_INFINITY;
	while (words.nextNode() && lines <= max) {
		if (!words.currentNode.textContent?.trim()) continue;
		range.selectNodeContents(words.currentNode);
		for (const rect of range.getClientRects()) {
			// What starts above the middle of the line before it stands on that line.
			if (rect.height === 0 || rect.top + rect.height / 2 <= bottom) continue;
			lines++;
			bottom = rect.bottom;
		}
	}
	return lines;
}

export function RoomFold({ text, children }: { text: string; children: ReactNode }) {
	const t = useT();
	const box = useRef<HTMLDivElement>(null);
	const id = useId();
	const [open, setOpen] = useState(false);
	const [long, setLong] = useState(() => text.split("\n").filter(line => line.trim()).length > FOLD_LINES);
	const measure = () => {
		const lines = box.current && linesOf(box.current, FOLD_LINES);
		if (lines !== null) setLong(lines > FOLD_LINES);
	};
	// biome-ignore lint/correctness/useExhaustiveDependencies: another text has other lines
	useLayoutEffect(measure, [text]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: it measures what is there when the width changes
	useEffect(() => {
		if (!box.current || typeof ResizeObserver === "undefined") return;
		const sized = new ResizeObserver(measure);
		sized.observe(box.current);
		return () => sized.disconnect();
	}, []);
	const folded = long && !open;
	return (
		<div className="omp-room-aside" data-bot-room-aside>
			<div className="omp-room-fold" data-folded={folded || undefined} id={id} ref={box}>
				{children}
			</div>
			{long && (
				<Button
					aria-controls={id}
					aria-expanded={open}
					className="-ml-2 mt-0.5"
					data-bot-room-fold
					onClick={() => setOpen(!open)}
					size="sm"
					variant="ghost"
				>
					{t(open ? "bots.groups.less" : "bots.groups.more")}
				</Button>
			)}
		</div>
	);
}
