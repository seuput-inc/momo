/**
 * What one bot writes to another in a room, under a thin rule down its left. While it is being written it is one line
 * (`RoomWriting`), so the room does not grow and shrink with it; posted, it is folded to its first lines when it is
 * longer than those (`RoomFold`), with Show more at the end of the last. The lines are counted as they are laid out, so
 * a narrow window folds what a wide one shows whole. A post with attachments always starts with its words alone.
 */
import { type ReactNode, useId, useLayoutEffect, useRef, useState } from "react";
import { useT } from "../../../lib/i18n";
import { markdownPlainText } from "../../../lib/markdown-plain";
import { LinkButton } from "../../common";

/** A post of more lines than this is folded to as many (`.omp-room-fold` in components.css clamps at the same). */
export const FOLD_LINES = 2;

/**
 * The laid out lines of `box`'s words, counted no further than `max`; null where nothing is laid out. A code block's
 * bar is none of them: a folded post does not show it.
 */
function linesOf(box: HTMLElement, max: number): number | null {
	if (box.clientWidth === 0 || !box.clientHeight) return null;
	const words = document.createTreeWalker(box, NodeFilter.SHOW_TEXT);
	const range = document.createRange();
	let lines = 0;
	let bottom = Number.NEGATIVE_INFINITY;
	while (words.nextNode() && lines <= max) {
		if (!words.currentNode.textContent?.trim()) continue;
		if (words.currentNode.parentElement?.closest(".omp-code-header")) continue;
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

function FoldToggle({ open, onToggle, controls }: { open: boolean; onToggle: () => void; controls: string }) {
	const t = useT();
	return (
		<LinkButton
			aria-controls={controls}
			aria-expanded={open}
			className="shrink-0 text-sc-xs font-medium"
			data-bot-room-fold
			onClick={onToggle}
			tone="muted"
		>
			{t(open ? "bots.groups.less" : "bots.groups.more")}
		</LinkButton>
	);
}

// One observer for the mounted window. Initial delivery measures the laid-out
// text without forcing a separate synchronous layout during each row's commit.
const measurements = new Map<Element, () => void>();
let observer: ResizeObserver | undefined;

/** `startOpen`: the owner had opened it while it was written. */
export function RoomFold({
	text,
	startOpen,
	preview,
	children,
	remember,
}: {
	text: string;
	startOpen: boolean;
	/** A hand-off with attachments renders this instead until first opened, even if it has no words. */
	preview?: ReactNode;
	children: ReactNode;
	remember: (open: boolean) => void;
}) {
	const box = useRef<HTMLDivElement>(null);
	const id = useId();
	const [open, setOpen] = useState(startOpen);
	const [long, setLong] = useState(() => text.split("\n").filter(line => line.trim()).length > FOLD_LINES);
	const attached = preview !== undefined;
	const collapsible = attached || long;
	// biome-ignore lint/correctness/useExhaustiveDependencies: reobserve replaced text even at the same size
	useLayoutEffect(() => {
		const node = box.current;
		if (!node || attached) return;
		const measure = () => {
			const lines = linesOf(node, FOLD_LINES);
			if (lines !== null) setLong(lines > FOLD_LINES);
		};
		if (typeof ResizeObserver === "undefined") return measure();
		observer ??= new ResizeObserver(entries => {
			for (const entry of entries) measurements.get(entry.target)?.();
		});
		measurements.set(node, measure);
		observer.observe(node);
		return () => {
			measurements.delete(node);
			observer?.unobserve(node);
			if (!measurements.size) {
				observer?.disconnect();
				observer = undefined;
			}
		};
	}, [text, attached]);
	return (
		<div className="omp-room-aside" data-bot-room-aside>
			<div
				className="omp-room-fold omp-room-text min-h-lh"
				data-folded={(collapsible && !open) || undefined}
				id={id}
				ref={box}
			>
				{attached && !open ? preview : children}
			</div>
			{collapsible && (
				<div className={open ? undefined : "omp-room-more omp-room-text"}>
					<FoldToggle
						controls={id}
						onToggle={() => {
							remember(!open);
							setOpen(!open);
						}}
						open={open}
					/>
				</div>
			)}
		</div>
	);
}

/** As much of a text as one line can show, on the widest window. */
const LINE_CHARS = 400;

/** Words still being written: one line, which a press anywhere on it opens, or all of them (`children`). */
export function RoomWriting({
	text,
	open,
	onToggle,
	children,
}: {
	text: string;
	open: boolean;
	onToggle: () => void;
	children: ReactNode;
}) {
	const id = useId();
	return (
		<div className="omp-room-aside" data-bot-room-aside>
			<div className={open ? undefined : "omp-room-line omp-room-text"}>
				<div className={open ? undefined : "min-w-0 truncate"} data-bot-room-line={open ? undefined : true} id={id}>
					{open ? children : markdownPlainText(text.slice(0, LINE_CHARS))}
				</div>
				<FoldToggle controls={id} onToggle={onToggle} open={open} />
			</div>
		</div>
	);
}
