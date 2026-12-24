import { parseHTML } from "linkedom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { copyImage, saveImage } from "./image-actions";
import { svgDataUrl } from "./svg-preview";

const save = vi.fn();
const fetch = vi.fn();

function displayed(src: string, naturalHeight = 16): HTMLImageElement {
	const image = parseHTML("<html></html>").document.createElement("img");
	image.src = src;
	return Object.defineProperties(image, {
		complete: { value: true },
		naturalWidth: { value: 32 },
		naturalHeight: { value: naturalHeight },
	});
}

beforeEach(() => {
	vi.stubGlobal("window", { omp: { system: { saveImage: save.mockResolvedValue({ saved: true }) } } });
	vi.stubGlobal("fetch", fetch.mockRejectedValue(new TypeError("Failed to fetch")));
});

afterEach(() => {
	vi.unstubAllGlobals();
	vi.resetAllMocks();
});

describe("image actions under the desktop and phone connect-src policy", () => {
	it("saves the file behind a small copy where the person picks, without its bytes in the page", async () => {
		const saveCopy = vi.fn().mockResolvedValue({ ok: true, savedTo: "/d/shot.png" });
		vi.stubGlobal("window", { omp: { fs: { saveCopy }, system: { saveImage: save } } });
		const context = { path: "/up/shot.png", tabId: "host", reduced: true };
		await expect(saveImage("data:image/jpeg;base64,AQ==", "shot", context)).resolves.toEqual({ saved: true });
		expect(saveCopy).toHaveBeenCalledWith("/up/shot.png", "host");
		expect(save).not.toHaveBeenCalled();
		saveCopy.mockResolvedValueOnce({ ok: false, cancelled: true });
		await expect(saveImage("data:image/jpeg;base64,AQ==", "shot", context)).resolves.toEqual({ saved: false });
		expect(save).not.toHaveBeenCalled();
	});

	it("saves the copy the page holds when the file behind it is gone", async () => {
		const failed = async () => ({ ok: false, code: "file_not_found" });
		vi.stubGlobal("window", { omp: { fs: { saveCopy: failed, readImage: failed }, system: { saveImage: save } } });
		await saveImage("data:image/jpeg;base64,AQ==", "shot", { path: "/up/shot.jpg", tabId: null, reduced: true });
		expect(save).toHaveBeenCalledWith("shot.jpg", "image/jpeg", "AQ==");
	});

	it.each(["data:image/png; base64,AQ==", "  data:image/png;charset=utf-8;  BASE64  ,AQ==  "])(
		"decodes the base64 flag with whitespace in %s",
		async src => {
			await saveImage(src, "shot.png");
			expect(save).toHaveBeenCalledWith("shot.png", "image/png", "AQ==");
			expect(fetch).not.toHaveBeenCalled();
		},
	);

	it("keeps literal SVG percentages while decoding escaped UTF-8 in the same image", async () => {
		const svg = '<svg width="100%"><text>그림 + 50%</text></svg>';
		await saveImage(`data:image/svg+xml,${svg.replace("그림", encodeURIComponent("그림"))}`, "label.svg");
		expect(save).toHaveBeenCalledWith("label.svg", "image/svg+xml", Buffer.from(svg).toString("base64"));
		expect(fetch).not.toHaveBeenCalled();
	});

	it("preserves SVG text when the escapes cannot be decoded as UTF-8", async () => {
		const svg = "<svg><text>%FF</text></svg>";
		await saveImage(`data:image/svg+xml,${svg}`, "label.svg");
		expect(save).toHaveBeenCalledWith("label.svg", "image/svg+xml", Buffer.from(svg).toString("base64"));
	});

	it.each(["!!", "%FF", "100%"])("reports malformed base64 %s as an unsupported image", async body => {
		await expect(saveImage(`data:image/png;base64,${body}`, "broken.png")).rejects.toThrow("unsupported_image");
		expect(save).not.toHaveBeenCalled();
	});

	it("saves both base64 and UTF-8 figure bytes without a request", async () => {
		await saveImage("data:image/jpeg;BASE64,%2F9j%2F", "photo.jpg");
		expect(save).toHaveBeenCalledWith("photo.jpg", "image/jpeg", "/9j/");
		const svg = "<svg><text>그림, 50% + 🖌</text></svg>";
		await saveImage(svgDataUrl(svg), "figure.svg");
		expect(save).toHaveBeenCalledWith("figure.svg", "image/svg+xml", Buffer.from(svg).toString("base64"));
		expect(fetch).not.toHaveBeenCalled();
	});

	it("saves a generated picture from its Blob without reading its preview URL", async () => {
		const picture = new Blob([Uint8Array.of(0, 255, 128)], { type: "image/png" });
		await saveImage(picture, "activity.png");
		expect(save).toHaveBeenCalledWith("activity.png", "image/png", "AP+A");
		expect(fetch).not.toHaveBeenCalled();
	});

	it("keeps a failed file read on its own tab and propagates its error", async () => {
		const failure = { ok: false, code: "file_not_found", error: "gone" };
		const readImage = vi.fn().mockResolvedValue(failure);
		vi.stubGlobal("window", { omp: { fs: { readImage }, system: { saveImage: save } } });
		fetch.mockResolvedValueOnce(new Response("gone", { status: 404 }));
		await expect(saveImage("/blob/expired", "Photo", { path: "files/photo.jpg", tabId: "host" })).rejects.toBe(
			failure,
		);
		expect(readImage).toHaveBeenCalledExactlyOnceWith("files/photo.jpg", "host");
		expect(save).not.toHaveBeenCalled();
	});

	it("starts a clipboard write in the click and supplies the PNG without fetch", async () => {
		const write = vi.fn(async () => {});
		vi.stubGlobal("navigator", { clipboard: { write } });
		const item = vi.fn(function (this: object, data: Record<string, Promise<Blob>>) {
			Object.assign(this, data);
		});
		vi.stubGlobal("ClipboardItem", item);
		const copying = copyImage("data:image/png;base64,AP+A");
		const started = write.mock.calls.length;
		await copying;
		expect(started).toBe(1);
		const png = await item.mock.calls[0][0]["image/png"];
		expect(png.type).toBe("image/png");
		expect(new Uint8Array(await png.arrayBuffer())).toEqual(Uint8Array.of(0, 255, 128));
		expect(fetch).not.toHaveBeenCalled();
	});

	it("downloads a paired web image with its same-origin cookie and preserves its type", async () => {
		fetch.mockResolvedValueOnce(new Response(Uint8Array.of(1, 2), { headers: { "Content-Type": "image/webp" } }));
		await saveImage("/blob/abc-DEF_9", "picture.webp");
		expect(fetch).toHaveBeenCalledWith("/blob/abc-DEF_9", expect.objectContaining({ credentials: "same-origin" }));
		expect(save).toHaveBeenCalledWith("picture.webp", "image/webp", "AQI=");
	});

	it("keeps the original HTTP 404 when the recovered canvas is tainted", async () => {
		const src = "/blob/expired";
		fetch.mockResolvedValueOnce(new Response("gone", { status: 404 }));
		const convert = vi.fn().mockRejectedValue(new DOMException("Tainted canvas", "SecurityError"));
		vi.stubGlobal(
			"OffscreenCanvas",
			class {
				getContext() {
					return { drawImage: vi.fn() };
				}
				convertToBlob = convert;
			},
		);
		await expect(saveImage(src, "lost", { tabId: null, displayed: displayed(src) })).rejects.toThrow("HTTP 404");
		expect(convert).toHaveBeenCalledOnce();
		expect(save).not.toHaveBeenCalled();
	});

	it("skips recovery for an image without a natural height", async () => {
		const src = "blob:revoked";
		const canvas = vi.fn();
		vi.stubGlobal("OffscreenCanvas", canvas);
		await expect(saveImage(src, "lost", { tabId: null, displayed: displayed(src, 0) })).rejects.toThrow(
			"unsupported_image",
		);
		expect(canvas).not.toHaveBeenCalled();
		expect(save).not.toHaveBeenCalled();
	});

	it("reports an unavailable image when neither canvas can recover an object URL", async () => {
		const src = "blob:revoked";
		vi.stubGlobal("OffscreenCanvas", undefined);
		vi.stubGlobal("document", { createElement: () => ({ getContext: () => null }) });
		await expect(saveImage(src, "lost", { tabId: null, displayed: displayed(src) })).rejects.toThrow(
			"unsupported_image",
		);
		expect(save).not.toHaveBeenCalled();
	});

	it("can save through a page canvas when OffscreenCanvas is unavailable", async () => {
		const src = "blob:revoked";
		const image = displayed(src);
		const drawImage = vi.fn();
		const canvas = {
			width: 0,
			height: 0,
			getContext: () => ({ drawImage }),
			toBlob: (done: BlobCallback, type: string) => done(new Blob([Uint8Array.of(5)], { type })),
		};
		vi.stubGlobal("OffscreenCanvas", undefined);
		vi.stubGlobal("document", { createElement: () => canvas });
		await saveImage(src, "screen", { tabId: null, displayed: image });
		expect(canvas).toMatchObject({ width: 32, height: 16 });
		expect(drawImage).toHaveBeenCalledWith(image, 0, 0);
		expect(save).toHaveBeenCalledWith("screen.png", "image/png", "BQ==");
	});

	it("never writes an expired token's response, an HTML page or an empty image", async () => {
		fetch.mockResolvedValueOnce(new Response("gone", { status: 404 }));
		await expect(saveImage("/blob/expired", "shot.png")).rejects.toThrow("404");
		fetch.mockResolvedValueOnce(new Response("login", { headers: { "Content-Type": "text/html" } }));
		await expect(saveImage("/blob/login", "shot.png")).rejects.toThrow("unsupported_image");
		await expect(saveImage("data:image/png;base64,", "shot.png")).rejects.toThrow("unsupported_image");
		expect(save).not.toHaveBeenCalled();
	});

	it("does not pass an external URL to fetch or to the file system", async () => {
		await expect(saveImage("https://example.org/file.jpeg", "pic")).rejects.toThrow("unsupported_image");
		expect(fetch).not.toHaveBeenCalled();
		expect(save).not.toHaveBeenCalled();
	});
});
