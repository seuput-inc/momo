/**
 * Parse CSV/TSV: fields may be quoted ("a, b"), quotes double inside quotes
 * (""), and a quoted field may span lines. CRLF and LF both end a row.
 * Stops after `maxRows` rows.
 */
export function parseDelimited(
	text: string,
	delimiter: string,
	maxRows: number,
): { rows: string[][]; clipped: boolean } {
	const rows: string[][] = [];
	let row: string[] = [];
	let field = "";
	let quoted = false;
	const endRow = () => {
		row.push(field);
		rows.push(row);
		row = [];
		field = "";
	};
	for (let i = 0; i < text.length; i++) {
		const ch = text[i]!;
		if (quoted) {
			if (ch === '"' && text[i + 1] === '"') {
				field += '"';
				i++;
			} else if (ch === '"') quoted = false;
			else field += ch;
		} else if (ch === '"' && field === "") quoted = true;
		else if (ch === delimiter) {
			row.push(field);
			field = "";
		} else if (ch === "\n" || ch === "\r") {
			if (ch === "\r" && text[i + 1] === "\n") i++;
			endRow();
			if (rows.length >= maxRows) return { rows, clipped: i + 1 < text.length };
		} else field += ch;
	}
	if (field !== "" || row.length > 0) endRow();
	return { rows, clipped: false };
}
