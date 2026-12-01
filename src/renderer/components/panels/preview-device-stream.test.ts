import { describe, expect, it, vi } from "vitest";
import type {
	PreviewDeviceRequest,
	PreviewDeviceStreamStarted,
	PreviewDeviceStreamUpdate,
} from "../../../shared/preview";
import {
	type DeviceStreamDeps,
	type DeviceStreamEvents,
	devicePoint,
	startDeviceStream,
} from "./preview-device-stream";
import { type DeviceVideo, openDeviceVideo } from "./preview-device-video";

/** A core stand-in: `streamStart` answers from `starts`, each `streamNext` waits for the test to `push` an update. */
function fakeCore(starts: PreviewDeviceStreamStarted[]) {
	const calls: PreviewDeviceRequest[] = [];
	const pending: Array<(update: PreviewDeviceStreamUpdate) => void> = [];
	const waiting: Array<() => void> = [];
	const device = vi.fn(async (request: PreviewDeviceRequest): Promise<unknown> => {
		calls.push(request);
		if (request.action === "streamStart") return starts.shift() ?? { stream: 99, mode: "frames" };
		if (request.action === "streamStop") return null;
		if (request.action === "streamNext")
			return new Promise<PreviewDeviceStreamUpdate>(resolve => {
				pending.push(resolve);
				for (const wake of waiting.splice(0)) wake();
			});
		return null;
	});
	const nextAsked = async () => {
		while (pending.length === 0) await new Promise<void>(resolve => waiting.push(resolve));
	};
	return {
		calls,
		device: device as unknown as DeviceStreamDeps["device"],
		/** Answers the oldest waiting `streamNext`. */
		async push(update: PreviewDeviceStreamUpdate) {
			await nextAsked();
			pending.shift()?.(update);
			await Promise.resolve();
			await Promise.resolve();
		},
		nextAsked,
	};
}

function recorder() {
	const seen = {
		modes: [] as string[],
		pictures: [] as Array<{ width: number; height: number }>,
		errors: [] as unknown[],
		fallbacks: [] as Array<string | null>,
	};
	const events: DeviceStreamEvents = {
		mode: mode => seen.modes.push(mode),
		picture: picture => seen.pictures.push({ width: picture.width, height: picture.height }),
		display: () => undefined,
		fallback: code => seen.fallbacks.push(code),
		error: error => seen.errors.push(error),
	};
	return { seen, events };
}

const flush = async () => {
	for (let i = 0; i < 10; i++) await Promise.resolve();
};

const android = { platform: "android" as const, id: "emulator-5554" };

describe("a device's screen stream", () => {
	it("shows pictures as they come, follows a rotation, and stops the core's stream when it stops", async () => {
		const core = fakeCore([{ stream: 7, mode: "frames", fallback: { code: "scrcpy_missing", message: "" } }]);
		const { seen, events } = recorder();
		const stop = startDeviceStream(
			android,
			"panel",
			{ device: core.device, canDecode: true, openVideo: async () => null, wait: async () => undefined },
			events,
		);
		await core.push({
			seq: 1,
			frame: { png: "AA", width: 1080, height: 2400, orientation: "portrait" },
		});
		await core.push({
			seq: 2,
			frame: { png: "AA", width: 2400, height: 1080, orientation: "landscape" },
		});
		await core.nextAsked();
		expect(core.calls[0]).toEqual({
			action: "streamStart",
			platform: "android",
			id: "emulator-5554",
			view: "panel",
			prefer: "video",
		});
		expect(
			core.calls.filter(call => call.action === "streamNext").map(call => "after" in call && call.after),
		).toEqual([0, 1, 2]);
		expect(seen.pictures).toEqual([
			{ width: 1080, height: 2400 },
			{ width: 2400, height: 1080 },
		]);
		expect(seen.fallbacks).toEqual(["scrcpy_missing"]);
		stop();
		expect(core.calls.at(-1)).toEqual({ action: "streamStop", stream: 7 });
		// What the old stream still answers reaches nothing (a closed panel, another device).
		await core.push({ seq: 3, frame: { png: "AA", width: 1, height: 1, orientation: "portrait" } });
		await flush();
		expect(seen.pictures).toHaveLength(2);
		expect(core.calls.filter(call => call.action === "streamStart")).toHaveLength(1);
	});

	it("asks a Simulator, and a page that cannot decode video, for pictures", async () => {
		for (const [target, canDecode] of [
			[{ platform: "ios" as const, id: "A1B2C3D4-0000-4000-8000-00000000000A" }, true],
			[android, false],
		] as const) {
			const core = fakeCore([{ stream: 1, mode: "frames" }]);
			const stop = startDeviceStream(
				target,
				"panel",
				{ device: core.device, canDecode, openVideo: async () => null, wait: async () => undefined },
				recorder().events,
			);
			await core.nextAsked();
			expect(core.calls[0]).toMatchObject({ action: "streamStart", prefer: "frames" });
			stop();
		}
	});

	it("decodes video, and starts again as pictures when the video ends or the decoder fails", async () => {
		const core = fakeCore([
			{ stream: 1, mode: "video", display: { width: 1080, height: 2400 } },
			{ stream: 2, mode: "frames" },
		]);
		const decoded: Array<{ count: number; reset: boolean }> = [];
		let failDecoder: ((error: unknown) => void) | undefined;
		const closed = vi.fn();
		const video: DeviceVideo = {
			decode: (packets, reset) => decoded.push({ count: packets.length, reset }),
			close: closed,
		};
		const { seen, events } = recorder();
		const stop = startDeviceStream(
			android,
			"panel",
			{
				device: core.device,
				canDecode: true,
				openVideo: async onError => {
					failDecoder = onError;
					return video;
				},
				wait: async () => undefined,
			},
			events,
		);
		await core.push({
			seq: 2,
			packets: [
				{ key: true, pts: 1, codec: "avc1.64001f", data: "AA" },
				{ key: false, pts: 2, data: "AA" },
			],
			reset: false,
		});
		await core.push({ seq: 3, packets: [{ key: true, pts: 3, data: "AA" }], reset: true });
		expect(decoded).toEqual([
			{ count: 2, reset: false },
			{ count: 1, reset: true },
		]);
		// The decoder fails: this stream stops, and the next one asks for pictures at once.
		failDecoder?.(new Error("unsupported"));
		expect(closed).toHaveBeenCalled();
		expect(core.calls.at(-1)).toEqual({ action: "streamStop", stream: 1 });
		await core.push({ seq: 3, ended: { code: "emulator_stream_stopped", message: "stopped" } });
		await core.nextAsked();
		const starts = core.calls.filter(call => call.action === "streamStart");
		expect(starts.at(-1)).toMatchObject({ prefer: "frames" });
		expect(seen.modes).toEqual(["video", "frames"]);
		expect(seen.errors.filter(error => error !== null)).toEqual([]);
		stop();
	});

	it("starts again as pictures at once when the decoder throws as it is configured", async () => {
		class ThrowingDecoder {
			state = "unconfigured";
			decodeQueueSize = 0;
			configure() {
				throw new DOMException("unsupported codec", "NotSupportedError");
			}
			decode() {}
			close() {
				this.state = "closed";
			}
		}
		vi.stubGlobal("VideoDecoder", ThrowingDecoder);
		vi.stubGlobal("EncodedVideoChunk", class {});
		try {
			const core = fakeCore([
				{ stream: 1, mode: "video" },
				{ stream: 2, mode: "frames" },
			]);
			const waits: number[] = [];
			const { seen, events } = recorder();
			const stop = startDeviceStream(
				android,
				"panel",
				{
					device: core.device,
					canDecode: true,
					openVideo: async onError =>
						openDeviceVideo(
							{ width: 0, height: 0, getContext: () => null } as unknown as HTMLCanvasElement,
							() => undefined,
							onError,
						),
					wait: async ms => {
						waits.push(ms);
					},
				},
				events,
			);
			await core.push({
				seq: 1,
				packets: [{ key: true, pts: 1, codec: "avc1.64001f", data: "AA==" }],
				reset: false,
			});
			await core.nextAsked();
			expect(core.calls.filter(call => call.action === "streamStop")).toContainEqual({
				action: "streamStop",
				stream: 1,
			});
			const starts = core.calls.filter(call => call.action === "streamStart");
			expect(starts).toHaveLength(2);
			expect(starts.at(-1)).toMatchObject({ prefer: "frames" });
			expect(waits).toEqual([]);
			expect(seen.modes).toEqual(["video", "frames"]);
			expect(seen.errors.filter(error => error !== null)).toEqual([]);
			stop();
		} finally {
			vi.unstubAllGlobals();
		}
	});

	it("says why a stream ended and starts it again after a while", async () => {
		const core = fakeCore([
			{ stream: 1, mode: "frames" },
			{ stream: 2, mode: "frames" },
		]);
		const waits: number[] = [];
		const { seen, events } = recorder();
		const stop = startDeviceStream(
			android,
			"panel",
			{
				device: core.device,
				canDecode: false,
				openVideo: async () => null,
				wait: async ms => {
					waits.push(ms);
				},
			},
			events,
		);
		await core.push({ seq: 0, error: "device 'emulator-5554' not found" });
		await core.push({ seq: 0, ended: { code: "emulator_device_gone", message: "device 'emulator-5554' not found" } });
		await core.nextAsked();
		expect(seen.errors.map(error => (error instanceof Error ? error.message : error))).toEqual([
			"device 'emulator-5554' not found",
			"device 'emulator-5554' not found",
		]);
		expect(waits).toEqual([3000]);
		expect(core.calls.filter(call => call.action === "streamStart")).toHaveLength(2);
		stop();
	});
});

describe("a click on the device's screen", () => {
	it("is the picture's own pixel", () => {
		expect(devicePoint({ x: 0.5, y: 0.5 }, { width: 1080, height: 2400 })).toEqual({ x: 540, y: 1200 });
		expect(devicePoint({ x: 1.2, y: -0.1 }, { width: 1080, height: 2400 })).toEqual({ x: 1079, y: 0 });
	});

	it("maps a scaled video onto the display, turned the way the frame is", () => {
		const display = { width: 1080, height: 2400 };
		expect(devicePoint({ x: 0.25, y: 0.5 }, { width: 576, height: 1280 }, display)).toEqual({ x: 270, y: 1200 });
		// Landscape: the display turned, 2400 wide.
		expect(devicePoint({ x: 0.25, y: 0.5 }, { width: 1280, height: 576 }, display)).toEqual({ x: 600, y: 540 });
	});
});
