/** The viewer, image menus and figures all save or copy the picture the page holds. */
import type { ImageContext } from "./image-bytes";

/** Off the first screen: a picture is shown long before it is saved or copied. */
const bytes = () => import("./image-bytes");

/**
 * Copy a picture the page holds. Call it inside the click: the write starts there with the PNG still being made
 * (a `ClipboardItem` of a promise), so WebKit keeps the gesture.
 */
export async function copyImage(src: string | Blob, context?: ImageContext): Promise<void> {
	await navigator.clipboard.write([
		new ClipboardItem({ "image/png": bytes().then(module => module.imagePng(src, context)) }),
	]);
}

export function copyImageBlob(blob: Blob): Promise<void> {
	return copyImage(blob);
}

export const shrinkImage = async (blob: Blob, maxBytes: number): Promise<Blob | null> =>
	(await bytes()).shrinkImage(blob, maxBytes);

/** `saved` is false when the user cancelled the dialog. */
export const saveImage = async (
	src: string | Blob,
	name: string,
	context?: ImageContext,
): Promise<{ saved: boolean; error?: string }> => (await bytes()).saveImage(src, name, context);
