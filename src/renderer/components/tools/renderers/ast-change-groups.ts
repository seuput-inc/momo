/** Reads `ast_edit`'s formatted change tree, for its card's body and for the collapsed row's diff stat (first screen). */

type ChangeRow =
	| { type: "header"; text: string; depth: number }
	| { type: "add" | "remove"; lineNo: string; content: string }
	| { type: "context"; content: string };

interface ChangeGroup {
	rows: ChangeRow[];
}

const HEADER_RE = /^(#+)\s+(.*)$/;
/** displayContent lines: `-315│code` / `+315│code` (formatCodeFrameLine). */
const DISPLAY_LINE_RE = /^\s*([+-])(\d+)│(.*)$/;
/** Model-text fallback lines: `-315:code` (hash mode) or `-315:10 code`. */
const MODEL_LINE_RE = /^([+-])(\d+)(?::\d+)?[: ](.*)$/;
/** Non-change groups the tool appends to the plain-text result; the renderer
 * surfaces them from structured details instead (mirrors the TUI filters). */
const SKIP_GROUP_PREFIXES = ["Staged as a proposal", "Limit reached", "Safety cap reached", "Parse issues"];

/** Split the result text into blank-line-separated groups, then parse each
 * group into header / + / - / context rows. Shared with the collapsed row's diff stat. */
export function parseChangeGroups(text: string): ChangeGroup[] {
	if (!text.trim()) return [];
	const rawGroups: string[][] = [];
	let current: string[] = [];
	for (const line of text.split("\n")) {
		if (line.trim() === "") {
			if (current.length > 0) {
				rawGroups.push(current);
				current = [];
			}
			continue;
		}
		current.push(line);
	}
	if (current.length > 0) rawGroups.push(current);

	const groups: ChangeGroup[] = [];
	for (const raw of rawGroups) {
		const first = raw[0]!;
		if (SKIP_GROUP_PREFIXES.some(prefix => first.startsWith(prefix))) continue;
		const rows: ChangeRow[] = [];
		for (const line of raw) {
			const header = HEADER_RE.exec(line);
			if (header) {
				rows.push({ type: "header", text: header[2]!.trimEnd(), depth: header[1]!.length });
				continue;
			}
			const display = DISPLAY_LINE_RE.exec(line);
			if (display) {
				rows.push({ type: display[1] === "+" ? "add" : "remove", lineNo: display[2]!, content: display[3]! });
				continue;
			}
			const model = MODEL_LINE_RE.exec(line);
			if (model) {
				rows.push({ type: model[1] === "+" ? "add" : "remove", lineNo: model[2]!, content: model[3]! });
				continue;
			}
			rows.push({ type: "context", content: line });
		}
		groups.push({ rows });
	}
	return groups;
}
