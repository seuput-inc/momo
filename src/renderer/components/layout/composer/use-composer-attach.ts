/**
 * Attaching files to the composer: the + menu's file chooser, drops on the session pane and clipboard files all
 * go through {@link ComposerAttach.attachFiles} (composer-files.ts decides what each file becomes).
 */
import type { ChangeEvent, RefObject } from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import { UPLOAD_PART_BYTES } from "../../../../shared/ipc-types";
import { FILE_DRAG_TYPE, readFileDrag } from "../../../lib/file-drag";
import { trackFilePick } from "../../../lib/file-pick";
import { useT } from "../../../lib/i18n";
import { overLink } from "../../../lib/outbox-delivery";
import { useComposerStore } from "../../../stores/composer";
import { useHostView } from "../../../stores/remote";
import { toast } from "../../../stores/toast";
import { webRuntime } from "../../../web/runtime";
import { intakeComposerFiles } from "./composer-files";
import { attachedImage } from "./input-area-utils";

/** A file on its way to the computer, shown as a chip until it lands. */
export interface SendingFile {
	id: number;
	name: string;
	/** How much of it has landed, 0 to 1; absent for one that goes whole. */
	share?: number;
	/** Stops it. A web page's upload to its own host has none. */
	cancel?: () => void;
}

export interface ComposerAttach {
	/** The hidden `<input type="file">` the chooser opens. */
	fileInputRef: RefObject<HTMLInputElement | null>;
	/** The hidden input's `onChange`: its pick goes in, and the tracked pick ends once it landed. */
	onFilesPicked: (event: ChangeEvent<HTMLInputElement>) => void;
	/** Open the browser's file chooser (`accept`: what it offers; none = any file), its pick tracked until it lands. */
	openFilePicker: (accept?: string) => void;
	attachFiles: (files: readonly File[], options?: { directories?: ReadonlySet<File> }) => Promise<void>;
	sendingFiles: readonly SendingFile[];
	/** Files were handed over and have not all landed in the draft: a send waits for them. */
	attaching: boolean;
	/** How many files so far did not make it: a send that waited for one of them does not go. */
	attachFailures: number;
	/** Files are dragged over the session pane: the composer shows its drop overlay. */
	dragActive: boolean;
}

/** Why a file the person stopped did not arrive: nothing to say about it. */
const CANCELLED = new DOMException("Stopped", "AbortError");

/** Whether a drag carries files (or a Files-tree row), not text or a link. */
const draggingFiles = (event: DragEvent): boolean => {
	const types = Array.from(event.dataTransfer?.types ?? []);
	return types.includes("Files") || types.includes(FILE_DRAG_TYPE);
};

/** A drag over a field that takes text keeps the browser's own drop. */
const overTextField = (event: DragEvent): boolean =>
	(event.target as Element | null)?.closest?.("textarea, input, [contenteditable]") != null;

export function useComposerAttach({
	cwd,
	historyDevice,
	runtimeTabId,
	mountedRef,
	insertAtCaret,
	textareaRef,
	regionRef,
}: {
	cwd: string;
	/** The paired device this tab runs on; undefined on this computer. */
	historyDevice: string | undefined;
	runtimeTabId: string | null;
	mountedRef: RefObject<boolean>;
	/** Splice text in at the caret, space-separated from its neighbours. */
	insertAtCaret: (insert: string) => void;
	/** The field: it takes focus when an attach is done, and keeps its selection. */
	textareaRef: RefObject<HTMLTextAreaElement | null>;
	/** The composer's own region: a drop anywhere in its session pane (the transcript included) lands here. */
	regionRef: RefObject<HTMLElement | null>;
}): ComposerAttach {
	const t = useT();
	const attachDraftFiles = useComposerStore(s => s.attachFiles);
	const attachImages = useComposerStore(s => s.attachImages);
	const fileInputRef = useRef<HTMLInputElement>(null);
	/** Ends the file pick in flight (lib/file-pick.ts) once its files landed in the composer. */
	const endPickRef = useRef<(() => void) | null>(null);
	const [sendingFiles, setSendingFiles] = useState<SendingFile[]>([]);
	const sendingFileId = useRef(0);
	const [attachingCount, setAttachingCount] = useState(0);
	const [attachFailures, setAttachFailures] = useState(0);
	const [dragActive, setDragActive] = useState(false);
	const hostName = useHostView(historyDevice)?.name ?? historyDevice ?? "";

	/** Shows a file's chip while `send` runs, whatever it ends with. */
	const withSendingChip = <T>(
		name: string,
		send: (onProgress: (share: number) => void) => Promise<T>,
		cancel?: () => void,
	): Promise<T> => {
		const id = ++sendingFileId.current;
		setSendingFiles(previous => [...previous, { id, name, cancel }]);
		const onProgress = (share: number) => {
			if (mountedRef.current)
				setSendingFiles(previous => previous.map(entry => (entry.id === id ? { ...entry, share } : entry)));
		};
		return send(onProgress).finally(() => {
			if (mountedRef.current) setSendingFiles(previous => previous.filter(entry => entry.id !== id));
		});
	};

	/**
	 * A file the tab's computer cannot read by a path (a remote tab's .docx, PDF or large file; a local tab's pasted
	 * one) goes to the computer the tab runs on, this one included; its path there is the mention.
	 */
	const sendToHost = async (file: File): Promise<string> => {
		const local = historyDevice === undefined;
		const reason = (key: Parameters<typeof t>[0], extra: Record<string, string> = {}) =>
			new Error(t(key, { name: file.name, device: hostName, ...extra }));
		const failed = local ? "input.files.localFailed" : "input.files.hostFailed";
		if (!runtimeTabId) throw reason(failed, { reason: "no tab" });
		const stop = new AbortController();
		const result = await withSendingChip(
			file.name,
			onProgress => window.omp.fs.uploadToHost(runtimeTabId, file, { onProgress, signal: stop.signal }),
			// Only a file of several parts has a moment to stop at.
			file.size > UPLOAD_PART_BYTES && !webRuntime() ? () => stop.abort(CANCELLED) : undefined,
		);
		if (result.ok && result.path) return result.path;
		if (result.code === "disk_full") throw reason(local ? "input.files.localDiskFull" : "input.files.hostDiskFull");
		// Only a Momo from before files of any size still has a limit.
		if (result.code === "file_too_large" && !local) throw reason("input.files.hostTooLarge");
		if (result.code === "upload_refused")
			throw reason(local ? "input.files.localRefused" : "input.files.hostRefused");
		if (result.code === "unsupported" && !local) throw reason("input.files.remoteBinary");
		throw reason(failed, { reason: result.error ?? "" });
	};

	/**
	 * The full picture behind a smaller copy, on the tab's computer; its chip never shows (the picture is attached).
	 * One the link cut, or that was attached while it was down, goes again once it is back.
	 */
	const keepOriginal = async (file: File): Promise<string> => {
		const send = async () => {
			const path = historyDevice === undefined ? await window.omp.fs.pathForFile(file) : "";
			if (path) return path;
			if (!runtimeTabId) throw new Error("no tab");
			const result = await window.omp.fs.uploadToHost(runtimeTabId, file);
			if (!result.path) throw result;
			return result.path;
		};
		return overLink(runtimeTabId, send);
	};

	/**
	 * Picker, drop and clipboard files (composer-files.ts): images attach, other
	 * files and folders become `@path` mentions stock reads at send time (PDF and
	 * Office through its read tool), and a file this tab's machine cannot reach by
	 * path goes in as its text; the rest are refused with a reason. A file that is
	 * already attached (the same path in the draft, the same picture bytes) is not
	 * added twice. On a web page the path is the file's upload on the computer: a
	 * chip shows each one on its way, and one that failed says why. Settles once
	 * everything has landed, with the field focused.
	 */
	const attachFiles = async (
		files: readonly File[],
		options?: { directories?: ReadonlySet<File>; asFiles?: ReadonlySet<File> },
	): Promise<void> => {
		if (files.length === 0) return;
		setAttachingCount(count => count + 1);
		try {
			const intake = await intakeComposerFiles(files, {
				cwd,
				pathFor: file => {
					const path = window.omp.fs.pathForFile(file);
					// This machine's own path answers at once; an upload shows its chip until it lands.
					return typeof path === "string" ? path : withSendingChip(file.name, () => path);
				},
				remote: historyDevice !== undefined,
				sendToHost,
				directories: options?.directories,
				asFiles: options?.asFiles,
			});
			if (!mountedRef.current) return;
			let duplicates = intake.duplicates + attachDraftFiles([...intake.paths, ...intake.texts]);
			const reasons = {
				empty: "input.files.empty",
				unreadable: "input.files.unreadable",
				remoteFolder: "input.files.remoteFolder",
			} as const;
			if (intake.rejected.length > 0) setAttachFailures(count => count + intake.rejected.length);
			for (const rejection of intake.rejected) {
				if (rejection.cancelled) continue;
				if (rejection.reason === "notSent")
					toast({ variant: "error", message: rejection.message ?? rejection.name });
				else
					toast({
						variant: "warning",
						message: t(reasons[rejection.reason], { name: rejection.name, device: hostName }),
					});
			}
			if (intake.images.length > 0) {
				// A picture that cannot be read as one here (HEIC in Chromium, a damaged file) is attached as a file.
				const notImages = new Set<File>();
				const read = await Promise.all(
					intake.images.map(file =>
						attachedImage(file, keepOriginal).then(
							// The name lets a picture a saved draft lost be attached again in its place.
							image => ({ ...image, name: file.name }),
							() => {
								notImages.add(file);
								return null;
							},
						),
					),
				);
				if (notImages.size > 0 && mountedRef.current) await attachFiles([...notImages], { asFiles: notImages });
				const added = read.filter(image => image !== null);
				// The same picture twice (same bytes) is one attachment.
				if (mountedRef.current && added.length > 0) {
					const attached = attachImages(added);
					duplicates += attached.duplicates;
					if (attached.references.length) insertAtCaret(attached.references.join(" "));
				}
			}
			if (duplicates > 0) toast({ variant: "info", message: t("input.files.duplicates", { count: duplicates }) });
		} finally {
			if (mountedRef.current) setAttachingCount(count => count - 1);
			// However the files went in, typing goes on in the field (the picker's button kept focus otherwise).
			if (mountedRef.current) textareaRef.current?.focus();
		}
	};

	const openFilePicker = useCallback(() => {
		const input = fileInputRef.current;
		if (!input) return;
		endPickRef.current?.();
		endPickRef.current = trackFilePick(input);
		input.click();
	}, []);

	const onFilesPicked = (event: ChangeEvent<HTMLInputElement>) => {
		const files = Array.from(event.target.files ?? []);
		const endPick = endPickRef.current;
		endPickRef.current = null;
		event.target.value = "";
		void attachFiles(files).finally(() => endPick?.());
	};

	// Files dropped on the session pane (the transcript, the composer's padding and the box alike) go through
	// attachFiles like a paste; a Files tree row attaches by path (C42); a folder becomes its path. Anything
	// that is not a file is refused outright over the pane (no drop effect, never the browser's "open it"), except
	// in a field that takes text, which keeps the browser's own drop.
	const attachRef = useRef(attachFiles);
	attachRef.current = attachFiles;
	useEffect(() => {
		const region = regionRef.current;
		if (!region) return;
		const pane = region.closest<HTMLElement>(".omp-session-pane") ?? region;
		/** dragenter/dragleave pairs fire for every child crossed: the overlay lives while any is open. */
		let depth = 0;
		const reset = () => {
			depth = 0;
			setDragActive(false);
		};
		const onEnter = (event: DragEvent) => {
			if (!draggingFiles(event)) return;
			depth++;
			setDragActive(true);
		};
		const onOver = (event: DragEvent) => {
			if (!event.dataTransfer) return;
			if (draggingFiles(event)) {
				event.preventDefault();
				event.dataTransfer.dropEffect = "copy";
			} else if (!overTextField(event)) {
				event.preventDefault();
				event.dataTransfer.dropEffect = "none";
			}
		};
		const onLeave = (event: DragEvent) => {
			if (!draggingFiles(event)) return;
			depth = Math.max(0, depth - 1);
			if (depth === 0) setDragActive(false);
		};
		const onDrop = (event: DragEvent) => {
			reset();
			const transfer = event.dataTransfer;
			if (!transfer) return;
			if (!draggingFiles(event)) {
				if (!overTextField(event)) event.preventDefault();
				return;
			}
			event.preventDefault();
			const row = readFileDrag(transfer);
			if (row) {
				attachDraftFiles([row.path]);
				textareaRef.current?.focus();
				return;
			}
			const files = Array.from(transfer.files);
			// A dropped folder reaches the page as a zero-byte file; only the drop's own entries tell it apart.
			const directories = new Set(
				files.filter((_, index) => transfer.items?.[index]?.webkitGetAsEntry?.()?.isDirectory === true),
			);
			void attachRef.current(files, { directories });
		};
		pane.addEventListener("dragenter", onEnter);
		pane.addEventListener("dragover", onOver);
		pane.addEventListener("dragleave", onLeave);
		pane.addEventListener("drop", onDrop);
		// A drag that ends elsewhere (Esc, dropped outside the window) sends no leave for the last element.
		window.addEventListener("dragend", reset);
		window.addEventListener("blur", reset);
		return () => {
			pane.removeEventListener("dragenter", onEnter);
			pane.removeEventListener("dragover", onOver);
			pane.removeEventListener("dragleave", onLeave);
			pane.removeEventListener("drop", onDrop);
			window.removeEventListener("dragend", reset);
			window.removeEventListener("blur", reset);
		};
	}, [regionRef, attachDraftFiles, textareaRef]);

	return {
		fileInputRef,
		onFilesPicked,
		openFilePicker,
		attachFiles,
		sendingFiles,
		attaching: attachingCount > 0,
		attachFailures,
		dragActive,
	};
}
