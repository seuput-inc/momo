/**
 * The viewer, image menus and figures all save or copy the picture the page holds.
 * Both page policies allow data: and blob: for images but omit them from connect-src.
 */

import { codedError } from "../../shared/ipc-error-codes";
import { WEB_BLOB_URL_PREFIX } from "../../shared/web-protocol";
import { base64ToBytes, safeFileName } from "../web/download";
import { bytesToBase64 } from "./base64";

interface ImageContext {
	path?: string;
	/** The page holds a small copy of the file at `path`: save and copy take the file. */
	reduced?: boolean;
	tabId: string | null;
	displayed?: HTMLImageElement | null;
}

/** File reads and attachments carry base64. SVG figures carry percent-encoded UTF-8. */
function inlineImage(url: string): Blob {
	const src = url.trim();
	const comma = src.indexOf(",");
	const header = src.slice(5, comma).trim();
	const type = header.split(";")[0].trim().toLowerCase();
	if (comma < 0 || !/^image\/[\w.+-]+$/.test(type)) throw codedError("unsupported_image", "Invalid image data URL");
	const body = src.slice(comma + 1).split("#", 1)[0];
	const base64 = /;\s*base64$/i.test(header);
	let part: BlobPart = body;
	try {
		// An SVG can mix literal percentages (width="100%") with UTF-8 escapes.
		const decoded = body.includes("%") ? decodeURIComponent(body.replace(/%(?![\da-f]{2})/gi, "%25")) : body;
		part = base64 ? base64ToBytes(decoded) : decoded;
	} catch {
		if (base64) throw codedError("unsupported_image", "Invalid base64 image");
		// Preserve the original text when its escapes do not form UTF-8.
	}
	const blob = new Blob([part], { type });
	if (!blob.size) throw codedError("unsupported_image", "Empty image");
	return blob;
}

async function imageBlob(src: string | Blob, context?: ImageContext): Promise<Blob> {
	if (typeof src !== "string") return src;
	if (context?.reduced && context.path) {
		const read = await window.omp.fs.readImage(context.path, context.tabId ?? undefined).catch(() => undefined);
		if (read?.ok && read.dataUrl) return inlineImage(read.dataUrl);
		// Gone, or past what one read carries: the copy the page holds.
	}
	if (/^\s*data:/i.test(src)) return inlineImage(src);
	// A paired page's large transcript picture is a same-origin HTTP resource. Its token can expire.
	const webBlob = src.startsWith(WEB_BLOB_URL_PREFIX);
	let failure: unknown;
	if (webBlob) {
		try {
			const response = await fetch(src, { mode: "same-origin", credentials: "same-origin" });
			if (!response.ok) throw new Error(`HTTP ${response.status}`);
			const blob = await response.blob();
			if (!blob.type.startsWith("image/") || !blob.size)
				throw codedError("unsupported_image", "Invalid image response");
			return blob;
		} catch (error) {
			failure = error;
		}
	}
	// Media URLs are for display only. Let the core resolve the owning tab's workspace on either computer.
	if (context?.path) {
		const read = await window.omp.fs.readImage(context.path, context.tabId ?? undefined);
		if (!read.ok || !read.dataUrl) throw read;
		return inlineImage(read.dataUrl);
	}
	// A pathless picture can outlive its URL. Check the slide again after the request.
	const image = context?.displayed;
	if (
		(webBlob || src.startsWith("blob:")) &&
		image?.complete &&
		image.naturalWidth &&
		image.naturalHeight &&
		image.getAttribute("src") === src
	) {
		try {
			return await drawPng(image);
		} catch {
			// A tainted or unavailable canvas cannot recover the pixels. Keep the original failure.
		}
	}
	throw failure ?? codedError("unsupported_image", "Image source unavailable");
}

function drawPng(image: HTMLImageElement | ImageBitmap): Promise<Blob> {
	const width = "naturalWidth" in image ? image.naturalWidth : image.width;
	const height = "naturalHeight" in image ? image.naturalHeight : image.height;
	const canvas =
		typeof OffscreenCanvas === "function"
			? new OffscreenCanvas(width, height)
			: Object.assign(document.createElement("canvas"), { width, height });
	const context = canvas.getContext("2d");
	if (!context) throw codedError("unsupported_image", "Canvas unavailable");
	context.drawImage(image, 0, 0);
	if ("convertToBlob" in canvas) return canvas.convertToBlob({ type: "image/png" });
	return new Promise((resolve, reject) => {
		canvas.toBlob(blob => {
			if (blob) resolve(blob);
			else reject(codedError("unsupported_image", "Canvas export failed"));
		}, "image/png");
	});
}

async function blobBase64(blob: Blob): Promise<string> {
	return bytesToBase64(new Uint8Array(await blob.arrayBuffer()));
}

/** The clipboard takes PNG. Chromium rejects an SVG blob in createImageBitmap, and an SVG with
 * foreignObject (Mermaid labels) taints the canvas when loaded through a blob: URL. */
async function asPng(blob: Blob): Promise<Blob> {
	if (blob.type === "image/png") return blob;
	if (blob.type.startsWith("image/svg+xml")) {
		const image = new Image();
		image.src = `data:image/svg+xml;base64,${await blobBase64(blob)}`;
		await image.decode();
		return drawPng(image);
	}
	const bitmap = await createImageBitmap(blob);
	try {
		return await drawPng(bitmap);
	} finally {
		bitmap.close();
	}
}

/**
 * Copy a picture the page holds. Call it inside the click: the write starts there with the PNG still being made
 * (a `ClipboardItem` of a promise), so WebKit keeps the gesture.
 */
export async function copyImage(src: string | Blob, context?: ImageContext): Promise<void> {
	await navigator.clipboard.write([new ClipboardItem({ "image/png": imageBlob(src, context).then(asPng) })]);
}

export function copyImageBlob(blob: Blob): Promise<void> {
	return copyImage(blob);
}

/**
 * The picture scaled down until its PNG fits `maxBytes` (a screenshot keeps its look, only its size shrinks), or null
 * when four ever smaller tries do not fit. Orca: sidebar-feedback/feedback-image-shrink.ts:20, which keeps the
 * resolution and refuses instead; GitHub's 10 MB picture limit makes a smaller picture the better outcome here.
 */
export async function shrinkImage(blob: Blob, maxBytes: number): Promise<Blob | null> {
	const bitmap = await createImageBitmap(blob);
	try {
		let scale = Math.min(1, Math.sqrt(maxBytes / blob.size));
		for (let attempt = 0; attempt < 4; attempt++) {
			const width = Math.max(1, Math.round(bitmap.width * scale));
			const height = Math.max(1, Math.round(bitmap.height * scale));
			const canvas = new OffscreenCanvas(width, height);
			canvas.getContext("2d")?.drawImage(bitmap, 0, 0, width, height);
			const png = await canvas.convertToBlob({ type: "image/png" });
			if (png.size <= maxBytes) return png;
			scale *= 0.7;
		}
		return null;
	} finally {
		bitmap.close();
	}
}

/** A phone download has no native dialog to supply a suffix. A recovered frame is always PNG. */
function imageName(name: string, type: string): string {
	const base = safeFileName(name || "image");
	const ext = /^image\/(png|jpe?g|gif|webp|avif|bmp|svg|x-icon)(?:\+xml)?$/.exec(type)?.[1];
	if (!ext) return base;
	const suffix = ext === "x-icon" ? "ico" : ext === "jpeg" ? "jpg" : ext;
	const existing = /\.(\w+)$/.exec(base)?.[1].toLowerCase();
	if (existing === suffix || (existing === "jpeg" && suffix === "jpg")) return base;
	return `${base}.${suffix}`;
}

/** `saved` is false when the user cancelled the dialog. */
export async function saveImage(
	src: string | Blob,
	name: string,
	context?: ImageContext,
): Promise<{ saved: boolean; error?: string }> {
	if (context?.reduced && context.path) {
		// The file itself, copied by its computer: its bytes never pass through the page, whatever their size.
		const copy = await window.omp.fs.saveCopy(context.path, context.tabId ?? undefined).catch(() => undefined);
		if (copy?.ok || copy?.cancelled) return { saved: copy.ok };
	}
	const blob = await imageBlob(src, context);
	const type = blob.type.split(";")[0] || "image/png";
	const filename = context?.path ? safeFileName(context.path) : imageName(name, type);
	return window.omp.system.saveImage(filename, type, await blobBase64(blob));
}
