/**
 * Excel workbook (.xlsx) reading for the Files drawer: the sheet list,
 * shared strings and number formats, and one sheet at a time as a grid of
 * display strings capped at XLSX_ROW_CAP × XLSX_COLUMN_CAP. Cells show their
 * cached values (formulas are not evaluated) formatted with the cell's number
 * format. Loaded lazily with JSZip.
 */
import {
	attr,
	childElements,
	collectText,
	findAll,
	findFirst,
	findRel,
	mainPart,
	openPackage,
	relIs,
	scanXml,
} from "./ooxml";

export const XLSX_ROW_CAP = 1000;
export const XLSX_COLUMN_CAP = 50;

export interface SheetRef {
	name: string;
	/** Worksheet part; null for a chart or dialog sheet, which has no cells. */
	path: string | null;
}

export interface SheetCell {
	text: string;
	/** Numbers and dates align right, like the spreadsheet does. */
	numeric: boolean;
}

export interface SheetGrid {
	rows: SheetCell[][];
	columns: number;
	clippedRows: boolean;
	clippedColumns: boolean;
}

/** What formatting a cell needs from the rest of the workbook. */
export interface SheetContext {
	sharedStrings: readonly string[];
	/** Number format code per cell style (`s` attribute) index. */
	formats: readonly string[];
	date1904: boolean;
}

export interface WorkbookFile {
	sheets: SheetRef[];
	readSheet(index: number): Promise<SheetGrid>;
}

/** Built-in number formats (ECMA-376 §18.8.30); 14 and 22 use an unambiguous ISO order. */
const BUILTIN_FORMATS: Readonly<Record<number, string>> = Object.fromEntries(
	(
		"0=General|1=0|2=0.00|3=#,##0|4=#,##0.00|9=0%|10=0.00%|11=0.00E+00|12=# ?/?|13=# ??/??|" +
		"14=yyyy-mm-dd|15=d-mmm-yy|16=d-mmm|17=mmm-yy|18=h:mm AM/PM|19=h:mm:ss AM/PM|20=h:mm|21=h:mm:ss|22=yyyy-mm-dd h:mm|" +
		"37=#,##0 ;(#,##0)|38=#,##0 ;[Red](#,##0)|39=#,##0.00;(#,##0.00)|40=#,##0.00;[Red](#,##0.00)|" +
		"45=mm:ss|46=[h]:mm:ss|47=mm:ss.0|48=##0.0E+0|49=@"
	)
		.split("|")
		.map(entry => {
			const eq = entry.indexOf("=");
			return [Number(entry.slice(0, eq)), entry.slice(eq + 1)];
		}),
);

/** Excel escapes control characters in strings as `_xHHHH_`. */
const unescapeExcel = (text: string) =>
	text.includes("_x")
		? text.replace(/_x([0-9A-Fa-f]{4})_/g, (_, hex: string) => String.fromCharCode(Number.parseInt(hex, 16)))
		: text;

export async function openWorkbook(data: Uint8Array): Promise<WorkbookFile> {
	const pkg = await openPackage(data);
	const workbookPath = await mainPart(pkg, "xl/workbook.xml");
	const workbook = await pkg.xml(workbookPath);
	if (!workbook) throw new Error("No workbook part in this file");
	const rels = await pkg.rels(workbookPath);

	const declared = findAll(workbook, "sheet");
	const visible = declared.filter(sheet => {
		const state = attr(sheet, "state");
		return state !== "hidden" && state !== "veryHidden";
	});
	const sheets: SheetRef[] = (visible.length > 0 ? visible : declared).map(sheet => {
		const rel = rels.get(attr(sheet, "id") ?? "");
		return { name: attr(sheet, "name") ?? "", path: relIs(rel, "worksheet") ? rel.target : null };
	});

	const sstPath = findRel(rels, "sharedStrings")?.target;
	const sstDoc = sstPath ? await pkg.xml(sstPath) : null;
	const sharedStrings = sstDoc
		? findAll(sstDoc, "si").map(si => unescapeExcel(collectText(si, { skip: ["rPh"] })))
		: [];

	const stylesPath = findRel(rels, "styles")?.target;
	const styles = stylesPath ? await pkg.xml(stylesPath) : null;
	const custom: Record<number, string> = {};
	for (const format of styles ? findAll(styles, "numFmt") : []) {
		custom[Number(attr(format, "numFmtId"))] = attr(format, "formatCode") ?? "General";
	}
	const cellXfs = styles ? findFirst(styles, "cellXfs") : undefined;
	const formats = cellXfs
		? childElements(cellXfs, "xf").map(xf => {
				const id = Number(attr(xf, "numFmtId") ?? 0);
				return custom[id] ?? BUILTIN_FORMATS[id] ?? "General";
			})
		: [];

	const pr = attr(findFirst(workbook, "workbookPr"), "date1904");
	const context: SheetContext = { sharedStrings, formats, date1904: pr === "1" || pr === "true" };
	return {
		sheets,
		readSheet: async index => {
			const path = sheets[index]?.path;
			const xml = path ? await pkg.text(path) : null;
			return xml
				? sheetToRows(xml.text, context, xml.complete)
				: { rows: [], columns: 0, clippedRows: false, clippedColumns: false };
		},
	};
}

/** `AB12` → { column: 28, row: 12 }; either part may be absent. */
function parseCellRef(ref: string): { column: number | null; row: number | null } {
	const match = /^\$?([A-Za-z]*)\$?(\d*)$/.exec(ref);
	if (!match) return { column: null, row: null };
	let column = 0;
	for (const letter of match[1].toUpperCase()) column = column * 26 + (letter.charCodeAt(0) - 64);
	return { column: column || null, row: match[2] ? Number(match[2]) : null };
}

/** One worksheet part to a dense grid of display strings. `complete` false means the part was cut at the size cap. */
export function sheetToRows(
	xml: string,
	context: SheetContext,
	complete = true,
	caps: { rows: number; columns: number } = { rows: XLSX_ROW_CAP, columns: XLSX_COLUMN_CAP },
): SheetGrid {
	const source = complete ? xml : xml.slice(0, xml.lastIndexOf("<"));
	const cells = new Map<number, Map<number, SheetCell>>();
	let lastRow = 0;
	let lastColumn = 0;
	let clippedRows = !complete;
	let clippedColumns = false;
	let row = 0;
	let column = 0;
	let cell: { column: number; type: string; style: number } | null = null;
	let value = "";
	let inline = "";
	let capture: "v" | "t" | null = null;
	let inInline = false;
	let phonetic = 0;

	scanXml(source, {
		open: (name, attrs) => {
			if (name === "row") {
				const r = Number(attrs.r);
				row = Number.isInteger(r) && r > 0 ? r : row + 1;
				column = 0;
			} else if (name === "c") {
				const ref = parseCellRef(attrs.r ?? "");
				column = ref.column ?? column + 1;
				if (ref.row !== null && ref.row !== row) row = ref.row;
				cell = { column, type: attrs.t ?? "n", style: Number(attrs.s ?? 0) };
				value = "";
				inline = "";
			} else if (cell && name === "v") capture = "v";
			else if (cell && name === "is") inInline = true;
			else if (inInline && name === "rPh") phonetic++;
			else if (inInline && phonetic === 0 && name === "t") capture = "t";
		},
		text: text => {
			if (capture === "v") value += text;
			else if (capture === "t") inline += text;
		},
		close: name => {
			if (name === "v" || name === "t") capture = null;
			else if (name === "rPh") phonetic = Math.max(0, phonetic - 1);
			else if (name === "is") inInline = false;
			else if (name === "c" && cell) {
				const display = cellDisplay(cell.type, cell.style, value, inline, context);
				if (display.text !== "") {
					if (row > caps.rows) {
						clippedRows = true;
						return false;
					}
					if (cell.column > caps.columns) {
						clippedColumns = true;
					} else {
						let cellsInRow = cells.get(row);
						if (!cellsInRow) {
							cellsInRow = new Map();
							cells.set(row, cellsInRow);
						}
						cellsInRow.set(cell.column, display);
						lastRow = Math.max(lastRow, row);
						lastColumn = Math.max(lastColumn, cell.column);
					}
				}
				cell = null;
			}
		},
	});

	const empty: SheetCell = { text: "", numeric: false };
	return {
		rows: Array.from({ length: lastRow }, (_, r) =>
			Array.from({ length: lastColumn }, (_, c) => cells.get(r + 1)?.get(c + 1) ?? empty),
		),
		columns: lastColumn,
		clippedRows,
		clippedColumns,
	};
}

function cellDisplay(type: string, style: number, value: string, inline: string, context: SheetContext): SheetCell {
	if (type === "s") return { text: context.sharedStrings[Number(value)] ?? "", numeric: false };
	if (type === "inlineStr") return { text: unescapeExcel(inline), numeric: false };
	if (type === "str") return { text: unescapeExcel(value), numeric: false };
	if (type === "b")
		return { text: value ? (value === "1" || value === "true" ? "TRUE" : "FALSE") : "", numeric: false };
	if (type === "e" || type === "d") return { text: value, numeric: false };
	const number = Number(value);
	if (!value.trim() || !Number.isFinite(number)) return { text: value, numeric: false };
	return { text: formatNumber(number, context.formats[style] ?? "General", context.date1904), numeric: true };
}

// ---------------------------------------------------------------------------
// Number formats

type FormatToken =
	| { kind: "literal"; text: string }
	| { kind: "code"; text: string }
	| { kind: "elapsed"; unit: "h" | "m" | "s" };

/** Splits a format code at unquoted, unescaped `;`. */
function formatSections(code: string): string[] {
	const sections: string[] = [];
	let current = "";
	let quoted = false;
	let bracket = false;
	for (let i = 0; i < code.length; i++) {
		const ch = code[i];
		if (ch === "\\" && !quoted) {
			current += ch + (code[++i] ?? "");
			continue;
		}
		if (ch === '"') quoted = !quoted;
		else if (!quoted && ch === "[") bracket = true;
		else if (!quoted && ch === "]") bracket = false;
		if (ch === ";" && !quoted && !bracket) {
			sections.push(current);
			current = "";
		} else current += ch;
	}
	sections.push(current);
	return sections;
}

/** One section into literal text and format characters; colors, conditions and locale tags dropped. */
function tokenizeFormat(section: string): FormatToken[] {
	const tokens: FormatToken[] = [];
	const push = (token: FormatToken) => {
		const last = tokens[tokens.length - 1];
		if (last && last.kind === token.kind && token.kind !== "elapsed" && last.kind !== "elapsed")
			last.text += token.text;
		else tokens.push(token);
	};
	for (let i = 0; i < section.length; i++) {
		const ch = section[i];
		if (ch === '"') {
			const end = section.indexOf('"', i + 1);
			push({ kind: "literal", text: section.slice(i + 1, end === -1 ? undefined : end) });
			i = end === -1 ? section.length : end;
		} else if (ch === "\\") push({ kind: "literal", text: section[++i] ?? "" });
		else if (ch === "_") {
			push({ kind: "literal", text: " " });
			i++;
		} else if (ch === "*") i++;
		else if (ch === "[") {
			const end = section.indexOf("]", i + 1);
			const inner = section.slice(i + 1, end === -1 ? undefined : end);
			i = end === -1 ? section.length : end;
			const currency = /^\$([^-]*)/.exec(inner);
			if (/^(h+|m+|s+)$/i.test(inner))
				tokens.push({ kind: "elapsed", unit: inner[0].toLowerCase() as "h" | "m" | "s" });
			else if (currency) push({ kind: "literal", text: currency[1] });
		} else push({ kind: /[0#?.,%+\-/:@ A-Za-z]/.test(ch) ? "code" : "literal", text: ch });
	}
	return tokens;
}

function formatExp(value: number, decimals: number, expDigits: number, plusSign: boolean, trimZero = false): string {
	const [rawMantissa, power] = value.toExponential(decimals).split("e");
	const mantissa = trimZero ? rawMantissa.replace(/\.?0+$/, "") : rawMantissa;
	const powerValue = Number(power);
	const sign = powerValue < 0 ? "-" : plusSign ? "+" : "";
	return `${mantissa}E${sign}${String(Math.abs(powerValue)).padStart(expDigits, "0")}`;
}

/** Excel's General: integers as is, otherwise about ten significant digits. */
function formatGeneral(value: number): string {
	const mag = Math.abs(value);
	if (mag !== 0 && (mag >= 1e11 || mag < 1e-9)) return formatExp(value, 5, 2, true, true);
	return Number.isInteger(value) ? String(value) : String(Number(value.toPrecision(10)));
}

export function formatNumber(value: number, code: string, date1904 = false): string {
	const sections = formatSections(code);
	let section = sections[0] ?? "General";
	let number = value;
	let sign = "";
	if (value < 0 && sections[1]) {
		section = sections[1];
		number = -value;
	} else if (value === 0 && sections[2]) section = sections[2];
	else if (value < 0) {
		sign = "-";
		number = -value;
	}
	const tokens = tokenizeFormat(section);
	const codeText = tokens.map(token => (token.kind === "code" ? token.text : "")).join("");
	if (!codeText.trim() && tokens.every(token => token.kind !== "elapsed")) {
		return tokens.map(token => (token.kind === "literal" ? token.text : "")).join("");
	}
	if (/general/i.test(codeText) || codeText.trim() === "@") return sign + formatGeneral(number);
	if (
		tokens.some(token => token.kind === "elapsed") ||
		/[yYdDhHsS]/.test(codeText) ||
		/^[^0#?]*[mM][^0#?]*$/.test(codeText)
	) {
		return formatDate(value, tokens, date1904);
	}
	if (/[?]\/[?\d]/.test(codeText)) return sign + formatGeneral(number);
	return sign + formatNumeric(number, tokens);
}

function formatNumeric(value: number, tokens: FormatToken[]): string {
	const pieces = tokens.flatMap(token =>
		token.kind === "literal"
			? [{ literal: true, ch: token.text }]
			: token.kind === "code"
				? [...token.text].map(ch => ({ literal: false, ch }))
				: [],
	);
	const first = pieces.findIndex(p => !p.literal && /[0#?]/.test(p.ch));
	const last = pieces.findLastIndex(p => !p.literal && /[0#?]/.test(p.ch));
	if (first === -1) return formatGeneral(value);
	const outside = (part: typeof pieces) => part.map(p => (p.literal || p.ch !== "," ? p.ch : "")).join("");
	const numberPart = pieces
		.slice(first, last + 1)
		.filter(p => !p.literal)
		.map(p => p.ch)
		.join("");
	const percents = pieces.filter(p => !p.literal && p.ch === "%").length;
	let trailingCommas = 0;
	while (pieces[last + 1 + trailingCommas]?.ch === "," && !pieces[last + 1 + trailingCommas].literal) trailingCommas++;
	const scaled = (value * 100 ** percents) / 1000 ** trailingCommas;
	const exponent = /[Ee][+-]/.exec(numberPart);
	const [integerPart, fracPart = ""] = (exponent ? numberPart.slice(0, exponent.index) : numberPart).split(".");
	const decimals = fracPart.match(/[0#?]/g)?.length ?? 0;
	let body: string;
	if (exponent) {
		body = formatExp(
			scaled,
			decimals,
			numberPart.slice(exponent.index + 2).replace(/[^0#?]/g, "").length || 1,
			exponent[0][1] === "+",
		);
	} else {
		body = new Intl.NumberFormat("en-US", {
			minimumFractionDigits: fracPart.match(/0/g)?.length ?? 0,
			maximumFractionDigits: decimals,
			useGrouping: integerPart.includes(","),
		}).format(scaled);
		if (!integerPart.includes("0") && body.startsWith("0.")) body = body.slice(1);
	}
	return outside(pieces.slice(0, first)) + body + outside(pieces.slice(last + 1));
}

const MONTHS = "January February March April May June July August September October November December".split(" ");
const WEEKDAYS = "Sunday Monday Tuesday Wednesday Thursday Friday Saturday".split(" ");
const pad2 = (n: number) => String(n).padStart(2, "0");

/** Serial day number → UTC calendar parts (Excel's 1900 system keeps its fictitious 1900-02-29). */
function serialParts(serial: number, date1904: boolean) {
	let days = Math.floor(serial);
	let seconds = Math.round((serial - days) * 86_400);
	if (seconds >= 86_400) {
		days += 1;
		seconds -= 86_400;
	}
	const date = new Date(
		(date1904 ? Date.UTC(1904, 0, 1) : Date.UTC(1899, 11, days < 60 ? 31 : 30)) + days * 86_400_000,
	);
	return {
		year: date.getUTCFullYear(),
		month: date.getUTCMonth(),
		day: date.getUTCDate(),
		weekday: date.getUTCDay(),
		hours: Math.floor(seconds / 3600),
		minutes: Math.floor(seconds / 60) % 60,
		seconds: seconds % 60,
		fraction: serial - Math.floor(serial),
	};
}

function formatDate(serial: number, tokens: FormatToken[], date1904: boolean): string {
	const parts = serialParts(Math.abs(serial), date1904);
	const twelveHour = tokens.some(token => token.kind === "code" && /AM\/PM|A\/P/i.test(token.text));
	type Word = { kind: "literal"; text: string } | { kind: "word"; text: string } | FormatToken;
	const words: Word[] = [];
	for (const token of tokens) {
		if (token.kind !== "code") {
			words.push(token);
			continue;
		}
		for (const [text] of token.text.matchAll(/AM\/PM|A\/P|y+|m+|d+|h+|s+|\.0+|./gi)) {
			const prev = words.findLast(word => word.kind === "word");
			const isWord = text.startsWith(".")
				? prev?.kind === "word" && prev.text[0].toLowerCase() === "s"
				: /^(AM\/PM|A\/P|y+|m+|d+|h+|s+)$/i.test(text);
			words.push({ kind: isWord ? "word" : "literal", text });
		}
	}
	const unitOf = (w: Word | undefined) =>
		w?.kind === "word" ? w.text[0].toLowerCase() : w?.kind === "elapsed" ? w.unit : null;
	const dateWords = words.filter(word => word.kind === "word" || word.kind === "elapsed");
	const fmt = (n: number, len: number) => (len >= 2 ? pad2(n) : String(n));

	let out = "";
	for (const word of words) {
		if (word.kind === "literal") out += word.text;
		else if (word.kind === "elapsed") {
			const total = Math.round(Math.abs(serial) * 86_400);
			out += String(Math.floor(total / (word.unit === "h" ? 3600 : word.unit === "m" ? 60 : 1)));
		} else if (word.kind === "word") {
			const lower = word.text.toLowerCase();
			const len = lower.length;
			const pos = dateWords.indexOf(word);
			if (lower[0] === "y") out += len <= 2 ? pad2(parts.year % 100) : String(parts.year);
			else if (lower[0] === "m") {
				const minute = len <= 2 && (unitOf(dateWords[pos - 1]) === "h" || unitOf(dateWords[pos + 1]) === "s");
				out += minute
					? fmt(parts.minutes, len)
					: len <= 2
						? fmt(parts.month + 1, len)
						: len === 3
							? MONTHS[parts.month].slice(0, 3)
							: len === 4
								? MONTHS[parts.month]
								: MONTHS[parts.month][0];
			} else if (lower[0] === "d") {
				out +=
					len <= 2
						? fmt(parts.day, len)
						: len === 3
							? WEEKDAYS[parts.weekday].slice(0, 3)
							: WEEKDAYS[parts.weekday];
			} else if (lower[0] === "h") out += fmt(twelveHour ? parts.hours % 12 || 12 : parts.hours, len);
			else if (lower[0] === "s") out += fmt(parts.seconds, len);
			else if (lower.startsWith(".")) {
				const d = len - 1;
				out += `.${String(Math.round(((parts.fraction * 86_400) % 1) * 10 ** d))
					.padStart(d, "0")
					.slice(0, d)}`;
			} else if (lower === "am/pm") out += parts.hours < 12 ? "AM" : "PM";
			else if (lower === "a/p") out += parts.hours < 12 ? "A" : "P";
		}
	}
	return out;
}
