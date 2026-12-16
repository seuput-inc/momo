/**
 * Shared reading for Office Open XML (xlsx, pptx) and HWPX: the zip
 * package through JSZip, a small XML scanner, and part relationships.
 * Imported only from the lazily loaded office readers, so JSZip stays out of
 * the startup bundle.
 */
import JSZip from "jszip";
import { fileExtension } from "./file-kind";

/** Ceiling for one decompressed XML part, so a zip bomb cannot exhaust memory. */
export const PART_TEXT_CAP = 32 * 1024 * 1024;

export type XmlAttributes = Readonly<Record<string, string>>;

/** Return `false` from a callback to stop the scan. */
export interface XmlHandler {
	open?: (name: string, attrs: XmlAttributes, selfClosing: boolean) => void | false;
	close?: (name: string) => void | false;
	text?: (text: string) => void | false;
}

export interface XmlElement {
	/** Local name, namespace prefix dropped (`a:t` → `t`). */
	name: string;
	/** Attributes as written, prefixes kept (`r:embed`); read them with `attr`. */
	attrs: XmlAttributes;
	children: XmlNode[];
}

export type XmlNode = XmlElement | string;

const TOKEN =
	/<(?:(\/)?([A-Za-z_][\w.-]*(?::[\w.-]+)?)((?:\s+[^\s=/>]+\s*=\s*(?:"[^"]*"|'[^']*'))*)\s*(\/)?>|!\[CDATA\[([\s\S]*?)\]\]>|!--[\s\S]*?-->|\?[\s\S]*?\?>|![^>]*>)/g;
const ATTRIBUTE = /([^\s=/>]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;
const ENTITY = /&(#x[0-9a-fA-F]+|#\d+|amp|lt|gt|quot|apos);/g;
const NAMED_ENTITIES: Readonly<Record<string, string>> = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'" };

export function decodeEntities(text: string): string {
	if (!text.includes("&")) return text;
	return text.replace(ENTITY, (match, body: string) => {
		if (NAMED_ENTITIES[body] !== undefined) return NAMED_ENTITIES[body];
		const code = Number.parseInt(body.slice(body[1] === "x" ? 2 : 1), body[1] === "x" ? 16 : 10);
		return Number.isFinite(code) && code >= 0 && code <= 0x10ffff ? String.fromCodePoint(code) : match;
	});
}

function parseAttributes(source: string): XmlAttributes {
	const attrs: Record<string, string> = {};
	if (!source) return attrs;
	for (const match of source.matchAll(ATTRIBUTE)) attrs[match[1]] = decodeEntities(match[2] ?? match[3] ?? "");
	return attrs;
}

/** Streams start tags, end tags and text (entities decoded, CDATA as text) in document order. */
export function scanXml(xml: string, handler: XmlHandler): void {
	// A fresh lastIndex per scan: callbacks may start another scan.
	const token = new RegExp(TOKEN);
	let cursor = 0;
	for (let match = token.exec(xml); match !== null; match = token.exec(xml)) {
		if (match.index > cursor && handler.text?.(decodeEntities(xml.slice(cursor, match.index))) === false) return;
		cursor = token.lastIndex;
		const [, closing, name, attributes, selfClosing, cdata] = match;
		if (name !== undefined) {
			const local = name.slice(name.indexOf(":") + 1);
			if (closing) {
				if (handler.close?.(local) === false) return;
			} else {
				if (handler.open?.(local, parseAttributes(attributes ?? ""), selfClosing !== undefined) === false) return;
				if (selfClosing !== undefined && handler.close?.(local) === false) return;
			}
		} else if (cdata !== undefined && handler.text?.(cdata) === false) {
			return;
		}
	}
}

/** A bounded reader requires a complete tree and may share a node budget across parts. */
export interface XmlBudget {
	nodesLeft: number;
	maxDepth: number;
}

/** The whole part as a tree; for the small parts (workbook, rels, slides). */
export function parseXml(xml: string, budget?: XmlBudget): XmlElement {
	const root: XmlElement = { name: "#document", attrs: {}, children: [] };
	const stack: XmlElement[] = [root];
	const append = (node: XmlNode) => {
		if (budget && --budget.nodesLeft < 0) throw new RangeError("XML node limit");
		stack[stack.length - 1].children.push(node);
	};
	scanXml(xml, {
		open: (name, attrs) => {
			if (budget && stack.length > budget.maxDepth) throw new RangeError("XML depth limit");
			const el: XmlElement = { name, attrs, children: [] };
			append(el);
			stack.push(el);
		},
		close: name => {
			if (budget && stack[stack.length - 1].name !== name) throw new Error("Mismatched XML tag");
			if (stack.length > 1) stack.pop();
		},
		text: append,
	});
	if (budget && (stack.length !== 1 || childElements(root).length !== 1)) throw new Error("Invalid XML part");
	return root;
}

export function childElements(element: XmlElement, name?: string): XmlElement[] {
	return element.children.filter(
		(child): child is XmlElement => typeof child !== "string" && (name === undefined || child.name === name),
	);
}

/** Descendants named `name`, in document order. */
export function findAll(element: XmlElement, name: string): XmlElement[] {
	const out: XmlElement[] = [];
	const visit = (node: XmlElement) => {
		for (const child of node.children) {
			if (typeof child === "string") continue;
			if (child.name === name) out.push(child);
			visit(child);
		}
	};
	visit(element);
	return out;
}

export function findFirst(element: XmlElement, name: string): XmlElement | undefined {
	for (const child of element.children) {
		if (typeof child === "string") continue;
		if (child.name === name) return child;
		const nested = findFirst(child, name);
		if (nested) return nested;
	}
	return undefined;
}

/** Collects raw `<t>` text inside `element`, skipping subtrees in `skip` and turning `<br>` into `\n` when `br` is set. */
export function collectText(element: XmlElement, opts?: { skip?: readonly string[]; br?: boolean }): string {
	let out = "";
	for (const child of element.children) {
		if (typeof child === "string") continue;
		if (child.name === "t") out += child.children.filter(node => typeof node === "string").join("");
		else if (opts?.br && child.name === "br") out += "\n";
		else if (!opts?.skip?.includes(child.name)) out += collectText(child, opts);
	}
	return out;
}

/** Attribute by local name: `attr(el, "embed")` reads `r:embed`. */
export function attr(element: XmlElement | undefined, name: string): string | undefined {
	if (!element) return undefined;
	if (element.attrs[name] !== undefined) return element.attrs[name];
	const suffix = `:${name}`;
	for (const key of Object.keys(element.attrs)) if (key.endsWith(suffix)) return element.attrs[key];
	return undefined;
}

/** A part path resolved against the part that references it (`ppt/slides/slide1.xml` + `../media/a.png`). */
export function resolvePartPath(sourcePart: string, target: string): string {
	let decoded = target;
	try {
		decoded = decodeURIComponent(target);
	} catch {
		// A stray `%` in a hand-made package: use the target as written.
	}
	const joined = decoded.startsWith("/")
		? decoded.slice(1)
		: sourcePart.slice(0, sourcePart.lastIndexOf("/") + 1) + decoded;
	const segments: string[] = [];
	for (const segment of joined.split("/")) {
		if (segment === "..") segments.pop();
		else if (segment && segment !== ".") segments.push(segment);
	}
	return segments.join("/");
}

export interface Relationship {
	type: string;
	/** Resolved part path, or the raw URL when `external`. */
	target: string;
	external: boolean;
}

export interface OfficePackage {
	paths(): string[];
	text(path: string, maxBytes?: number): Promise<{ text: string; complete: boolean } | null>;
	xml(path: string, maxBytes?: number): Promise<XmlElement | null>;
	/** A bounded read returns null for an oversized part, never partial bytes. */
	bytes(path: string, maxBytes?: number): Promise<Uint8Array | null>;
	rels(part: string): Promise<Map<string, Relationship>>;
}

/** JSZip's per-entry stream; present on every entry, missing from its typings. */
type ZipStream = {
	on(event: "data", cb: (chunk: Uint8Array) => void): ZipStream;
	on(event: "end", cb: () => void): ZipStream;
	on(event: "error", cb: (error: Error) => void): ZipStream;
	resume(): ZipStream;
	pause(): ZipStream;
};

/** Bound actual inflated bytes even if the archive's declared size is wrong. */
function readPrefix(entry: JSZip.JSZipObject, maxBytes: number, append: (chunk: Uint8Array) => void): Promise<boolean> {
	const stream = (entry as JSZip.JSZipObject & { internalStream(type: "uint8array"): ZipStream }).internalStream(
		"uint8array",
	);
	let bytes = 0;
	const { promise, resolve, reject } = Promise.withResolvers<boolean>();
	stream
		.on("data", chunk => {
			if (bytes > maxBytes) return;
			append(chunk.subarray(0, maxBytes - bytes));
			bytes += chunk.length;
			if (bytes > maxBytes) {
				stream.pause();
				resolve(false);
			}
		})
		.on("error", reject)
		.on("end", () => resolve(true))
		.resume();
	return promise;
}

async function readBytes(entry: JSZip.JSZipObject, maxBytes: number): Promise<Uint8Array | null> {
	const chunks: Uint8Array[] = [];
	let size = 0;
	const complete = await readPrefix(entry, maxBytes, chunk => {
		chunks.push(chunk);
		size += chunk.length;
	});
	if (!complete) return null;
	const data = new Uint8Array(size);
	let offset = 0;
	for (const chunk of chunks) {
		data.set(chunk, offset);
		offset += chunk.length;
	}
	return data;
}

/** Package part names are case-insensitive; zips store whatever case the writer used. */
export async function openPackage(data: Uint8Array): Promise<OfficePackage> {
	const zip = await JSZip.loadAsync(data);
	const entries = new Map<string, JSZip.JSZipObject>();
	zip.forEach((_, entry) => {
		if (!entry.dir) entries.set(entry.name.toLowerCase(), entry);
	});
	const entry = (path: string) => entries.get(path.replace(/^\//, "").toLowerCase());
	const relsCache = new Map<string, Promise<Map<string, Relationship>>>();
	const text = async (path: string, maxBytes = PART_TEXT_CAP) => {
		const found = entry(path);
		if (!found) return null;
		let text = "";
		const decoder = new TextDecoder();
		const complete = await readPrefix(found, maxBytes, chunk => {
			text += decoder.decode(chunk, { stream: true });
		});
		if (complete) text += decoder.decode();
		return { text, complete };
	};
	const xml = async (path: string, maxBytes?: number) => {
		const source = await text(path, maxBytes);
		return source ? parseXml(source.text) : null;
	};
	const loadRels = async (part: string): Promise<Map<string, Relationship>> => {
		const slash = part.lastIndexOf("/");
		const rels = new Map<string, Relationship>();
		const doc = await xml(`${part.slice(0, slash + 1)}_rels/${part.slice(slash + 1)}.rels`);
		if (!doc) return rels;
		for (const rel of findAll(doc, "Relationship")) {
			const id = attr(rel, "Id");
			const target = attr(rel, "Target");
			if (!id || target === undefined) continue;
			const external = attr(rel, "TargetMode") === "External";
			rels.set(id, {
				type: attr(rel, "Type") ?? "",
				target: external ? target : resolvePartPath(part, target),
				external,
			});
		}
		return rels;
	};
	return {
		paths: () => [...entries.values()].map(found => found.name),
		text,
		xml,
		bytes: async (path, maxBytes) => {
			const found = entry(path);
			if (!found) return null;
			return maxBytes === undefined ? found.async("uint8array") : readBytes(found, maxBytes);
		},
		rels: part => {
			let cached = relsCache.get(part);
			if (!cached) {
				cached = loadRels(part);
				relsCache.set(part, cached);
			}
			return cached;
		},
	};
}

/** Internal relationship whose type ends with `/<kind>` (`…/relationships/worksheet`). */
export function relIs(rel: Relationship | undefined, kind: string): rel is Relationship {
	return rel !== undefined && !rel.external && rel.type.endsWith(`/${kind}`);
}

export function findRel(rels: Map<string, Relationship>, kind: string): Relationship | undefined {
	for (const rel of rels.values()) if (relIs(rel, kind)) return rel;
	return undefined;
}

/** The main part a package's root relationships point at (`xl/workbook.xml`, `ppt/presentation.xml`). */
export async function mainPart(pkg: OfficePackage, fallback: string): Promise<string> {
	return findRel(await pkg.rels(""), "officeDocument")?.target ?? fallback;
}

const IMAGE_MIME: Readonly<Record<string, string>> = Object.fromEntries(
	"png:image/png jpg:image/jpeg jpeg:image/jpeg jpe:image/jpeg gif:image/gif bmp:image/bmp webp:image/webp avif:image/avif svg:image/svg+xml ico:image/x-icon"
		.split(" ")
		.map(pair => pair.split(":")),
);

/** MIME an <img> can show for this part, or null (EMF, WMF, TIFF…). */
export function imageMime(path: string): string | null {
	const ext = fileExtension(path);
	return Object.hasOwn(IMAGE_MIME, ext) ? IMAGE_MIME[ext] : null;
}

export interface PackageImage {
	name: string;
	mime: string;
	data: Uint8Array;
}

export function rasterMime(path: string): string | null {
	const mime = imageMime(path);
	return mime === "image/svg+xml" ? null : mime;
}

/** Optional embedded raster. A broken picture must not hide the rest of the document. */
export async function readRaster(pkg: OfficePackage, path: string, limit: number): Promise<PackageImage | null> {
	const mime = rasterMime(path);
	if (!mime) return null;
	const data = await pkg.bytes(path, limit).catch(() => null);
	return data?.length ? { name: path.slice(path.lastIndexOf("/") + 1), mime, data } : null;
}
