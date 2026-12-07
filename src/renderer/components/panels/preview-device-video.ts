/**
 * scrcpy's H.264 video of an Android device, decoded with WebCodecs onto a canvas.
 * Loaded lazily only when a device streams video (`preview-device-stream.ts`).
 */
import type { PreviewDeviceVideoPacket } from "../../../shared/preview";

const DECODE_QUEUE_MAX = 30;

export interface DeviceVideo {
	decode(packets: readonly PreviewDeviceVideoPacket[], reset: boolean): void;
	close(): void;
}

export function openDeviceVideo(
	canvas: HTMLCanvasElement,
	onSize: (width: number, height: number) => void,
	onError: (error: unknown) => void,
): DeviceVideo {
	let decoder: VideoDecoder | null = null;
	let waitingKey = true;
	let closed = false;

	const closeDecoder = () => {
		if (decoder && decoder.state !== "closed") decoder.close();
		decoder = null;
	};
	const draw = (frame: VideoFrame) => {
		try {
			if (closed) return;
			const { displayWidth: width, displayHeight: height } = frame;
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
		closeDecoder();
		decoder = new VideoDecoder({ output: draw, error: error => !closed && onError(error) });
		return decoder;
	};

	return {
		decode(packets, reset) {
			if (closed) return;
			try {
				if (reset) {
					closeDecoder();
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
							data: Uint8Array.from(atob(packet.data), ch => ch.charCodeAt(0)),
						}),
					);
				}
			} catch (error) {
				if (!closed) onError(error);
			}
		},
		close() {
			closed = true;
			closeDecoder();
		},
	};
}
