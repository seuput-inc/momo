/** Image references shared by the bridge and the lazy surface renderer. */
import { isImageSnapshot, isRecord } from "./a2ui-contracts";

export { isImageSnapshot };

/**
 * Visit only the catalog's literal local pictures. The host validates paths and returns the snapshots
 * keyed by JSON Pointer relative to messages. Never follow a pointer supplied by a tool result.
 */
export function mapLocalImages(messages: readonly unknown[], lookup: (pointer: string) => string | undefined) {
	function picture(node: Record<string, unknown>, path: string, key: string) {
		const url = node[key];
		if (typeof url !== "string" || isImageSnapshot(url) || /^\s*(?:(?:https?:)?\/\/|data:|blob:)/i.test(url))
			return node;
		const snapshot = lookup(`${path}/${key}`);
		return snapshot ? { ...node, [key]: snapshot } : node;
	}
	return messages.map((message, i) => {
		if (!isRecord(message)) return message;
		const kind = "createSurface" in message ? "createSurface" : "updateComponents";
		const body = message[kind];
		if (!isRecord(body) || !Array.isArray(body.components)) return message;
		const components = body.components.map((node: unknown, j: number) => {
			if (!isRecord(node)) return node;
			const path = `/${i}/${kind}/components/${j}`;
			if (node.component === "Image") return picture(node, path, "url");
			if (node.component === "ImageCompare") return picture(picture(node, path, "before"), path, "after");
			if (node.component !== "Gallery" || !Array.isArray(node.images)) return node;
			const images = node.images.map((image: unknown, k: number) =>
				isRecord(image) ? picture(image, `${path}/images/${k}`, "url") : image,
			);
			return { ...node, images };
		});
		return { ...message, [kind]: { ...body, components } };
	});
}

export function localImagePointers(messages: unknown): string[] {
	const pointers: string[] = [];
	if (!Array.isArray(messages)) return pointers;
	mapLocalImages(messages, pointer => {
		pointers.push(pointer);
		return undefined;
	});
	return pointers;
}
