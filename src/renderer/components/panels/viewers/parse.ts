/**
 * Pure parsers for the Files drawer's JSON, notebook and hex viewers.
 */
import { isRecord, readNotebookDoc } from "./notebook-document";

/** Pretty JSON, or each JSON Lines record pretty-printed; null when any part fails to parse. */
export function prettyJson(text: string, lines: boolean): string | null {
	try {
		if (!lines) return JSON.stringify(JSON.parse(text), null, 2);
		return text
			.split(/\r?\n/)
			.filter(line => line.trim() !== "")
			.map(line => JSON.stringify(JSON.parse(line), null, 2))
			.join("\n");
	} catch {
		return null;
	}
}

export type NotebookOutput =
	| { kind: "text"; text: string }
	| { kind: "image"; mime: "image/png" | "image/jpeg" | "image/gif"; base64: string }
	| { kind: "html"; html: string };

export type NotebookCell =
	| { kind: "markdown"; source: string }
	| { kind: "code"; source: string; executionCount: number | null; outputs: NotebookOutput[] }
	| { kind: "raw"; source: string };

export interface Notebook {
	language: string;
	cells: NotebookCell[];
}

const IMAGE_MIMES = ["image/png", "image/jpeg", "image/gif"] as const;

function multilineText(value: unknown): string | null {
	if (typeof value === "string") return value;
	return Array.isArray(value) && value.every(part => typeof part === "string") ? value.join("") : null;
}

/** One nbformat output as the viewers show it: HTML, then an image, then text, as Jupyter prefers them. */
export function parseOutput(raw: unknown): NotebookOutput[] {
	if (!isRecord(raw) || typeof raw.output_type !== "string") return [];
	if (raw.output_type === "stream") {
		const text = raw.text === undefined ? "" : multilineText(raw.text);
		return text !== null ? [{ kind: "text", text }] : [];
	}
	if (raw.output_type === "error") {
		if (
			raw.traceback !== undefined &&
			!(Array.isArray(raw.traceback) && raw.traceback.every(s => typeof s === "string"))
		) {
			return [];
		}
		const ename = typeof raw.ename === "string" ? raw.ename : "Error";
		const evalue = typeof raw.evalue === "string" ? raw.evalue : "";
		return [{ kind: "text", text: raw.traceback ? raw.traceback.join("\n") : `${ename}: ${evalue}` }];
	}
	if (raw.output_type === "execute_result" || raw.output_type === "display_data") {
		const data = isRecord(raw.data) ? raw.data : {};
		const html = multilineText(data["text/html"]);
		if (html?.trim()) return [{ kind: "html", html }];
		for (const mime of IMAGE_MIMES) {
			const base64 = multilineText(data[mime])?.replace(/\s+/g, "") ?? "";
			if (base64 && /^[A-Za-z0-9+/]+=*$/.test(base64)) return [{ kind: "image", mime, base64 }];
		}
		const text = multilineText(data["text/plain"]);
		return text ? [{ kind: "text", text }] : [];
	}
	return [];
}

/** Parse an .ipynb document; null when it isn't a notebook. */
export function parseNotebook(text: string): Notebook | null {
	const doc = readNotebookDoc(text);
	if (!doc) return null;
	const cells: NotebookCell[] = [];
	for (const cell of doc.cells) {
		if (typeof cell.raw.cell_type !== "string") continue;
		const source = multilineText(cell.raw.source) ?? "";
		cells.push(
			cell.kind === "code"
				? { kind: "code", source, executionCount: cell.executionCount, outputs: cell.outputs.flatMap(parseOutput) }
				: { kind: cell.kind, source },
		);
	}
	return { language: doc.language, cells };
}

/** Classic `hexdump -C` layout: offset, 16 hex bytes in two groups, printable ASCII. */
export function hexDump(data: Uint8Array): string {
	const out: string[] = [];
	for (let offset = 0; offset < data.length; offset += 16) {
		let hex = "";
		let ascii = "";
		for (let i = 0; i < 16; i++) {
			const byte = data[offset + i];
			if (i === 8) hex += " ";
			if (byte === undefined) {
				hex += "   ";
				continue;
			}
			hex += `${byte.toString(16).padStart(2, "0")} `;
			ascii += byte >= 0x20 && byte < 0x7f ? String.fromCharCode(byte) : ".";
		}
		out.push(`${offset.toString(16).padStart(8, "0")}  ${hex} |${ascii}|`);
	}
	return out.join("\n");
}
