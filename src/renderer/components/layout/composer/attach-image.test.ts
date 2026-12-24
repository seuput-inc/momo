import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { attachedImage, fileToImage, IMAGE_MAX_SIDE } from "./attach-image";

/** FileReader stand-in (Node has none): `readAsDataURL` over the blob's bytes. */
class FakeFileReader {
	result: string | null = null;
	error: Error | null = null;
	onload: (() => void) | null = null;
	onerror: (() => void) | null = null;
	readAsDataURL(blob: Blob): void {
		void blob.arrayBuffer().then(buffer => {
			this.result = `data:${blob.type};base64,${Buffer.from(buffer).toString("base64")}`;
			this.onload?.();
		});
	}
}

let bitmapSize = { width: 4000, height: 2000 };
const drawn: { width: number; height: number }[] = [];
const closed = vi.fn();

class FakeOffscreenCanvas {
	constructor(
		readonly width: number,
		readonly height: number,
	) {}
	getContext() {
		return {
			imageSmoothingQuality: "low",
			drawImage: (_bitmap: unknown, _x: number, _y: number, width: number, height: number) =>
				drawn.push({ width, height }),
		};
	}
	async convertToBlob({ type }: { type: string }) {
		return new Blob([new Uint8Array([9, 9])], { type });
	}
}

beforeEach(() => {
	bitmapSize = { width: 4000, height: 2000 };
	drawn.length = 0;
	closed.mockClear();
	vi.stubGlobal("FileReader", FakeFileReader);
	vi.stubGlobal("OffscreenCanvas", FakeOffscreenCanvas);
	vi.stubGlobal(
		"createImageBitmap",
		vi.fn(async () => ({ ...bitmapSize, close: closed })),
	);
});

afterEach(() => vi.unstubAllGlobals());

describe("fileToImage", () => {
	it("scales a picture larger than the cap down to it, keeping its format", async () => {
		const image = await fileToImage(new File([new Uint8Array([1, 2, 3])], "shot.png", { type: "image/png" }));
		expect(drawn).toEqual([{ width: IMAGE_MAX_SIDE, height: IMAGE_MAX_SIDE / 2 }]);
		expect(image.content).toEqual({ type: "image", data: "CQk=", mimeType: "image/png" });
		expect(image.preview).toBe("data:image/png;base64,CQk=");
		expect(closed).toHaveBeenCalled();
	});

	it("keeps a picture that already fits, and a GIF, byte for byte", async () => {
		bitmapSize = { width: 800, height: 600 };
		const small = await fileToImage(new File([new Uint8Array([1, 2, 3])], "a.jpg", { type: "image/jpeg" }));
		expect(small.content).toEqual({ type: "image", data: "AQID", mimeType: "image/jpeg" });
		bitmapSize = { width: 4000, height: 4000 };
		const gif = await fileToImage(new File([new Uint8Array([1, 2, 3])], "a.gif", { type: "image/gif" }));
		expect(gif.content.mimeType).toBe("image/gif");
		expect(drawn).toEqual([]);
	});

	it("sends a picture as it was where the browser has no OffscreenCanvas or cannot decode it", async () => {
		vi.stubGlobal("OffscreenCanvas", undefined);
		const withoutCanvas = await fileToImage(new File([new Uint8Array([1, 2, 3])], "a.png", { type: "image/png" }));
		expect(withoutCanvas.content).toEqual({ type: "image", data: "AQID", mimeType: "image/png" });
		vi.stubGlobal("OffscreenCanvas", FakeOffscreenCanvas);
		vi.stubGlobal(
			"createImageBitmap",
			vi.fn(async () => {
				throw new Error("cannot decode");
			}),
		);
		const undecodable = await fileToImage(new File([new Uint8Array([1, 2, 3])], "b.jpg", { type: "image/jpeg" }));
		expect(undecodable.content).toEqual({ type: "image", data: "AQID", mimeType: "image/jpeg" });
		expect(drawn).toEqual([]);
	});
	it("hands a format no model takes to stock's conversion, and throws when it cannot convert", async () => {
		const asked: string[] = [];
		const toModel = async (image: { data: string; mimeType: string }) => {
			asked.push(image.mimeType);
			if (image.mimeType === "image/x-unknown") throw new Error("This picture could not be read");
			return { data: "UE5H", mimeType: "image/png" };
		};
		const heic = await fileToImage(
			new File([new Uint8Array([1, 2, 3])], "IMG.HEIC", { type: "image/heic" }),
			toModel,
		);
		expect(heic.content).toEqual({ type: "image", data: "UE5H", mimeType: "image/png" });
		expect(heic.preview).toBe("data:image/png;base64,UE5H");
		// A format models take never goes to the conversion.
		await fileToImage(new File([new Uint8Array([1, 2, 3])], "a.png", { type: "image/png" }), toModel);
		expect(asked).toEqual(["image/heic"]);
		await expect(
			fileToImage(new File([new Uint8Array([1])], "odd.x", { type: "image/x-unknown" }), toModel),
		).rejects.toThrow();
		// No conversion here (a web page): as it is, for the host to convert.
		const raw = await fileToImage(new File([new Uint8Array([1, 2, 3])], "IMG.HEIC", { type: "image/heic" }));
		expect(raw.content.mimeType).toBe("image/heic");
	});
});

describe("attachedImage", () => {
	const keep = vi.fn(async (file: File) => `/up/${file.name}`);
	beforeEach(() => {
		keep.mockClear();
		vi.stubGlobal("window", { omp: { fs: {} } });
	});

	it("keeps the file of a picture that went smaller, once, and none of one that fits", async () => {
		const large = await attachedImage(new File(["abc"], "shot.png", { type: "image/png" }), keep);
		expect(large.content).toEqual({ type: "image", data: "CQk=", mimeType: "image/png" });
		await expect(large.original).resolves.toBe("/up/shot.png");
		expect(keep).toHaveBeenCalledTimes(1);
		bitmapSize = { width: 800, height: 600 };
		const small = await attachedImage(new File(["abc"], "small.png", { type: "image/png" }), keep);
		expect(small.original).toBeUndefined();
		expect(keep).toHaveBeenCalledTimes(1);
	});

	it("attaches the picture all the same when its file does not arrive", async () => {
		keep.mockRejectedValueOnce(new Error("disk full"));
		const image = await attachedImage(new File(["abc"], "shot.png", { type: "image/png" }), keep);
		await expect(image.original).resolves.toBeUndefined();
	});

	it("packs an opaque picture past 1 MB as a JPEG and a see-through one in its own format", async () => {
		let alpha = 255;
		vi.stubGlobal(
			"OffscreenCanvas",
			class {
				constructor(
					readonly width: number,
					readonly height: number,
				) {}
				getContext() {
					return { canvas: this, drawImage() {}, getImageData: () => ({ data: [0, 0, 0, alpha] }) };
				}
				async convertToBlob({ type }: { type: string }) {
					return new Blob([new Uint8Array(type === "image/png" ? 1024 * 1024 + 1 : 10)], { type });
				}
			},
		);
		const shot = () => new File([new Uint8Array(3 * 1024 * 1024)], "shot.png", { type: "image/png" });
		expect((await attachedImage(shot(), keep)).content.mimeType).toBe("image/jpeg");
		alpha = 254;
		expect((await attachedImage(shot(), keep)).content.mimeType).toBe("image/png");
	});
});
