/**
 * A running device's screen as the core's stream (`crates/core/src/emulator/stream.rs`; Orca's scrcpy video
 * registry): scrcpy's H.264 video for an Android device where scrcpy is installed and this page can decode it
 * (`preview-device-video.ts`, loaded only then), else one picture after each one fetched. A video that ends or a
 * decoder that fails starts again as pictures; a stream that ends otherwise (the device went away) shows why and starts
 * again after `RETRY_MS`. Stopping (the panel hides or closes, another device opens) stops the core's stream, whose
 * helpers end with it, and nothing of the old stream reaches the page after that.
 */
import { type RefObject, useEffect, useRef, useState } from "react";
import type {
	PreviewDevice,
	PreviewDeviceRequest,
	PreviewDeviceResults,
	PreviewDeviceStreamUpdate,
} from "../../../shared/preview";
import type { DeviceVideo } from "./preview-device-video";

/** A stream that ended starts again after this long. */
export const RETRY_MS = 3000;

export type DevicePicture = NonNullable<PreviewDeviceStreamUpdate["frame"]>;
export interface DeviceSize {
	width: number;
	height: number;
}

export interface DeviceStreamDeps {
	device<R extends PreviewDeviceRequest>(request: R): Promise<PreviewDeviceResults[R["action"]]>;
	/** This page can decode H.264. */
	canDecode: boolean;
	/** A decoder drawing onto the page's canvas; null when there is none. */
	openVideo(onError: (error: unknown) => void): Promise<DeviceVideo | null>;
	wait(ms: number): Promise<void>;
}

export interface DeviceStreamEvents {
	mode(mode: "video" | "frames"): void;
	picture(picture: DevicePicture): void;
	display(display: DeviceSize | null): void;
	/** Why video became pictures (`scrcpy_missing`, …), or null. */
	fallback(code: string | null): void;
	/** null clears it. */
	error(error: unknown): void;
}

/** This page can decode H.264 (WKWebView and WebView2 can; an old browser on a paired phone may not). */
export function canDecodeVideo(): boolean {
	return typeof VideoDecoder === "function" && typeof EncodedVideoChunk === "function";
}

/** Streams `target`'s screen for `view` until the returned stop is called. */
export function startDeviceStream(
	target: Pick<PreviewDevice, "platform" | "id">,
	view: string,
	deps: DeviceStreamDeps,
	events: DeviceStreamEvents,
): () => void {
	let live = true;
	let stream: number | null = null;
	let video: DeviceVideo | null = null;
	let prefer: "video" | "frames" = deps.canDecode && target.platform === "android" ? "video" : "frames";
	const stopStream = () => {
		if (stream === null) return;
		const id = stream;
		stream = null;
		deps.device({ action: "streamStop", stream: id }).catch(() => undefined);
	};
	const closeVideo = () => {
		video?.close();
		video = null;
	};
	const run = async () => {
		while (live) {
			let retry = RETRY_MS;
			try {
				const started = await deps.device({
					action: "streamStart",
					platform: target.platform,
					id: target.id,
					view,
					prefer,
				});
				if (!live) {
					deps.device({ action: "streamStop", stream: started.stream }).catch(() => undefined);
					return;
				}
				stream = started.stream;
				events.display(started.display ?? null);
				events.fallback(started.fallback?.code ?? null);
				events.mode(started.mode);
				if (started.mode === "video") {
					// A decoder that fails stops this stream; the loop starts it again as pictures.
					video = await deps.openVideo(() => {
						prefer = "frames";
						closeVideo();
						stopStream();
					});
					if (!live) return;
					if (!video) {
						prefer = "frames";
						stopStream();
					}
				}
				let seq = 0;
				while (live && stream === started.stream) {
					const update = await deps.device({ action: "streamNext", stream: started.stream, after: seq });
					if (!live) return;
					if (update.ended) {
						if (started.mode === "video") prefer = "frames";
						else if (update.ended.code !== "emulator_stream_stopped")
							events.error(new Error(update.ended.message));
						if (prefer === "frames" && started.mode === "video") retry = 0;
						if (stream === started.stream) stream = null;
						break;
					}
					seq = update.seq;
					if (update.error) events.error(new Error(update.error));
					if (update.frame) {
						events.picture(update.frame);
						events.error(null);
					}
					if (update.packets?.length && video) {
						video.decode(update.packets, update.reset === true);
						events.error(null);
					}
				}
				// Stopped here for pictures (a failed decoder): start again at once.
				if (started.mode === "video" && prefer === "frames") retry = 0;
			} catch (error) {
				if (!live) return;
				// A dropped link or a stream the core no longer knows: say so, and start again.
				events.error(error);
			} finally {
				closeVideo();
				stopStream();
			}
			if (live && retry > 0) await deps.wait(retry);
		}
	};
	void run();
	return () => {
		live = false;
		closeVideo();
		stopStream();
	};
}

/**
 * The device pixel a click at `at` (0..1 across the shown screen) lands on. A picture's own pixels are the device's;
 * a video is scaled, so its click maps onto the display's size turned the way the frame is (a landscape frame of a
 * portrait display is the display turned).
 */
export function devicePoint(
	at: { x: number; y: number },
	frame: DeviceSize,
	display?: DeviceSize | null,
): { x: number; y: number } {
	let { width, height } = frame;
	if (display) {
		const turned = frame.width > frame.height !== display.width > display.height;
		width = turned ? display.height : display.width;
		height = turned ? display.width : display.height;
	}
	const clamp = (value: number, size: number) => Math.min(Math.max(Math.round(value), 0), Math.max(size - 1, 0));
	return { x: clamp(at.x * width, width), y: clamp(at.y * height, height) };
}

export interface DeviceStreamView {
	mode: "video" | "frames" | null;
	picture: DevicePicture | null;
	/** The video frame's size (the canvas's), once one was drawn. */
	videoSize: DeviceSize | null;
	display: DeviceSize | null;
	fallback: string | null;
	error: unknown;
	canvas: RefObject<HTMLCanvasElement | null>;
}

/** `device`'s screen while `active` (see `startDeviceStream`), drawn on `canvas` when it is video. */
export function useDeviceStream(device: PreviewDevice, active: boolean, view: string): DeviceStreamView {
	const canvas = useRef<HTMLCanvasElement | null>(null);
	const [mode, setMode] = useState<"video" | "frames" | null>(null);
	const [picture, setPicture] = useState<DevicePicture | null>(null);
	const [videoSize, setVideoSize] = useState<DeviceSize | null>(null);
	const [display, setDisplay] = useState<DeviceSize | null>(null);
	const [fallback, setFallback] = useState<string | null>(null);
	const [error, setError] = useState<unknown>(null);
	useEffect(() => {
		if (!active) return;
		// Another device: nothing of the last one's screen stays.
		setMode(null);
		setPicture(null);
		setVideoSize(null);
		setError(null);
		return startDeviceStream(
			{ platform: device.platform, id: device.id },
			view,
			{
				device: request => window.omp.preview.device(request),
				canDecode: canDecodeVideo(),
				openVideo: async onError => {
					const { openDeviceVideo } = await import("./preview-device-video");
					const shown = canvas.current;
					return shown
						? openDeviceVideo(shown, (width, height) => setVideoSize({ width, height }), onError)
						: null;
				},
				wait: ms => new Promise(resolve => setTimeout(resolve, ms)),
			},
			{ mode: setMode, picture: setPicture, display: setDisplay, fallback: setFallback, error: setError },
		);
	}, [active, device.platform, device.id, view]);
	return { mode, picture, videoSize, display, fallback, error, canvas };
}
