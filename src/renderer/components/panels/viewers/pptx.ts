/**
 * PowerPoint (.pptx) reading for the Files drawer's simplified preview: slides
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
	parseXml,
	relIs,
	type XmlElement,
} from "./ooxml";

export interface SlideParagraph {
	text: string;
	level: number;
}

export interface SlideImage {
	name: string;
	mime: string;
	data: Uint8Array;
}

export interface Slide {
	number: number;
	title: string | null;
	paragraphs: SlideParagraph[];
	images: SlideImage[];
	skippedImages: number;
	notes: string[];
	hidden: boolean;
}

export interface SlideText {
	title: string | null;
	paragraphs: SlideParagraph[];
	imageIds: string[];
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
				for (const row of findAll(shape, "tr")) {
					const cells = childElements(row, "tc").map(cell =>
						findAll(cell, "p")
							.map(paragraphText)
							.filter(text => text.trim())
							.join(" "),
					);
					if (cells.some(Boolean)) paragraphs.push({ text: cells.join(" | "), level: 0 });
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
	return {
		title: titles.filter(t => t.trim()).join(" ") || null,
		paragraphs,
		imageIds,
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
			.map(id => rels.get(attr(id, "id") ?? ""))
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
	const images: SlideImage[] = [];
	let skippedImages = text?.linkedImages ?? 0;
	for (const id of text?.imageIds ?? []) {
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
		images,
		skippedImages,
		notes: notesXml ? extractSlideText(notesXml.text, "body").paragraphs.map(p => p.text) : [],
		hidden: text?.hidden ?? false,
	};
}

export async function readPresentation(data: Uint8Array): Promise<Slide[]> {
	const pkg = await openPackage(data);
	const paths = await slidePaths(pkg);
	return Promise.all(paths.map((path, index) => readSlide(pkg, path, index + 1)));
}
