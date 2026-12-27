/** The YAML block at the top of a home repo document: its chips, and where the body starts. Read only: saves keep the text. */
import { parse } from "yaml";

export interface FrontmatterField {
	key: string;
	values: string[];
}

export interface HomeText {
	/** Offset of the first character after the block. */
	bodyStart: number;
	fields: FrontmatterField[];
	/** The block does not parse; its text is shown as it is. */
	invalid: boolean;
}

const BLOCK = /^\uFEFF?---[ \t]*\r?\n([\s\S]*?)^(?:---|\.\.\.)[ \t]*(?:\r?\n|$)/m;
const scalar = (value: unknown): string =>
	value === null || value === undefined ? "" : typeof value === "object" ? JSON.stringify(value) : String(value);

export function readFrontmatter(text: string): HomeText {
	const block = BLOCK.exec(text);
	// A horizontal rule can also open an ordinary document.
	if (block?.index !== 0 || !/^[^\s#:][^:\n]*:(?:\s|$)/m.test(block[1] ?? ""))
		return { bodyStart: 0, fields: [], invalid: false };
	const bodyStart = block[0].length;
	try {
		// Dates stay as written: the core schema has no timestamp type.
		const data: unknown = parse(block[1] ?? "", { schema: "core" });
		if (data === null || typeof data !== "object" || Array.isArray(data))
			return { bodyStart, fields: [], invalid: true };
		const fields = Object.entries(data).flatMap(([key, value]) => {
			const values = (Array.isArray(value) ? value : [value]).map(scalar).filter(Boolean);
			return values.length > 0 ? [{ key, values }] : [];
		});
		return { bodyStart, fields, invalid: false };
	} catch {
		return { bodyStart, fields: [], invalid: true };
	}
}
