/**
 * Files dropped anywhere on a pane go to the box in it: a session's composer, or a bot group's. Anything that is not a
 * file is refused outright over the pane (no drop effect, never the browser's "open it"), except in a field that takes
 * text, which keeps the browser's own drop.
 */
import { type RefObject, useEffect, useRef, useState } from "react";
import { FILE_DRAG_TYPE, readFileDrag } from "../lib/file-drag";
import { webRuntime } from "../web/runtime";

/** A drag over a field that takes text keeps the browser's own drop. */
const overTextField = (event: DragEvent): boolean =>
	(event.target as Element | null)?.closest?.("textarea, input, [contenteditable]") != null;

export function useFileDrop({
	regionRef,
	pane,
	onFiles,
	onRow,
}: {
	/** The box itself. */
	regionRef: RefObject<HTMLElement | null>;
	/** The pane around it that takes the drop (a selector); the region where there is none. */
	pane: string;
	/** What was dropped; `directories`: the folders among it, which reach the page as empty files. */
	onFiles: (files: readonly File[], directories: ReadonlySet<File>) => void;
	/** Takes a row of the Files tree, by its path; without it a row is refused. */
	onRow?: (path: string) => void;
}): boolean {
	const [active, setActive] = useState(false);
	const handlers = useRef({ onFiles, onRow });
	handlers.current = { onFiles, onRow };
	useEffect(() => {
		const region = regionRef.current;
		if (!region) return;
		const target = region.closest<HTMLElement>(pane) ?? region;
		const taken = (event: DragEvent): boolean => {
			const types = Array.from(event.dataTransfer?.types ?? []);
			return types.includes("Files") || (!!handlers.current.onRow && types.includes(FILE_DRAG_TYPE));
		};
		/** dragenter/dragleave pairs fire for every child crossed: the overlay lives while any is open. */
		let depth = 0;
		const reset = () => {
			depth = 0;
			setActive(false);
		};
		const onEnter = (event: DragEvent) => {
			if (!taken(event)) return;
			depth++;
			setActive(true);
		};
		const onOver = (event: DragEvent) => {
			if (!event.dataTransfer) return;
			if (taken(event)) {
				event.preventDefault();
				event.dataTransfer.dropEffect = "copy";
			} else if (!overTextField(event)) {
				event.preventDefault();
				event.dataTransfer.dropEffect = "none";
			}
		};
		const onLeave = (event: DragEvent) => {
			if (!taken(event)) return;
			depth = Math.max(0, depth - 1);
			if (depth === 0) setActive(false);
		};
		const onDrop = (event: DragEvent) => {
			reset();
			const transfer = event.dataTransfer;
			if (!transfer) return;
			if (!taken(event)) {
				if (!overTextField(event)) event.preventDefault();
				return;
			}
			event.preventDefault();
			const row = handlers.current.onRow && readFileDrag(transfer);
			if (row) {
				handlers.current.onRow?.(row.path);
				return;
			}
			const files = Array.from(transfer.files);
			// A dropped folder reaches the page as a zero-byte file; only the drop's own entries tell it apart.
			// DataTransfer.files skips text and URI items, even when they precede a folder.
			const items = Array.from(transfer.items ?? []).filter(item => item.kind !== "string");
			const directories = new Set(
				files.filter((file, index) => {
					const entry = items[index]?.webkitGetAsEntry?.();
					// Without an entry a web page can't distinguish a dropped folder from an empty file.
					return entry?.isDirectory ?? (!!webRuntime() && !file.size);
				}),
			);
			handlers.current.onFiles(files, directories);
		};
		target.addEventListener("dragenter", onEnter);
		target.addEventListener("dragover", onOver);
		target.addEventListener("dragleave", onLeave);
		target.addEventListener("drop", onDrop);
		// A drag that ends elsewhere (Esc, dropped outside the window) sends no leave for the last element.
		window.addEventListener("dragend", reset);
		window.addEventListener("blur", reset);
		return () => {
			target.removeEventListener("dragenter", onEnter);
			target.removeEventListener("dragover", onOver);
			target.removeEventListener("dragleave", onLeave);
			target.removeEventListener("drop", onDrop);
			window.removeEventListener("dragend", reset);
			window.removeEventListener("blur", reset);
		};
	}, [regionRef, pane]);
	return active;
}
