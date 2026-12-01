import { afterEach, describe, expect, it, vi } from "vitest";
import { openDeviceVideo } from "./preview-device-video";

/** WebCodecs stand-ins: what was configured and decoded, and a way to hand out a decoded frame. */
function fakeWebCodecs(throws: { configure?: boolean; decode?: boolean; construct?: boolean } = {}) {
	const made: FakeDecoder[] = [];
	class FakeDecoder {
		state: "unconfigured" | "configured" | "closed" = "unconfigured";
		decodeQueueSize = 0;
		configured: string[] = [];
		chunks: Array<{ type: string; timestamp: number; bytes: number[] }> = [];
		constructor(readonly init: { output: (frame: unknown) => void; error: (error: unknown) => void }) {
			if (throws.construct) throw new TypeError("no decoder");
			made.push(this);
		}
		configure(config: { codec: string }) {
			if (throws.configure) throw new DOMException("unsupported codec", "NotSupportedError");
			this.state = "configured";
			this.configured.push(config.codec);
		}
		decode(chunk: { type: string; timestamp: number; data: Uint8Array }) {
			if (throws.decode) throw new DOMException("bad chunk", "DataError");
			this.chunks.push({ type: chunk.type, timestamp: chunk.timestamp, bytes: [...chunk.data] });
		}
		close() {
			this.state = "closed";
		}
	}
	class FakeChunk {
		type: string;
		timestamp: number;
		data: Uint8Array;
		constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
			this.type = init.type;
			this.timestamp = init.timestamp;
			this.data = init.data;
		}
	}
	vi.stubGlobal("VideoDecoder", FakeDecoder);
	vi.stubGlobal("EncodedVideoChunk", FakeChunk);
	return made;
}

afterEach(() => {
	vi.unstubAllGlobals();
});

function canvas() {
	const drawn: Array<[number, number]> = [];
	return {
		width: 0,
		height: 0,
		drawn,
		getContext: () => ({
			drawImage: (_frame: unknown, _x: number, _y: number, width: number, height: number) =>
				drawn.push([width, height]),
		}),
	};
}

describe("a device's H.264 video", () => {
	it("configures at each config, skips deltas until a key frame and draws each frame at its size", () => {
		const made = fakeWebCodecs();
		const shown = canvas();
		const sizes: Array<[number, number]> = [];
		const video = openDeviceVideo(
			shown as unknown as HTMLCanvasElement,
			(width, height) => sizes.push([width, height]),
			() => undefined,
		);
		// Before any config nothing can be decoded.
		video.decode([{ key: false, pts: 0, data: "AQ==" }], false);
		expect(made).toHaveLength(0);
		video.decode(
			[
				{ key: true, pts: 1, codec: "avc1.64001f", data: "AAAAAWc=" },
				{ key: false, pts: 2, data: "Ag==" },
			],
			false,
		);
		expect(made[0].configured).toEqual(["avc1.64001f"]);
		expect(made[0].chunks.map(chunk => [chunk.type, chunk.timestamp])).toEqual([
			["key", 1],
			["delta", 2],
		]);
		expect(made[0].chunks[0].bytes).toEqual([0, 0, 0, 1, 0x67]);
		const frame = (width: number, height: number) => ({ displayWidth: width, displayHeight: height, close: vi.fn() });
		const portrait = frame(576, 1280);
		made[0].init.output(portrait);
		expect(portrait.close).toHaveBeenCalled();
		// The device turns: a new config, then a landscape frame resizes the canvas.
		video.decode([{ key: true, pts: 3, codec: "avc1.64001f", data: "AA==" }], false);
		expect(made[0].configured).toHaveLength(2);
		made[0].init.output(frame(1280, 576));
		expect(sizes).toEqual([
			[576, 1280],
			[1280, 576],
		]);
		expect([shown.width, shown.height]).toEqual([1280, 576]);
		expect(shown.drawn.at(-1)).toEqual([1280, 576]);
	});

	it("starts again at a key frame after a reset and closes its decoder", () => {
		const made = fakeWebCodecs();
		const video = openDeviceVideo(
			canvas() as unknown as HTMLCanvasElement,
			() => undefined,
			() => undefined,
		);
		video.decode([{ key: true, pts: 1, codec: "avc1.42c01e", data: "AA==" }], false);
		video.decode(
			[
				{ key: false, pts: 5, data: "AA==" },
				{ key: true, pts: 6, codec: "avc1.42c01e", data: "AA==" },
			],
			true,
		);
		expect(made[0].state).toBe("closed");
		expect(made[1].chunks.map(chunk => chunk.timestamp)).toEqual([6]);
		// A page that fell behind skips deltas until the next key frame.
		made[1].decodeQueueSize = 100;
		video.decode(
			[
				{ key: false, pts: 7, data: "AA==" },
				{ key: true, pts: 8, data: "AA==" },
			],
			false,
		);
		expect(made[1].chunks.map(chunk => chunk.timestamp)).toEqual([6, 8]);
		video.close();
		expect(made[1].state).toBe("closed");
		const draws = canvas();
		made[1].init.output({ displayWidth: 1, displayHeight: 1, close: vi.fn() });
		expect(draws.drawn).toEqual([]);
	});

	it("tells a decoder that throws at once as a failed decoder, and decodes nothing after it", () => {
		for (const [throws, data] of [
			[{ construct: true }, "AA=="],
			[{ configure: true }, "AA=="],
			[{ decode: true }, "AA=="],
			[{}, "not base64!"],
		] as const) {
			const made = fakeWebCodecs(throws);
			const errors: unknown[] = [];
			const video = openDeviceVideo(
				canvas() as unknown as HTMLCanvasElement,
				() => undefined,
				error => errors.push(error),
			);
			expect(() => video.decode([{ key: true, pts: 1, codec: "avc1.42c01e", data }], false)).not.toThrow();
			expect(errors, JSON.stringify(throws)).toHaveLength(1);
			// A closed video (the stream fell back to pictures) neither decodes nor tells again.
			video.close();
			video.decode([{ key: true, pts: 2, codec: "avc1.42c01e", data }], false);
			expect(errors).toHaveLength(1);
			expect(made.every(decoder => decoder.state === "closed")).toBe(true);
			vi.unstubAllGlobals();
		}
	});
});
