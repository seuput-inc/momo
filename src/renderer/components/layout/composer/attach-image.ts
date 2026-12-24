/**
 * Reads a picked, dropped or pasted picture into an image attachment: a copy that fits what models take, and the
 * picture itself on its way to the session's computer as a file.
 */

import type { ComposerImage } from "../../../stores/composer";
import { webRuntime } from "../../../web/runtime";

/**
 * Longest side an attached picture keeps. Providers downscale anything larger
 * themselves (Anthropic's documented 1568 px), so sending more only grows the
 * IPC message, the session file and the request. The picture itself goes to the
 * session's computer as a file ({@link attachedImage}).
 */
export const IMAGE_MAX_SIDE = 1568;
/** A picture past this many bytes is packed again even when its sides fit: a photo as a PNG, most often. */
const IMAGE_MAX_BYTES = 1024 * 1024;
/** Formats re-encoded when downscaled; GIF (maybe animated) goes as it is. */
const RESIZABLE_TYPES: Record<string, true> = { "image/png": true, "image/jpeg": true, "image/webp": true };
/** The picture formats every provider takes (stock pi-ai's Anthropic, OpenAI and Gemini converters agree on these). */
const MODEL_IMAGE_TYPES: Record<string, true> = { ...RESIZABLE_TYPES, "image/gif": true };

function readDataUrl(blob: Blob): Promise<string> {
	const { promise, resolve, reject } = Promise.withResolvers<string>();
	const reader = new FileReader();
	reader.onload = () => resolve(String(reader.result));
	reader.onerror = () => reject(reader.error);
	reader.readAsDataURL(blob);
	return promise;
}

/** Whether no pixel of a drawn picture shows what is behind it. */
function isOpaque(context: OffscreenCanvasRenderingContext2D): boolean {
	const { data } = context.getImageData(0, 0, context.canvas.width, context.canvas.height);
	for (let at = 3; at < data.length; at += 4) if (data[at] !== 255) return false;
	return true;
}

/**
 * The picture made to fit {@link IMAGE_MAX_SIDE} and, as a JPEG when nothing in it is transparent,
 * {@link IMAGE_MAX_BYTES}; null when it already fits or cannot be decoded here.
 */
async function smallerCopy(file: File): Promise<Blob | null> {
	if (!RESIZABLE_TYPES[file.type] || typeof createImageBitmap !== "function" || typeof OffscreenCanvas !== "function")
		return null;
	let bitmap: ImageBitmap;
	try {
		bitmap = await createImageBitmap(file);
	} catch {
		return null;
	}
	try {
		const scale = Math.min(1, IMAGE_MAX_SIDE / Math.max(bitmap.width, bitmap.height));
		if (scale === 1 && file.size <= IMAGE_MAX_BYTES) return null;
		const canvas = new OffscreenCanvas(Math.round(bitmap.width * scale), Math.round(bitmap.height * scale));
		const context = canvas.getContext("2d");
		if (!context) return null;
		context.imageSmoothingQuality = "high";
		context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
		let copy = await canvas.convertToBlob({ type: file.type, quality: 0.9 });
		if (copy.size > IMAGE_MAX_BYTES && file.type !== "image/jpeg" && isOpaque(context)) {
			const jpeg = await canvas.convertToBlob({ type: "image/jpeg", quality: 0.9 });
			if (jpeg.size < copy.size) copy = jpeg;
		}
		return scale < 1 || copy.size < file.size ? copy : null;
	} finally {
		bitmap.close();
	}
}

/** A format models take as it is: JPEG, PNG, GIF and WebP. */
function isModelImageType(mimeType: string): boolean {
	return MODEL_IMAGE_TYPES[mimeType] === true;
}

/**
 * The picture as an image attachment: JPEG, PNG, GIF and WebP as they are (made to fit, `reduced`); any other format
 * through `toModel` (stock's image path in main), or as it is when there is none (a web page: the host converts it as
 * it lands). Throws when it cannot be read or converted: the caller attaches it as a file.
 */
export async function fileToImage(
	file: File,
	toModel?: (image: { data: string; mimeType: string }) => Promise<{ data: string; mimeType: string }>,
): Promise<ComposerImage & { reduced?: true }> {
	if (!isModelImageType(file.type) && toModel) {
		const raw = await readDataUrl(file);
		const converted = await toModel({ data: raw.slice(raw.indexOf(",") + 1), mimeType: file.type });
		return {
			content: { type: "image", data: converted.data, mimeType: converted.mimeType },
			preview: `data:${converted.mimeType};base64,${converted.data}`,
		};
	}
	const copy = await smallerCopy(file);
	const blob = copy ?? file;
	const dataUrl = await readDataUrl(blob);
	return {
		content: { type: "image", data: dataUrl.slice(dataUrl.indexOf(",") + 1), mimeType: blob.type || "image/png" },
		preview: dataUrl,
		...(copy && { reduced: true }),
	};
}

/**
 * {@link fileToImage}, with a picture that went smaller also on its way (`keep`) to the session's computer as the file
 * it is, for the agent to open and for the chat to show in full. One that does not arrive costs only that.
 */
export async function attachedImage(file: File, keep: (file: File) => Promise<string>): Promise<ComposerImage> {
	const { reduced, ...image } = await fileToImage(file, webRuntime() ? undefined : window.omp.fs.imageToModel);
	if (!reduced) return image;
	return { ...image, original: keep(file).catch(() => undefined) };
}
