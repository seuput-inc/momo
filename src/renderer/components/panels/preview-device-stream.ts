/**
 * A running device's screen as the core's stream (`crates/core/src/emulator/stream.rs`):
 * scrcpy H.264 video for Android when supported, else sequential frames.
 */
import { type RefObject, useEffect, useRef, useState } from "react";
import type {
	PreviewDevice,
	PreviewDeviceRequest,
	PreviewDeviceResults,
	PreviewDeviceStreamUpdate,
} from "../../../shared/preview";
import type { DeviceVideo } from "./preview-device-video";

export const RETRY_MS = 3000;
export type DevicePicture = NonNullable<PreviewDeviceStreamUpdate["frame"]>;
export interface DeviceSize {
	width: number;
	height: number;
}

export interface DeviceStreamDeps {
	device<R extends PreviewDeviceRequest>(request: R): Promise<PreviewDeviceResults[R["action"]]>;
	canDecode: boolean;
	openVideo(onError: (error: unknown) => void): Promise<DeviceVideo | null>;
	wait(ms: number): Promise<void>;
}

export interface DeviceStreamEvents {
	mode(mode: "video" | "frames"): void;
	picture(picture: DevicePicture): void;
	display(display: DeviceSize | null): void;
	fallback(code: string | null): void;
	error(error: unknown): void;
}

export const canDecodeVideo = (): boolean =>
	typeof VideoDecoder === "function" && typeof EncodedVideoChunk === "function";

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
	const fallbackToFrames = () => {
		prefer = "frames";
		closeVideo();
		stopStream();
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
					video = await deps.openVideo(fallbackToFrames);
					if (!live) return;
					if (!video) fallbackToFrames();
				}
				let seq = 0;
				while (live && stream === started.stream) {
					const update = await deps.device({ action: "streamNext", stream: started.stream, after: seq });
					if (!live) return;
					if (update.ended) {
						if (started.mode === "video") prefer = "frames";
						else if (update.ended.code !== "emulator_stream_stopped")
							events.error(new Error(update.ended.message));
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
				if (started.mode === "video" && prefer === "frames") retry = 0;
			} catch (error) {
				if (!live) return;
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
	const clamp = (v: number, size: number) => Math.min(Math.max(Math.round(v), 0), Math.max(size - 1, 0));
	return { x: clamp(at.x * width, width), y: clamp(at.y * height, height) };
}

interface DeviceStreamState {
	mode: "video" | "frames" | null;
	picture: DevicePicture | null;
	videoSize: DeviceSize | null;
	display: DeviceSize | null;
	fallback: string | null;
	error: unknown;
}
export interface DeviceStreamView extends DeviceStreamState {
	canvas: RefObject<HTMLCanvasElement | null>;
}

const INITIAL_STATE: DeviceStreamState = {
	mode: null,
	picture: null,
	videoSize: null,
	display: null,
	fallback: null,
	error: null,
};

export function useDeviceStream(device: PreviewDevice, active: boolean, view: string): DeviceStreamView {
	const canvas = useRef<HTMLCanvasElement | null>(null);
	const [state, setState] = useState<DeviceStreamState>(INITIAL_STATE);
	useEffect(() => {
		if (!active) return;
		const patch = (next: Partial<DeviceStreamState>) => setState(prev => ({ ...prev, ...next }));
		patch({ mode: null, picture: null, videoSize: null, error: null });
		return startDeviceStream(
			{ platform: device.platform, id: device.id },
			view,
			{
				device: request => window.omp.preview.device(request),
				canDecode: canDecodeVideo(),
				openVideo: async onError => {
					const { openDeviceVideo } = await import("./preview-device-video");
					return canvas.current
						? openDeviceVideo(canvas.current, (width, height) => patch({ videoSize: { width, height } }), onError)
						: null;
				},
				wait: ms => new Promise(resolve => setTimeout(resolve, ms)),
			},
			{
				mode: mode => patch({ mode }),
				picture: picture => patch({ picture }),
				display: display => patch({ display }),
				fallback: fallback => patch({ fallback }),
				error: error => patch({ error }),
			},
		);
	}, [active, device.platform, device.id, view]);
	return { ...state, canvas };
}
