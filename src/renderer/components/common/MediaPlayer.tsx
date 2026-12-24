import { type ComponentPropsWithoutRef, useCallback } from "react";

export interface MediaPlayerProps
	extends Pick<ComponentPropsWithoutRef<"video">, "autoPlay" | "className" | "muted" | "onError"> {
	kind: "audio" | "video";
	src: string;
	/** The file's name, said by a screen reader. */
	label: string;
	/** A video's picture before it plays; with one, no byte of the file is read until then. */
	poster?: string;
	/** The poster is still being drawn: read nothing for a first frame yet. */
	posterComing?: boolean;
	/** The person opened this file: read as far ahead as the browser likes. WebKit draws no first frame from metadata. */
	opened?: boolean;
}

/**
 * The browser's own player for a file that streams (`useMediaSource`). It lets go of the file when it leaves the page:
 * a detached element keeps its decoder, its buffer and its open request until the browser collects it.
 */
export function MediaPlayer({ kind, src, label, poster, posterComing, opened, ...props }: MediaPlayerProps) {
	const hold = useCallback(
		(element: HTMLMediaElement | null) => {
			if (!element) return;
			// StrictMode takes the element away and gives the same one back.
			if (!element.hasAttribute("src")) element.src = src;
			return () => {
				element.pause();
				element.removeAttribute("src");
				element.load();
			};
		},
		[src],
	);
	const shared = {
		...props,
		"aria-label": label,
		controls: true,
		preload: poster || posterComing ? "none" : opened ? "auto" : "metadata",
		ref: hold,
		src,
		tabIndex: 0,
	};
	return kind === "audio" ? <audio {...shared} /> : <video playsInline poster={poster} {...shared} />;
}
