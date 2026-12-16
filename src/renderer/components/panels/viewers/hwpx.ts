/** HWPX (OWPML) has its own parts and image manifest inside the ZIP. */
import {
	attr,
	childElements,
	findAll,
	findFirst,
	type OfficePackage,
	openPackage,
	type PackageImage,
	parseXml,
	rasterMime,
	readRaster,
	type XmlElement,
} from "./ooxml";

type Picture = { kind: "image" } & PackageImage;
export type HwpxBlock = { kind: "paragraph"; text: string } | { kind: "table"; rows: HwpxBlock[][][] } | Picture;

const MAX_SECTIONS = 64;
const MAX_XML_BYTES = 12 * 1024 * 1024;
const MAX_IMAGE_BYTES = 8 * 1024 * 1024;
const MAX_PREVIEW_TEXT = 512 * 1024;
const SECTION = /^Contents\/section(\d+)\.xml$/i;

/** Some writers omit the manifest and use the BinData filename stem as the id. */
async function picturePaths(pkg: OfficePackage, paths: string[]) {
	const byId = new Map<string, string>();
	for (const path of paths) {
		const match = /^BinData\/([^/\\:?#]+)\.[a-z0-9]+$/i.exec(path);
		if (match && rasterMime(path)) byId.set(match[1], path);
	}
	const manifest = await pkg.bytes("Contents/content.hpf", 512 * 1024).catch(() => null);
	if (!manifest) return byId;
	try {
		const root = parseXml(new TextDecoder().decode(manifest), { nodesLeft: 10_000, maxDepth: 32 });
		for (const item of findAll(root, "item")) {
			const id = attr(item, "id");
			if (!id) continue;
			// Only an immediate child of the package's BinData folder, never a URL.
			const path = /^(?:\.\.\/|\/)?(BinData\/[^/\\:?#]+)$/i.exec(attr(item, "href") ?? "")?.[1];
			if (path && rasterMime(path)) byId.set(id, path);
			else byId.delete(id);
		}
	} catch {
		// A damaged manifest still leaves the filenames usable.
	}
	return byId;
}

async function picture(pkg: OfficePackage, path: string, limit: number): Promise<Picture | null> {
	const image = await readRaster(pkg, path, limit);
	return image && { kind: "image", ...image };
}

type ReadPicture = (id: string) => Promise<Picture | null>;

async function readBlocks(root: XmlElement, readPicture: ReadPicture): Promise<HwpxBlock[]> {
	const blocks: HwpxBlock[] = [];
	let text = "";
	const flush = () => {
		if (text.trim()) blocks.push({ kind: "paragraph", text });
		text = "";
	};
	// A run can hold a table or picture between two text spans. Each cell has
	// its own paragraph list, which must never leak into the enclosing paragraph.
	const visit = async (container: XmlElement) => {
		for (const node of childElements(container)) {
			if (node.name === "p") {
				flush();
				await visit(node);
				flush();
			} else if (node.name === "run" || node.name === "subList") {
				await visit(node);
			} else if (node.name === "t") {
				for (const span of node.children) {
					if (typeof span === "string") text += span;
					else if (span.name === "lineBreak") text += "\n";
					else if (span.name === "tab") text += "\t";
					else if (span.name === "nbSpace") text += "\u00a0";
				}
			} else if (node.name === "tbl") {
				flush();
				const rows: HwpxBlock[][][] = [];
				for (const tr of childElements(node, "tr")) {
					const row: HwpxBlock[][] = [];
					for (const tc of childElements(tr, "tc")) row.push(await readBlocks(tc, readPicture));
					if (row.length) rows.push(row);
				}
				if (rows.length) blocks.push({ kind: "table", rows });
			} else if (node.name === "pic" || node.name === "img") {
				const id = attr(findFirst(node, "img") ?? node, "binaryItemIDRef");
				const image = id && (await readPicture(id));
				if (image) {
					flush();
					blocks.push(image);
				}
			}
		}
	};
	await visit(root);
	flush();
	return blocks;
}

async function preview(pkg: OfficePackage): Promise<HwpxBlock | null> {
	const bytes = await pkg.bytes("Preview/PrvText.txt", MAX_PREVIEW_TEXT).catch(() => null);
	if (bytes) {
		try {
			const encoding = bytes[0] === 0xff && bytes[1] === 0xfe ? "utf-16le" : "utf-8";
			const text = new TextDecoder(encoding, { fatal: true }).decode(bytes);
			if (text.trim()) return { kind: "paragraph", text };
		} catch {
			// A damaged text preview can still have a readable cover.
		}
	}
	return picture(pkg, "Preview/PrvImage.png", MAX_IMAGE_BYTES);
}

export async function readHwpx(data: Uint8Array): Promise<HwpxBlock[]> {
	const pkg = await openPackage(data);
	const paths = pkg.paths();
	const sections = paths.flatMap(path => {
		const match = SECTION.exec(path);
		return match ? [{ path, index: Number(match[1]) }] : [];
	});
	sections.sort((a, b) => a.index - b.index);
	const byId = await picturePaths(pkg, paths);
	// Inflate each path once but charge each occurrence a view would decode again.
	const pictures = new Map<string, Picture | null>();
	let imageBytes = 3 * MAX_IMAGE_BYTES;
	let imagesLeft = 64;
	const readPicture: ReadPicture = async id => {
		const path = byId.get(id);
		if (!path || imageBytes <= 0 || --imagesLeft < 0) return null;
		let image = pictures.get(path);
		if (image === undefined) {
			const limit = Math.min(imageBytes, MAX_IMAGE_BYTES);
			image = await picture(pkg, path, limit);
			pictures.set(path, image);
			if (!image) imageBytes -= limit;
		}
		if (!image || image.data.length > imageBytes) return null;
		imageBytes -= image.data.length;
		return image;
	};

	const blocks: HwpxBlock[] = [];
	const budget = { nodesLeft: 80_000, maxDepth: 64 };
	let xmlBytes = MAX_XML_BYTES;
	let partial = sections.length > MAX_SECTIONS;
	for (const { path } of sections.slice(0, MAX_SECTIONS)) {
		const part = await pkg.bytes(path, xmlBytes).catch(() => null);
		if (!part) {
			partial = true;
			break;
		}
		xmlBytes -= part.length;
		try {
			const root = parseXml(new TextDecoder("utf-8", { fatal: true }).decode(part), budget);
			blocks.push(...(await readBlocks(childElements(root)[0], readPicture)));
		} catch {
			partial = true;
			if (budget.nodesLeft <= 0) break;
		}
	}
	if (!blocks.length || partial) {
		const fallback = await preview(pkg);
		if (fallback) return [fallback];
	}
	return blocks;
}
