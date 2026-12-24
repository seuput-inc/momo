/**
 * The viewer's reads. Text kinds go through `fs.read` (UTF-8, NUL sniff,
 * 2 MB main cap); media, PDF and the hex view through `fs.readBinary`;
 * images through `fs.readImage`. All forward the tab id so a paired host's
 * tab reads on that host.
 */
import { type DependencyList, useCallback, useEffect, useRef, useState } from "react";
import { ipcErrorCode } from "../../../../shared/ipc-error-codes";
import type { IpcFsFilePreviewResult } from "../../../../shared/ipc-types";
import { type InlineFailure, inlineFailure } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import { lastRead, rememberRead } from "../../../lib/last-read";
import { useTabsStore } from "../../../stores/tabs";
import { useLatest } from "../panel-hooks";

/** First text read; the drawer stays quick for the common small file. */
export const TEXT_PREVIEW_BYTES = 200_000;
/** Main's hard cap for `fs.read`; "Load more" asks for all of it. */
export const TEXT_FULL_BYTES = 2_000_000;
/** The hex view reads a prefix only. */
export const HEX_PREFIX_BYTES = 64 * 1024;

/** Spread-friendly trailing tabId argument that preserves call arity when `tabId` is absent. */
export const tabArg = (tabId: string | undefined): [string] | [] => (tabId ? [tabId] : []);

export type AsyncState<T> = { status: "loading" } | { status: "error"; failure: InlineFailure } | T;

/** Runs an async loader with cancellation and error translation whenever `deps` change. */
export function useAsyncLoad<T>(
	load: () => Promise<AsyncState<T>>,
	deps: DependencyList,
	fallbackKey = "filesPanel.readFailed",
): AsyncState<T> {
	const t = useT();
	const loadRef = useLatest(load);
	const [state, setState] = useState<AsyncState<T>>({ status: "loading" });
	useEffect(() => {
		let cancelled = false;
		setState({ status: "loading" });
		void loadRef.current().then(
			next => {
				if (!cancelled) setState(next);
			},
			(error: unknown) => {
				if (!cancelled) setState({ status: "error", failure: inlineFailure(error, t(fallbackKey)) });
			},
		);
		return () => {
			cancelled = true;
		};
	}, [...deps, t, fallbackKey, loadRef]);
	return state;
}

/** Runs a stable async parser over `source`, resolving to loading / error / ready. */
export function useParsed<S, T>(
	source: S,
	parse: (source: S) => Promise<T>,
	fallbackKey = "fileViewer.officeFailed",
): AsyncState<{ status: "ready"; value: T }> {
	return useAsyncLoad(
		async () => ({ status: "ready" as const, value: await parse(source) }),
		[source, parse],
		fallbackKey,
	);
}

export type TextFileState =
	| { status: "loading" }
	| { status: "error"; failure: InlineFailure }
	| { status: "binary"; size: number }
	| { status: "ready"; content: string; truncated: boolean; size: number; maxBytes: number; loadingMore: boolean };

/** A file this size or smaller is remembered (memory, this run) so reopening it paints at once. */
const REMEMBER_MAX_CHARS = 100_000;
const deviceOf = (tabId: string | undefined) => useTabsStore.getState().tabs.find(tab => tab.id === tabId)?.device;
const seenKey = (tabId: string | undefined, path: string) => `file:${tabId ?? ""}:${path}`;
const seenText = (tabId: string | undefined, path: string): TextFileState =>
	lastRead<TextFileState>(deviceOf(tabId), seenKey(tabId, path)) ?? { status: "loading" };

export function useTextFile(path: string, tabId: string | undefined): { state: TextFileState; loadMore: () => void } {
	const t = useT();
	const version = useRef(0);
	const [state, setState] = useState<TextFileState>(() => seenText(tabId, path));

	const read = useCallback(
		async (maxBytes: number) => {
			const current = ++version.current;
			try {
				const result = await window.omp.fs.read(path, maxBytes, ...tabArg(tabId));
				if (current !== version.current) return;
				if (!result.ok) throw result;
				if (result.binary) {
					setState({ status: "binary", size: result.size });
					return;
				}
				const ready: TextFileState = {
					status: "ready",
					content: result.content,
					truncated: result.truncated,
					size: result.size,
					maxBytes,
					loadingMore: false,
				};
				setState(ready);
				if (result.content.length <= REMEMBER_MAX_CHARS)
					rememberRead(deviceOf(tabId), seenKey(tabId, path), ready, false);
			} catch (error) {
				if (current === version.current) {
					setState({ status: "error", failure: inlineFailure(error, t("filesPanel.readFailed")) });
				}
			}
		},
		[path, tabId, t],
	);

	useEffect(() => {
		setState(seenText(tabId, path));
		void read(TEXT_PREVIEW_BYTES);
		return () => {
			version.current++;
		};
	}, [read, tabId, path]);

	const loadMore = useCallback(() => {
		setState(prev => (prev.status === "ready" ? { ...prev, loadingMore: true } : prev));
		void read(TEXT_FULL_BYTES);
	}, [read]);

	return { state, loadMore };
}

export type BinaryFileState = AsyncState<
	| { status: "tooLarge"; size: number; mime: string }
	| { status: "ready"; data: Uint8Array; mime: string; size: number; truncated: boolean }
>;

/** `prefixBytes` asks for a prefix (hex view); without it, files over main's cap return `tooLarge`. */
export function useBinaryFile(path: string, tabId: string | undefined, prefixBytes?: number): BinaryFileState {
	return useAsyncLoad(async () => {
		const result = await window.omp.fs.readBinary(path, prefixBytes, ...tabArg(tabId));
		if (!result.ok) {
			if (ipcErrorCode(result) === "file_too_large")
				return { status: "tooLarge", size: result.size, mime: result.mime };
			throw result;
		}
		if (result.truncated && prefixBytes === undefined)
			return { status: "tooLarge", size: result.size, mime: result.mime };
		return { status: "ready", data: result.data, mime: result.mime, size: result.size, truncated: result.truncated };
	}, [path, tabId, prefixBytes]);
}

/** A card's picture from the computer that has the file. Never turn a URL in the answer into a request of this page's. */
export function filePicture(preview: IpcFsFilePreviewResult | null | undefined): string | undefined {
	return preview?.thumbnailDataUrl?.startsWith("data:image/") ? preview.thumbnailDataUrl : undefined;
}

/** What a file's card shows without its bytes: undefined while its computer reads it, null when it cannot. */
export function useFilePreview(
	path: string,
	tabId: string | undefined,
	enabled: boolean,
): IpcFsFilePreviewResult | null | undefined {
	const [preview, setPreview] = useState<IpcFsFilePreviewResult | null>();
	useEffect(() => {
		if (!enabled) return;
		let live = true;
		setPreview(undefined);
		window.omp.fs.filePreview(path, tabId).then(
			result => {
				if (live) setPreview(result.ok ? result : null);
			},
			() => {
				if (live) setPreview(null);
			},
		);
		return () => {
			live = false;
		};
	}, [enabled, path, tabId]);
	return preview;
}

export type ImageFileState = AsyncState<
	| { status: "tooLarge"; size: number }
	| {
			status: "ready";
			src: string;
			mime: string;
			size: number;
			/** `src` is a small copy; the file's own pixels are `width` by `height` (`useFullPicture` draws them). */
			reduced: boolean;
			width?: number;
			height?: number;
	  }
>;

export function useImageFile(path: string, tabId: string | undefined): ImageFileState {
	return useAsyncLoad(async () => {
		const result = await window.omp.fs.readImage(path, tabId, true);
		if (result.ok && result.dataUrl)
			return {
				status: "ready",
				src: result.dataUrl,
				mime: result.mime ?? "",
				size: result.size,
				reduced: result.reduced === true,
				width: result.width,
				height: result.height,
			};
		if (ipcErrorCode(result) === "image_too_large") return { status: "tooLarge", size: result.size };
		throw result;
	}, [path, tabId]);
}
