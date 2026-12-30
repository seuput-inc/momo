/** Only needed after the person has handed over a file. */
import type { Dispatch, RefObject, SetStateAction } from "react";
import { UPLOAD_PART_BYTES } from "../../../../shared/ipc-types";
import type { useT } from "../../../lib/i18n";
import { overLink } from "../../../lib/outbox-delivery";
import type { ComposerStore } from "../../../stores/composer";
import { toast } from "../../../stores/toast";
import { webRuntime } from "../../../web/runtime";
import { viewerKind } from "../../panels/viewers/file-kind";
import {
	attachmentPath,
	type ComposerFileIntake,
	type ComposerFileIntakeOptions,
	fileMentionFor,
} from "./composer-files";
import { attachedImage } from "./input-area-utils";

/** Stock auto-read ceiling for a mentioned text file (`MAX_AUTO_READ_TEXT_BYTES`). */
export const MAX_INLINE_TEXT_BYTES = 5 * 1024 * 1024;
/** Bytes sniffed for a NUL to tell text from binary (stock `isProbablyBinary` reads a head too). */
const BINARY_SNIFF_BYTES = 8000;

/**
 * Documents stock reads through its read tool (markit), never as their bytes: a PDF can hold no NUL in its first
 * 8,000 bytes and would read as text. A remote tab sends them to its computer whatever their head looks like.
 */
const DOCUMENT_EXTENSIONS = new Set([
	"pdf",
	"doc",
	"docx",
	"xls",
	"xlsx",
	"ppt",
	"pptx",
	"odt",
	"ods",
	"odp",
	"rtf",
	"epub",
	"hwp",
	"hwpx",
]);

/** A file that goes by its path whatever its bytes look like: a document, or a 3D model, often plain text itself. */
function neverInline(file: File): boolean {
	return isDocument(file) || viewerKind(file.name) === "model3d";
}

function isDocument(file: File): boolean {
	const extension = /\.([^.]+)$/.exec(file.name)?.[1]?.toLowerCase();
	return file.type === "application/pdf" || (extension !== undefined && DOCUMENT_EXTENSIONS.has(extension));
}

/** An SVG is text the agent reads (a picture attachment of it is no format any provider takes). */
function attachesAsImage(file: File, options: ComposerFileIntakeOptions): boolean {
	return file.type.startsWith("image/") && file.type !== "image/svg+xml" && options.asFiles?.has(file) !== true;
}

async function readText(file: File): Promise<string | "empty" | "tooLarge" | "binary" | "unreadable"> {
	if (file.size === 0) return "empty";
	if (file.size > MAX_INLINE_TEXT_BYTES) return "tooLarge";
	try {
		const head = new Uint8Array(await file.slice(0, BINARY_SNIFF_BYTES).arrayBuffer());
		if (head.includes(0)) return "binary";
		return await file.text();
	} catch {
		return "unreadable";
	}
}

/** Sort files into image attachments, path mentions, inline texts and refusals. */
export async function intakeComposerFiles(
	files: readonly File[],
	options: ComposerFileIntakeOptions,
): Promise<ComposerFileIntake> {
	const intake: ComposerFileIntake = {
		images: [],
		paths: [],
		texts: [],
		rejected: [],
		duplicates: 0,
		get mentions() {
			return this.paths.map(path => fileMentionFor(path, ""));
		},
	};
	const seen = new Set<string>();
	for (const file of files) {
		// A file with no bytes is refused whether it has a path or not (a folder reports zero bytes: it is not a file).
		if (file.size === 0 && !options.directories?.has(file)) {
			intake.rejected.push({ name: file.name, reason: "empty" });
			continue;
		}
		if (attachesAsImage(file, options)) {
			intake.images.push(file);
			continue;
		}
		const mention = (path: string): void => {
			const target = attachmentPath(path, options.cwd);
			// The same file twice in one drop or pick is one mention.
			if (seen.has(target)) intake.duplicates++;
			else intake.paths.push(target);
			seen.add(target);
		};
		const notSent = (error: unknown): void => {
			intake.rejected.push({
				name: file.name,
				reason: "notSent",
				message: error instanceof Error ? error.message : String(error),
				...(error instanceof DOMException && error.name === "AbortError" && { cancelled: true }),
			});
		};
		// A folder on this computer cannot reach a tab running on another one (its path means nothing there).
		if (options.remote && options.directories?.has(file)) {
			intake.rejected.push({ name: file.name, reason: "remoteFolder" });
			continue;
		}
		let path: string;
		try {
			path = options.remote ? "" : await options.pathFor(file);
		} catch (error) {
			notSent(error);
			continue;
		}
		if (path) {
			mention(path);
			continue;
		}
		// No path to name it by: a document, a 3D model, a binary or an oversized file goes to the computer the tab runs on.
		const text = neverInline(file) ? "binary" : await readText(file);
		if (text === "binary" || text === "tooLarge") {
			try {
				mention(await options.sendToHost(file));
			} catch (error) {
				notSent(error);
			}
			continue;
		}
		if (text === "empty" || text === "unreadable") intake.rejected.push({ name: file.name, reason: text });
		else intake.texts.push({ name: file.name, content: text });
	}
	return intake;
}

/** Why a file the person stopped did not arrive: nothing to say about it. */
const CANCELLED = new DOMException("Stopped", "AbortError");

export async function attachComposerFiles(
	files: readonly File[],
	options: {
		cwd: string;
		directories?: ReadonlySet<File>;
		asFiles?: ReadonlySet<File>;
		mountedRef: RefObject<boolean>;
		attachDraftFiles: ComposerStore["attachFiles"];
		attachImages: ComposerStore["attachImages"];
		insertAtCaret: (text: string) => void;
		setAttachFailures: Dispatch<SetStateAction<number>>;
		runtimeTabId: string | null;
		historyDevice?: string;
		hostName: string;
		t: ReturnType<typeof useT>;
		withSendingChip: <T>(
			name: string,
			send: (onProgress: (share: number) => void) => Promise<T>,
			cancel?: () => void,
		) => Promise<T>;
	},
): Promise<void> {
	const {
		runtimeTabId,
		historyDevice,
		hostName,
		t,
		withSendingChip,
		cwd,
		mountedRef,
		attachDraftFiles,
		attachImages,
		insertAtCaret,
		setAttachFailures,
	} = options;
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

	const intake = await intakeComposerFiles(files, {
		cwd,
		pathFor: file => {
			const path = window.omp.fs.pathForFile(file);
			// This machine's own path answers at once; an upload shows its chip until it lands.
			return typeof path === "string" ? path : withSendingChip(file.name, () => path);
		},
		remote: historyDevice !== undefined,
		sendToHost,
		directories: options.directories,
		asFiles: options.asFiles,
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
		if (rejection.reason === "notSent") toast({ variant: "error", message: rejection.message ?? rejection.name });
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
		if (notImages.size > 0 && mountedRef.current)
			await attachComposerFiles([...notImages], { ...options, asFiles: notImages });
		const added = read.filter(image => image !== null);
		// The same picture twice (same bytes) is one attachment.
		if (mountedRef.current && added.length > 0) {
			const attached = attachImages(added);
			duplicates += attached.duplicates;
			if (attached.references.length) insertAtCaret(attached.references.join(" "));
		}
	}
	if (duplicates > 0) toast({ variant: "info", message: t("input.files.duplicates", { count: duplicates }) });
}
