/**
 * One glTF 2.0 model as bytes the viewer's loader can take without a request of its own (docs/design/a2ui.md §4).
 *
 * three's GLTFLoader fetches every `uri` a model names: a `.gltf` file's `.bin` and pictures, a `data:` URI too. The
 * page's CSP refuses those requests (`connect-src 'self'`), and a model an agent names must not make the page ask any
 * address for anything. So the model is packed here first into one self-contained binary glTF: every buffer joins one
 * BIN chunk and every picture becomes a view into it, and the loader then parses memory alone.
 *
 * - A `.glb` that names no `uri` goes through as its own bytes.
 * - A `data:` URI is decoded here.
 * - Any other `uri` is a file beside the model (`siblingPath`, model-files.ts): a relative path inside the model's own
 *   folder, a `.bin` for a buffer and a picture for an image. A scheme, an absolute path, `..`, a query: refused.
 * - Draco, Meshopt and KTX2 need a WebAssembly decoder the CSP does not run (`script-src 'self'`): `unsupported`.
 */

import {
	IMAGE_MIMES,
	imageMime,
	MODEL3D_MAX_BYTES,
	MODEL3D_MAX_SIBLINGS,
	ModelError,
	ownBuffer,
	siblingPath,
} from "./model-files";

type Json = Record<string, unknown>;

/** A side file's bytes, or the reason it has none. */
export type ReadSibling = (path: string) => Promise<Uint8Array>;

const GLB_MAGIC = 0x46546c67;
const GLB_VERSION = 2;
const CHUNK_JSON = 0x4e4f534a;
const CHUNK_BIN = 0x004e4942;
const GLB_HEADER_BYTES = 12;
const CHUNK_HEADER_BYTES = 8;

/** Extensions whose data only a WebAssembly decoder reads. */
const DECODER_EXTENSIONS = new Set([
	"KHR_draco_mesh_compression",
	"EXT_meshopt_compression",
	"KHR_meshopt_compression",
	"KHR_texture_basisu",
]);

const isRecord = (value: unknown): value is Json =>
	typeof value === "object" && value !== null && !Array.isArray(value);
/** A document's list of objects (`buffers`, `images`, `bufferViews`); a list holding anything else is not glTF. */
function entries(value: unknown): Json[] {
	if (value === undefined) return [];
	if (!Array.isArray(value) || !value.every(isRecord)) throw new ModelError("invalid");
	return value;
}
const strings = (value: unknown): string[] =>
	Array.isArray(value) ? value.filter((entry): entry is string => typeof entry === "string") : [];
const align4 = (length: number) => Math.ceil(length / 4) * 4;
const count = (value: unknown): number | undefined =>
	typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;

function parseJson(bytes: Uint8Array): Json {
	let value: unknown;
	try {
		value = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
	} catch {
		throw new ModelError("invalid");
	}
	if (!isRecord(value)) throw new ModelError("invalid");
	return value;
}

/** A binary glTF's JSON and BIN chunks. Version 1 is `unsupported`; anything else that is not a GLB is `invalid`. */
export function readGlb(bytes: Uint8Array): { json: Json; bin: Uint8Array | undefined } {
	if (bytes.byteLength < GLB_HEADER_BYTES + CHUNK_HEADER_BYTES) throw new ModelError("invalid");
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	if (view.getUint32(0, true) !== GLB_MAGIC) throw new ModelError("invalid");
	if (view.getUint32(4, true) !== GLB_VERSION) throw new ModelError("unsupported");
	const length = view.getUint32(8, true);
	if (length > bytes.byteLength) throw new ModelError("invalid");
	let json: Json | undefined;
	let bin: Uint8Array | undefined;
	let offset = GLB_HEADER_BYTES;
	while (offset + CHUNK_HEADER_BYTES <= length) {
		const size = view.getUint32(offset, true);
		const type = view.getUint32(offset + 4, true);
		const start = offset + CHUNK_HEADER_BYTES;
		if (start + size > length) throw new ModelError("invalid");
		if (type === CHUNK_JSON && !json) json = parseJson(bytes.subarray(start, start + size));
		else if (type === CHUNK_BIN && !bin) bin = bytes.subarray(start, start + size);
		offset = start + align4(size);
	}
	if (!json) throw new ModelError("invalid");
	return { json, bin };
}

/** Refuses a document that is not glTF 2.x or that needs a decoder this page cannot run. */
function checkDocument(json: Json): void {
	const version = isRecord(json.asset) && typeof json.asset.version === "string" ? json.asset.version : "";
	if (!version) throw new ModelError("invalid");
	if (!/^2\.\d+$/.test(version)) throw new ModelError("unsupported");
	// The loader builds its Draco reader for a model that only lists the extension, and fails without a decoder.
	const needsDecoder =
		strings(json.extensionsUsed).includes("KHR_draco_mesh_compression") ||
		strings(json.extensionsRequired).some(name => DECODER_EXTENSIONS.has(name));
	if (needsDecoder) throw new ModelError("unsupported");
}

/** A `data:` URI's bytes and type. */
function dataUri(uri: string): { bytes: Uint8Array; mime: string } | undefined {
	const match = /^data:([^,;]*)((?:;[^,;]*)*),(.*)$/is.exec(uri);
	if (!match) return undefined;
	const [, mime = "", parameters = "", body = ""] = match;
	try {
		const text = /;base64$/i.test(parameters) ? atob(body.replace(/\s+/g, "")) : decodeURIComponent(body);
		const bytes = new Uint8Array(text.length);
		for (let index = 0; index < text.length; index++) bytes[index] = text.charCodeAt(index);
		return { bytes, mime: mime.toLowerCase() };
	} catch {
		return undefined;
	}
}

function writeGlb(json: Json, bin: Uint8Array): ArrayBuffer {
	const text = new TextEncoder().encode(JSON.stringify(json));
	const jsonLength = align4(text.byteLength);
	const binLength = align4(bin.byteLength);
	const total = GLB_HEADER_BYTES + CHUNK_HEADER_BYTES + jsonLength + CHUNK_HEADER_BYTES + binLength;
	const out = new Uint8Array(total);
	const view = new DataView(out.buffer);
	view.setUint32(0, GLB_MAGIC, true);
	view.setUint32(4, GLB_VERSION, true);
	view.setUint32(8, total, true);
	view.setUint32(12, jsonLength, true);
	view.setUint32(16, CHUNK_JSON, true);
	// The JSON chunk is padded with spaces, the BIN chunk with zeros (glTF 2.0 §4.4.3).
	out.fill(0x20, 20, 20 + jsonLength);
	out.set(text, 20);
	const binStart = 20 + jsonLength;
	view.setUint32(binStart, binLength, true);
	view.setUint32(binStart + 4, CHUNK_BIN, true);
	out.set(bin, binStart + CHUNK_HEADER_BYTES);
	return out.buffer;
}

/**
 * The model as one binary glTF that names no `uri`. `bytes` is the file at `modelPath` (`format` from its suffix);
 * `readSibling` reads a file beside it. Throws `ModelError`.
 */
export async function packModel(
	format: "glb" | "gltf",
	bytes: Uint8Array,
	modelPath: string,
	readSibling: ReadSibling,
): Promise<ArrayBuffer> {
	if (bytes.byteLength > MODEL3D_MAX_BYTES) throw new ModelError("tooLarge", bytes.byteLength);
	const { json, bin } = format === "glb" ? readGlb(bytes) : { json: parseJson(bytes), bin: undefined };
	checkDocument(json);
	const buffers = entries(json.buffers);
	const images = entries(json.images);
	const bufferViews = entries(json.bufferViews);
	const named = [...buffers, ...images].filter(entry => entry.uri !== undefined);
	// A binary glTF whose one buffer is its BIN chunk names nothing to fetch: it goes as its own bytes.
	if (format === "glb" && named.length === 0 && buffers.length <= (bin ? 1 : 0)) return ownBuffer(bytes);
	if (named.length > MODEL3D_MAX_SIBLINGS) throw new ModelError("unsupported");

	const parts: Uint8Array[] = [];
	let length = 0;
	let total = bytes.byteLength;
	const append = (part: Uint8Array): number => {
		const offset = align4(length);
		parts.push(part);
		length = offset + part.byteLength;
		return offset;
	};
	const resolve = async (uri: unknown, kind: "buffer" | "image"): Promise<{ bytes: Uint8Array; mime?: string }> => {
		if (typeof uri !== "string") throw new ModelError("invalid");
		const inline = uri.startsWith("data:") ? dataUri(uri) : undefined;
		if (inline) return inline;
		const path = uri.startsWith("data:") ? undefined : siblingPath(modelPath, uri, kind);
		if (!path) throw new ModelError("invalid");
		const read = await readSibling(path);
		total += read.byteLength;
		if (total > MODEL3D_MAX_BYTES) throw new ModelError("tooLarge", total);
		return { bytes: read };
	};

	// Buffers first, each at its own base, so a view's offset moves by its buffer's base.
	const bases: number[] = [];
	const sizes: number[] = [];
	for (const [index, buffer] of buffers.entries()) {
		const data =
			buffer.uri === undefined ? (index === 0 ? bin : undefined) : (await resolve(buffer.uri, "buffer")).bytes;
		if (!data) throw new ModelError("invalid");
		bases.push(append(data));
		sizes.push(data.byteLength);
	}
	const views: Json[] = bufferViews.map(view => {
		const buffer = count(view.buffer);
		const offset = view.byteOffset === undefined ? 0 : count(view.byteOffset);
		const size = count(view.byteLength);
		const base = buffer === undefined ? undefined : bases[buffer];
		if (buffer === undefined || base === undefined || offset === undefined || size === undefined) {
			throw new ModelError("invalid");
		}
		if (offset + size > (sizes[buffer] ?? 0)) throw new ModelError("invalid");
		return { ...view, buffer: 0, byteOffset: base + offset };
	});

	const packedImages: Json[] = [];
	for (const image of images) {
		if (image.uri === undefined) {
			packedImages.push(image);
			continue;
		}
		const { bytes: data, mime } = await resolve(image.uri, "image");
		const { uri: _uri, ...rest } = image;
		const type = imageMime(data) ?? (mime && Object.values(IMAGE_MIMES).includes(mime) ? mime : undefined);
		if (!type) throw new ModelError("invalid");
		views.push({ buffer: 0, byteOffset: append(data), byteLength: data.byteLength });
		packedImages.push({ ...rest, bufferView: views.length - 1, mimeType: type });
	}

	const packed = new Uint8Array(align4(length));
	let offset = 0;
	for (const part of parts) {
		offset = align4(offset);
		packed.set(part, offset);
		offset += part.byteLength;
	}
	const document: Json = { ...json, buffers: [{ byteLength: packed.byteLength }], bufferViews: views };
	if (Array.isArray(json.images)) document.images = packedImages;
	if (packed.byteLength === 0) {
		delete document.buffers;
		delete document.bufferViews;
	}
	return writeGlb(document, packed);
}
