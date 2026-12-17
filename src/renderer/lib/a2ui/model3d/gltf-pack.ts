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
 * - Meshopt's compressed source is a second range, independent of its decoded buffer view.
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

const MESHOPT = "EXT_meshopt_compression";
const KHR_MESHOPT = "KHR_meshopt_compression";

/** Extensions whose decoder the viewer does not provide. */
const DECODER_EXTENSIONS = new Set(["KHR_draco_mesh_compression", KHR_MESHOPT, "KHR_texture_basisu"]);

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
		// GLTFLoader advances by the declared size and uses the last chunk of each kind.
		// Inspect the same bytes and refuse ambiguous documents before passthrough.
		if (size % 4 || start + size > length || (type === CHUNK_JSON && json) || (type === CHUNK_BIN && bin))
			throw new ModelError("invalid");
		if (type === CHUNK_JSON) json = parseJson(bytes.subarray(start, start + size));
		else if (type === CHUNK_BIN) bin = bytes.subarray(start, start + size);
		offset = start + size;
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

/** The decoder allocates count * byteStride before validating its input. */
function meshoptDecodedSize(compressed: Json, viewLength: unknown): number {
	const stride = count(compressed.byteStride);
	const items = count(compressed.count);
	if (!stride || !items || stride > 256 || items * stride !== viewLength) throw new ModelError("invalid");
	switch (compressed.mode) {
		case "ATTRIBUTES":
			if (stride % 4) throw new ModelError("invalid");
			break;
		case "TRIANGLES":
		case "INDICES":
			if ((stride !== 2 && stride !== 4) || (compressed.mode === "TRIANGLES" && items % 3))
				throw new ModelError("invalid");
			break;
		default:
			throw new ModelError("invalid");
	}
	return items * stride;
}

function writeGlb(json: Json, parts: Uint8Array[], binLength: number): ArrayBuffer {
	const text = new TextEncoder().encode(JSON.stringify(json));
	const jsonLength = align4(text.byteLength);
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
	// Copy parts straight into the final GLB without a second full-sized BIN allocation.
	let offset = binStart + CHUNK_HEADER_BYTES;
	for (const part of parts) {
		out.set(part, offset);
		offset += align4(part.byteLength);
	}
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
	limit = MODEL3D_MAX_BYTES,
): Promise<{ bytes: ArrayBuffer; meshopt: boolean }> {
	if (bytes.byteLength > limit) throw new ModelError("tooLarge", bytes.byteLength);
	const { json, bin } = format === "glb" ? readGlb(bytes) : { json: parseJson(bytes), bin: undefined };
	checkDocument(json);
	const buffers = entries(json.buffers);
	const images = entries(json.images);
	const bufferViews = entries(json.bufferViews);
	const named = [...buffers, ...images].filter(entry => entry.uri !== undefined);
	const passthrough = format === "glb" && named.length === 0;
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
		if (total > limit) throw new ModelError("tooLarge", total);
		return { bytes: read };
	};

	// An EXT_meshopt_compression placeholder describes decoded space only. It
	// must never be fetched, allocated here or used as a source of compressed data.
	const placeholders: Json[] = [];
	const locations: { buffer: number; base: number; size: number }[] = [];
	const required = strings(json.extensionsRequired).includes(MESHOPT);
	for (const [index, buffer] of buffers.entries()) {
		const data =
			buffer.uri === undefined ? (index === 0 ? bin : undefined) : (await resolve(buffer.uri, "buffer")).bytes;
		if (data) {
			const size = count(buffer.byteLength);
			if (size === undefined || size > data.byteLength) throw new ModelError("invalid");
			locations.push({ buffer: 0, base: append(data), size });
		} else {
			const size = count(buffer.byteLength);
			if (!required || !size || (index === 0 && format === "glb")) throw new ModelError("invalid");
			locations.push({ buffer: placeholders.push(buffer), base: 0, size });
		}
	}

	const relocate = (range: Json, allowPlaceholder: boolean): Json => {
		const index = count(range.buffer);
		const location = index === undefined ? undefined : locations[index];
		const offset = range.byteOffset === undefined ? 0 : count(range.byteOffset);
		const size = count(range.byteLength);
		if (
			!location ||
			(!allowPlaceholder && location.buffer !== 0) ||
			offset === undefined ||
			size === undefined ||
			offset + size > location.size
		)
			throw new ModelError("invalid");
		if (passthrough) return range;
		return { ...range, buffer: location.buffer, byteOffset: location.base + offset };
	};

	// Three resolves the compressed buffer even when it falls back to the
	// ordinary view. Relocate both extensions, but only decode EXT. Installing
	// the decoder also enables KHR, so decline documents mixing the two.
	const meshopt = bufferViews.some(view => isRecord(view.extensions) && view.extensions[MESHOPT] !== undefined);
	let decoded = 0;
	const views: Json[] = bufferViews.map(view => {
		const extensions = isRecord(view.extensions) ? view.extensions : {};
		const key = extensions[KHR_MESHOPT] === undefined ? MESHOPT : KHR_MESHOPT;
		const compressed = extensions[key];
		if (compressed === undefined) return relocate(view, false);
		if (meshopt && key === KHR_MESHOPT) throw new ModelError("unsupported");
		if (!isRecord(compressed)) throw new ModelError("invalid");
		if (key === MESHOPT) {
			decoded += meshoptDecodedSize(compressed, view.byteLength);
			if (decoded > 2 * limit) throw new ModelError("tooLarge", decoded);
		}
		const target = relocate(view, key === MESHOPT);
		const source = relocate(compressed, false);
		if (!passthrough) target.extensions = { ...extensions, [key]: source };
		return target;
	});
	if (passthrough) return { bytes: ownBuffer(bytes), meshopt };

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

	const binLength = align4(length);
	const document: Json = {
		...json,
		buffers: [{ byteLength: binLength }, ...placeholders],
		bufferViews: views,
	};
	if (Array.isArray(json.images)) document.images = packedImages;
	if (binLength === 0) {
		delete document.buffers;
		delete document.bufferViews;
	}
	return { bytes: writeGlb(document, parts, binLength), meshopt };
}
