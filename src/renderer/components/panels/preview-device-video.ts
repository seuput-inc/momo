/**
 * scrcpy's H.264 video of an Android device, decoded with WebCodecs and drawn onto a canvas (Orca's emulator pane
 * video). Loaded only when a device streams video (`preview-device-stream.ts`), so pages without one never fetch it.
 * The core sends Annex B access units; a key frame after a new SPS/PPS (the first, and one after each rotation)
 * carries its `codec`, which configures the decoder again: the canvas then takes the turned frame's size.
 */
import type { PreviewDeviceVideoPacket } from "../../../shared/preview";

/** Frames waiting in the decoder past which deltas are skipped until the next key frame (the page fell behind). */
const DECODE_QUEUE_MAX = 30;

export interface DeviceVideo {
	/** Decode `packets`; `reset` (packets were dropped) starts the decoder again at the next key frame. */
	decode(packets: readonly PreviewDeviceVideoPacket[], reset: boolean): void;
	close(): void;
}

function bytes(base64: string): Uint8Array {
	const raw = atob(base64);
	const out = new Uint8Array(raw.length);
	for (let at = 0; at < raw.length; at++) out[at] = raw.charCodeAt(at);
	return out;
}

/**
 * Decodes onto `canvas`, telling `onSize` each new frame size and `onError` a decoder that failed (the stream then
 * falls back to pictures).
 */
export function openDeviceVideo(
	canvas: HTMLCanvasElement,
	onSize: (width: number, height: number) => void,
	onError: (error: unknown) => void,
): DeviceVideo {
	let decoder: VideoDecoder | null = null;
	let waitingKey = true;
	let closed = false;
	const draw = (frame: VideoFrame) => {
		try {
			if (closed) return;
			const width = frame.displayWidth;
			const height = frame.displayHeight;
			if (canvas.width !== width || canvas.height !== height) {
				canvas.width = width;
				canvas.height = height;
				onSize(width, height);
			}
			canvas.getContext("2d")?.drawImage(frame, 0, 0, width, height);
		} finally {
			frame.close();
		}
	};
	const fresh = () => {
		if (decoder && decoder.state !== "closed") decoder.close();
		decoder = new VideoDecoder({
			output: draw,
			error: error => {
				if (!closed) onError(error);
			},
		});
		return decoder;
	};
	return {
		decode(packets, reset) {
			if (closed) return;
			// A decoder that throws at once (made, configured or fed) failed as one that errs later: pictures then.
			try {
				if (reset) {
					if (decoder && decoder.state !== "closed") decoder.close();
					decoder = null;
					waitingKey = true;
				}
				for (const packet of packets) {
					if (packet.codec) {
						const current = decoder && decoder.state !== "closed" ? decoder : fresh();
						current.configure({ codec: packet.codec, optimizeForLatency: true });
						waitingKey = true;
					}
					if (decoder?.state !== "configured") continue;
					if (waitingKey && !packet.key) continue;
					if (!packet.key && decoder.decodeQueueSize > DECODE_QUEUE_MAX) {
						waitingKey = true;
						continue;
					}
					waitingKey = false;
					decoder.decode(
						new EncodedVideoChunk({
							type: packet.key ? "key" : "delta",
							timestamp: packet.pts,
							data: bytes(packet.data),
						}),
					);
				}
			} catch (error) {
				if (!closed) onError(error);
			}
		},
		close() {
			closed = true;
			if (decoder && decoder.state !== "closed") decoder.close();
			decoder = null;
		},
	};
}
