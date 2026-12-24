/**
 * What one `Model3D` may read (docs/design/a2ui.md §4): its limits, the reasons it cannot be shown, and the rule that
 * turns a name a model gives into a file beside it. No three.js here: the catalog view's fallback and the tests read
 * this without the engine.
 *
 * A model is an agent's word, and the names inside it are whoever made the file's. So a side file (a glTF buffer or
 * picture, an OBJ's material library, an FBX or COLLADA texture) is only ever a relative path inside the model's own
 * folder with a suffix its kind allows. A scheme, an absolute path, `..`: never read. Its real path has to be in that
 * folder too, links followed, which the computer that reads it checks (`beside` in base/src/fs/workspace.rs). Formats whose tools write the
 * artist's own absolute path (`C:\work\skin.png`) get one more try, the file of that name beside the model.
 */

/** The most bytes one model may be, its side files included. */
export const MODEL3D_MAX_BYTES = 256 * 1024 * 1024;
export const MODEL3D_WEB_MAX_BYTES = 64 * 1024 * 1024;
/** The most side files (buffers, pictures, material libraries) one model may name. */
export const MODEL3D_MAX_SIBLINGS = 64;

/**
 * Why a model cannot be shown: its file cannot be read (`unreadable`) or is over the limit (`tooLarge`), it is not a
 * model of its format (`invalid`), it needs what this page cannot run (`unsupported`), or WebGL gave no context
 * (`webgl`).
 */
export type ModelFailure = "tooLarge" | "unsupported" | "invalid" | "unreadable" | "webgl";

/** `size` is the file's when it is `tooLarge`. */
export class ModelError extends Error {
	constructor(
		readonly reason: ModelFailure,
		readonly size?: number,
	) {
		super(reason);
		this.name = "ModelError";
	}
}

/** What a side file is to its model: a glTF buffer, a picture, or an OBJ's material library. */
export type SideKind = "buffer" | "image" | "material";

/** The pictures a page draws by itself, by suffix. TGA, DDS, PSD and TIFF need a decoder this page does not carry. */
export const IMAGE_MIMES: Record<string, string> = {
	png: "image/png",
	jpg: "image/jpeg",
	jpeg: "image/jpeg",
	webp: "image/webp",
	avif: "image/avif",
	gif: "image/gif",
	bmp: "image/bmp",
};

const SIDE_SUFFIXES: Record<SideKind, (suffix: string) => boolean> = {
	buffer: suffix => suffix === "bin",
	image: suffix => Object.hasOwn(IMAGE_MIMES, suffix),
	material: suffix => suffix === "mtl",
};

/** A picture's type by its first bytes; a model's own claim (a `mimeType`, a suffix) is only a claim. */
export function imageMime(bytes: Uint8Array): string | undefined {
	const starts = (signature: number[], at = 0) => signature.every((byte, index) => bytes[at + index] === byte);
	if (starts([0x89, 0x50, 0x4e, 0x47])) return IMAGE_MIMES.png;
	if (starts([0xff, 0xd8, 0xff])) return IMAGE_MIMES.jpg;
	if (starts([0x52, 0x49, 0x46, 0x46]) && starts([0x57, 0x45, 0x42, 0x50], 8)) return IMAGE_MIMES.webp;
	if (starts([0x66, 0x74, 0x79, 0x70, 0x61, 0x76, 0x69], 4)) return IMAGE_MIMES.avif;
	if (starts([0x47, 0x49, 0x46, 0x38])) return IMAGE_MIMES.gif;
	if (starts([0x42, 0x4d]) && starts([0, 0, 0, 0], 6)) return IMAGE_MIMES.bmp;
	return undefined;
}

/**
 * The path of the file `name` beside the model, or undefined when `name` is not one: a plain relative path that stays
 * in the model's folder and ends in a suffix its kind allows.
 */
export function sidePath(modelPath: string, name: string, kind: SideKind): string | undefined {
	if (!name || /[\\\0]/.test(name) || /^[a-z][a-z0-9+.-]*:/i.test(name) || name.startsWith("/")) return undefined;
	const segments = name.split("/");
	if (segments.some(segment => segment === "" || segment === "." || segment === "..")) return undefined;
	const suffix = /\.([a-z0-9]+)$/i.exec(name)?.[1]?.toLowerCase() ?? "";
	if (!SIDE_SUFFIXES[kind](suffix)) return undefined;
	// A Windows path keeps its own separator, so the host reads the file it would list in that folder.
	const windows = modelPath.includes("\\") && !modelPath.includes("/");
	const cut = Math.max(modelPath.lastIndexOf("/"), modelPath.lastIndexOf("\\"));
	const folder = cut < 0 ? "" : modelPath.slice(0, cut + 1);
	return folder + (windows ? segments.join("\\") : name);
}

/** `sidePath` for a glTF `uri`, which is a URI reference: percent-decoded, and never one with a query or a fragment. */
export function siblingPath(modelPath: string, uri: string, kind: SideKind): string | undefined {
	if (!uri || /[?#\\]/.test(uri)) return undefined;
	let name: string;
	try {
		name = decodeURIComponent(uri);
	} catch {
		return undefined;
	}
	return sidePath(modelPath, name, kind);
}

/**
 * The plain names to try, in order, for a file an OBJ, FBX or COLLADA model names: the path as written when it stays
 * in the model's folder, then the file of that name beside the model. Their tools write Windows separators, `file://`
 * and percent-encoding, and often the artist's own absolute path; `sidePath` still decides what is read.
 */
export function sideNames(reference: string): string[] {
	const written = reference
		.trim()
		.replace(/^file:\/\/(?:localhost)?/i, "")
		.replaceAll("\\", "/");
	const names = new Set<string>();
	const add = (name: string) => {
		const relative = name.replace(/^(?:\.\/)+/, "");
		names.add(relative);
		names.add(relative.slice(relative.lastIndexOf("/") + 1));
	};
	add(written);
	if (/%[0-9a-f]{2}/i.test(written)) {
		try {
			add(decodeURIComponent(written));
		} catch {
			// Not percent-encoding after all: the name as written is the only one.
		}
	}
	names.delete("");
	return [...names];
}

/** The material libraries an OBJ names (`mtllib wood.mtl`), in the file's order. */
export function materialLibraries(obj: string): string[] {
	return [...obj.matchAll(/^[ \t]*mtllib[ \t]+(\S.*?)[ \t]*$/gim)].flatMap(match => (match[1] ? [match[1]] : []));
}

const XML_ENTITIES: Record<string, string> = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'" };

/** The picture files a COLLADA document names (`<init_from>`, with 1.5's `<ref>` inside it or without). */
export function colladaImages(xml: string): string[] {
	const names = new Set<string>();
	for (const match of xml.matchAll(/<init_from>\s*(?:<ref>\s*)?([^<]+?)\s*(?:<\/ref>\s*)?<\/init_from>/gi)) {
		// The loader asks for the text as XML reads it, so the five named entities are read here too.
		if (match[1])
			names.add(match[1].replace(/&(amp|lt|gt|quot|apos);/g, (_, name: string) => XML_ENTITIES[name] ?? ""));
	}
	return [...names];
}

/** The bytes as a buffer of their own: a view into a larger one (a page's fetched file) is copied. */
export function ownBuffer(bytes: Uint8Array): ArrayBuffer {
	const whole = bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength;
	return whole && bytes.buffer instanceof ArrayBuffer ? bytes.buffer : bytes.slice().buffer;
}
