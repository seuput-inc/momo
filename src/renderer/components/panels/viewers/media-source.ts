/**
 * Where a player, or the full-size view of a large picture, gets its file, for the Files viewer and the chat alike:
 * `fs.mediaStream`'s URL, on this computer or on the paired host the tab runs on (fs.readBinary's roots, audio, video
 * and pictures only). It answers range requests, so a file of any size plays and seeks without its bytes in the
 * renderer. A host too old to read a range sends the whole file through `fs.readBinary` into a blob, under its cap.
 * One source per tab and file is shared by every element showing it and released when the last one unmounts.
 */
import { useEffect, useState } from "react";
import { ipcErrorCode } from "../../../../shared/ipc-error-codes";
import { tabArg } from "./use-file-read";

export type MediaKind = "audio" | "video" | "image";

export type MediaSource =
	| { status: "ready"; url: string; mime: string; size: number }
	| { status: "tooLarge"; size: number; mime: string }
	| { status: "unavailable"; error: unknown };

export type MediaSourceState = MediaSource | { status: "idle" } | { status: "loading" };

const sources = new Map<string, { refs: number; load: Promise<MediaSource> }>();

async function loadMedia(path: string, tabId: string | undefined, kind: MediaKind): Promise<MediaSource> {
	try {
		const stream = await window.omp.fs.mediaStream(path, ...tabArg(tabId));
		if (stream.ok) return { status: "ready", url: stream.url, mime: stream.mime, size: stream.size };
		if (ipcErrorCode(stream) !== "remote_path_native") return { status: "unavailable", error: stream };
		const read = tabId
			? await window.omp.fs.readBinary(path, undefined, tabId)
			: await window.omp.fs.readBinary(path);
		if (!read.ok) {
			return ipcErrorCode(read) === "file_too_large"
				? { status: "tooLarge", size: read.size, mime: read.mime }
				: { status: "unavailable", error: read };
		}
		// IPC structured clone always backs the bytes with a plain ArrayBuffer, never a shared one.
		const bytes = read.data as Uint8Array<ArrayBuffer>;
		const mime = /^(?:audio|video|image)\//.test(read.mime) ? read.mime : `${kind}/*`;
		return { status: "ready", url: URL.createObjectURL(new Blob([bytes], { type: mime })), mime, size: read.size };
	} catch (error) {
		return { status: "unavailable", error };
	}
}

function release(key: string): void {
	const shared = sources.get(key);
	if (!shared || --shared.refs > 0) return;
	sources.delete(key);
	void shared.load.then(source => {
		if (source.status !== "ready") return;
		if (source.url.startsWith("blob:")) URL.revokeObjectURL(source.url);
		else window.omp.fs.releaseMediaStream(source.url);
	});
}

/** The element's source once `enabled` (lazy players pass false until they near the viewport). */
export function useMediaSource(
	path: string,
	tabId: string | undefined,
	kind: MediaKind,
	enabled = true,
): MediaSourceState {
	const [state, setState] = useState<MediaSourceState>({ status: enabled ? "loading" : "idle" });
	useEffect(() => {
		if (!enabled) return;
		let live = true;
		const key = `${tabId ?? ""}\0${path}`;
		let shared = sources.get(key);
		if (shared) shared.refs += 1;
		else {
			shared = { refs: 1, load: loadMedia(path, tabId, kind) };
			sources.set(key, shared);
		}
		setState({ status: "loading" });
		void shared.load.then(source => {
			if (live) setState(source);
		});
		return () => {
			live = false;
			release(key);
		};
	}, [enabled, path, tabId, kind]);
	return state;
}

/**
 * The full picture behind a small copy (`reduced`), once it can be drawn: undefined until then, and for good when its
 * computer cannot give it, so the copy stays. The page holds the decoded original only while this is mounted.
 */
export function useFullPicture(path: string | undefined, tabId: string | undefined): string | undefined {
	const source = useMediaSource(path ?? "", tabId, "image", path !== undefined);
	const url = path !== undefined && source.status === "ready" ? source.url : undefined;
	const [drawable, setDrawable] = useState<string>();
	useEffect(() => {
		if (!url) return;
		const image = new Image();
		image.src = url;
		image.decode().then(
			() => setDrawable(url),
			() => undefined,
		);
		return () => {
			image.src = "";
		};
	}, [url]);
	return drawable === url ? url : undefined;
}
