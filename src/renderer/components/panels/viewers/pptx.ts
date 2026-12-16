/**
 * PowerPoint (.pptx) reading for the Files drawer's preview: slides
 * in presentation order with titles, paragraphs, table cells, embedded images,
 * and speaker notes. Loaded lazily with JSZip.
 */
import {
	attr,
	childElements,
	collectText,
	findAll,
	findFirst,
	findRel,
	imageMime,
	mainPart,
	type OfficePackage,
	openPackage,
	type PackageImage,
	parseXml,
	rasterMime,
	readRaster,
	relIs,
	type XmlElement,
} from "./ooxml";

export interface SlideParagraph {
	text: string;
	level: number;
}

export interface SlideTable {
	/** Position in the text flow, including tables inside groups. */
	afterParagraph: number;
	header: boolean;
	rows: string[][];
}

export type SlideImage = PackageImage;

export interface Slide {
	number: number;
	title: string | null;
	paragraphs: SlideParagraph[];
	tables: SlideTable[];
	images: SlideImage[];
	cover?: SlideImage;
	skippedImages: number;
	notes: string[];
	hidden: boolean;
}

export interface SlideText {
	title: string | null;
	paragraphs: SlideParagraph[];
	tables: SlideTable[];
	imageIds: string[];
	backgroundId?: string;
	linkedImages: number;
	hidden: boolean;
}

const TITLE_TYPES = new Set(["title", "ctrTitle"]);
const CHROME_TYPES = new Set(["sldNum", "dt", "ftr", "hdr", "sldImg"]);
const PARA_OPTS = { skip: ["pPr", "rPr"], br: true } as const;
const paragraphText = (paragraph: XmlElement) => collectText(paragraph, PARA_OPTS);

function bodyParagraphs(txBody: XmlElement | undefined): SlideParagraph[] {
	if (!txBody) return [];
	const paragraphs: SlideParagraph[] = [];
	for (const p of childElements(txBody, "p")) {
		const text = paragraphText(p);
		if (!text.trim()) continue;
		const level = Number(attr(childElements(p, "pPr")[0], "lvl") ?? 0);
		paragraphs.push({ text, level: Number.isInteger(level) && level > 0 ? level : 0 });
	}
	return paragraphs;
}

/** Extracts text, titles, tables, and image references from a slide or notes XML part. */
export function extractSlideText(xml: string, placeholder?: string): SlideText {
	const root = parseXml(xml);
	const slide = findFirst(root, "sld") ?? findFirst(root, "notes") ?? root;
	const titles: string[] = [];
	const tables: SlideTable[] = [];
	const paragraphs: SlideParagraph[] = [];

	const visit = (container: XmlElement) => {
		for (const shape of childElements(container)) {
			if (shape.name === "grpSp") visit(shape);
			else if (shape.name === "sp") {
				const ph = findFirst(childElements(shape, "nvSpPr")[0] ?? shape, "ph");
				const type = attr(ph, "type");
				if (placeholder !== undefined) {
					if (ph && (type ?? "body") === placeholder)
						paragraphs.push(...bodyParagraphs(childElements(shape, "txBody")[0]));
					continue;
				}
				if (type && CHROME_TYPES.has(type)) continue;
				const text = bodyParagraphs(childElements(shape, "txBody")[0]);
				if (type && TITLE_TYPES.has(type)) titles.push(text.map(p => p.text).join(" "));
				else paragraphs.push(...text);
			} else if (shape.name === "graphicFrame" && placeholder === undefined) {
				for (const table of findAll(shape, "tbl")) {
					const rows = childElements(table, "tr").map(row =>
						childElements(row, "tc").map(cell => findAll(cell, "p").map(paragraphText).join("\n")),
					);
					if (rows.some(row => row.length)) {
						const firstRow = attr(childElements(table, "tblPr")[0], "firstRow");
						tables.push({
							afterParagraph: paragraphs.length,
							header: firstRow === "1" || firstRow === "true",
							rows,
						});
					}
				}
			}
		}
	};
	const tree = findFirst(slide, "spTree");
	if (tree) visit(tree);

	const imageIds: string[] = [];
	let linkedImages = 0;
	if (placeholder === undefined) {
		for (const blip of findAll(slide, "blip")) {
			const embed = attr(blip, "embed");
			if (embed) {
				if (!imageIds.includes(embed)) imageIds.push(embed);
			} else if (attr(blip, "link")) linkedImages++;
		}
	}
	const background = findFirst(slide, "bg");
	return {
		title: titles.filter(t => t.trim()).join(" ") || null,
		paragraphs,
		tables,
		imageIds,
		backgroundId: background && attr(findFirst(background, "blip"), "embed"),
		linkedImages,
		hidden: attr(slide, "show") === "0",
	};
}

async function slidePaths(pkg: OfficePackage): Promise<string[]> {
	const presentationPath = await mainPart(pkg, "ppt/presentation.xml");
	const presentation = await pkg.xml(presentationPath);
	if (presentation) {
		const rels = await pkg.rels(presentationPath);
		const ordered = findAll(presentation, "sldId")
			// A slide has both a numeric id and a relationship id. Only the latter gives the order.
			.map(id => rels.get(Object.entries(id.attrs).find(([key]) => key.endsWith(":id"))?.[1] ?? id.attrs.id))
			.flatMap(rel => (relIs(rel, "slide") ? [rel.target] : []));
		if (ordered.length > 0) return ordered;
	}
	return pkg
		.paths()
		.flatMap(path => {
			const match = /^ppt\/slides\/slide(\d+)\.xml$/i.exec(path);
			return match ? [{ path, index: Number(match[1]) }] : [];
		})
		.sort((a, b) => a.index - b.index)
		.map(slide => slide.path);
}

async function readSlide(pkg: OfficePackage, path: string, number: number): Promise<Slide> {
	const xml = await pkg.text(path);
	const text = xml ? extractSlideText(xml.text) : null;
	const rels = await pkg.rels(path);
	const cover = number === 1 && text ? await readCover(pkg, text) : undefined;
	const images: SlideImage[] = [];
	let skippedImages = text?.linkedImages ?? 0;
	for (const id of text?.imageIds ?? []) {
		if (cover && id === text?.backgroundId) continue;
		const rel = rels.get(id);
		const mime = rel && !rel.external ? imageMime(rel.target) : null;
		const data = rel && mime ? await pkg.bytes(rel.target) : null;
		if (rel && mime && data) images.push({ name: rel.target.slice(rel.target.lastIndexOf("/") + 1), mime, data });
		else skippedImages++;
	}
	const notesRel = findRel(rels, "notesSlide");
	const notesXml = notesRel ? await pkg.text(notesRel.target) : null;
	return {
		number,
		title: text?.title ?? null,
		paragraphs: text?.paragraphs ?? [],
		tables: text?.tables ?? [],
		images,
		cover,
		skippedImages,
		notes: notesXml ? extractSlideText(notesXml.text, "body").paragraphs.map(p => p.text) : [],
		hidden: text?.hidden ?? false,
	};
}

/** A cover made mostly of drawings/backgrounds can leave only its heading in the text preview. */
async function readCover(pkg: OfficePackage, first: SlideText): Promise<SlideImage | undefined> {
	if (first.imageIds.some(id => id !== first.backgroundId) || first.tables.length || first.paragraphs.length > 1)
		return;
	if ((first.paragraphs[0]?.text.length ?? 0) > 80) return;
	const path = pkg.paths().find(name => /^docProps\/thumbnail\.\w+$/i.test(name) && rasterMime(name));
	if (path) return (await readRaster(pkg, path, 2 * 1024 * 1024)) ?? undefined;
}

export async function readPresentation(data: Uint8Array): Promise<Slide[]> {
	const pkg = await openPackage(data);
	const paths = await slidePaths(pkg);
	return Promise.all(paths.map((path, index) => readSlide(pkg, path, index + 1)));
}
