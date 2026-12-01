/**
 * A notebook being edited and run (unit 5, F03; Orca's `ipynb-kernel-outputs.ts`, MIT): the `.ipynb` JSON with its
 * cells' sources and outputs editable, everything else in it (metadata, a cell's id and attachments, fields this does
 * not know) kept as it was read, and written back in Jupyter's own shape (one space of indent, sources and texts as
 * lists of lines), so a notebook saved here opens unchanged in Jupyter and in the viewer.
 *
 * A run's kernel frames become nbformat outputs as Jupyter makes them: a stream continues the stream of its name, an
 * `update_display_data` replaces the output of its display id, a `clear_output` clears now or, waiting, before the
 * next output.
 */
import type { NotebookFrame } from "../../../../shared/notebook-types";

export type NbOutput = Record<string, unknown> & { output_type: string };

export interface DocCell {
	/** Stable while the notebook is open: what React keys and a run names a cell by. */
	key: string;
	kind: "code" | "markdown" | "raw";
	source: string;
	executionCount: number | null;
	outputs: NbOutput[];
	/** The cell as read, for every field this does not change. */
	raw: Record<string, unknown>;
}

export interface NotebookDoc {
	raw: Record<string, unknown>;
	language: string;
	cells: DocCell[];
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** nbformat's multiline text: a string or a list of lines. */
function joined(value: unknown): string {
	if (typeof value === "string") return value;
	return Array.isArray(value) ? value.filter(part => typeof part === "string").join("") : "";
}

/** Text as nbformat writes it: lines each keeping its newline. */
export function lines(text: string): string[] {
	return text.match(/[^\n]*\n|[^\n]+$/g) ?? [];
}

let keys = 0;
const nextKey = () => `cell-${++keys}`;

function cellKind(value: unknown): DocCell["kind"] {
	return value === "code" || value === "markdown" ? value : "raw";
}

/** The notebook in `text`, or null when it is not one (no `cells` list). */
export function readNotebookDoc(text: string): NotebookDoc | null {
	let value: unknown;
	try {
		value = JSON.parse(text);
	} catch {
		return null;
	}
	if (!isRecord(value) || !Array.isArray(value.cells)) return null;
	const metadata = isRecord(value.metadata) ? value.metadata : {};
	const info = isRecord(metadata.language_info) ? metadata.language_info : {};
	const spec = isRecord(metadata.kernelspec) ? metadata.kernelspec : {};
	const language =
		typeof info.name === "string" ? info.name : typeof spec.language === "string" ? spec.language : "python";
	const cells = value.cells.filter(isRecord).map(
		(cell): DocCell => ({
			key: nextKey(),
			kind: cellKind(cell.cell_type),
			source: joined(cell.source),
			executionCount: typeof cell.execution_count === "number" ? cell.execution_count : null,
			outputs: Array.isArray(cell.outputs)
				? cell.outputs.filter(
						(output): output is NbOutput => isRecord(output) && typeof output.output_type === "string",
					)
				: [],
			raw: cell,
		}),
	);
	return { raw: value, language, cells };
}

/** Multiline fields of an output as lists of lines, the rest as they are. */
function writtenOutput(output: NbOutput): NbOutput {
	const out: NbOutput = { ...output };
	if (typeof out.text === "string") out.text = lines(out.text);
	if (isRecord(out.data)) {
		const data: Record<string, unknown> = {};
		for (const [mime, value] of Object.entries(out.data)) {
			// Text MIME types are lists of lines; JSON and base64 images stay as given.
			data[mime] =
				typeof value === "string" && (mime.startsWith("text/") || mime === "image/svg+xml") ? lines(value) : value;
		}
		out.data = data;
	}
	return out;
}

function writtenCell(cell: DocCell): Record<string, unknown> {
	const out: Record<string, unknown> = { ...cell.raw, cell_type: cell.kind, source: lines(cell.source) };
	if (!isRecord(out.metadata)) out.metadata = {};
	if (cell.kind === "code") {
		out.execution_count = cell.executionCount;
		out.outputs = cell.outputs.map(writtenOutput);
	} else {
		delete out.execution_count;
		delete out.outputs;
	}
	return out;
}

/** The `.ipynb` text of `doc`, as Jupyter writes it. */
export function notebookText(doc: NotebookDoc): string {
	return `${JSON.stringify({ ...doc.raw, cells: doc.cells.map(writtenCell) }, null, 1)}\n`;
}

export function editCell(
	doc: NotebookDoc,
	key: string,
	change: Partial<Pick<DocCell, "source" | "outputs" | "executionCount">>,
): NotebookDoc {
	return { ...doc, cells: doc.cells.map(cell => (cell.key === key ? { ...cell, ...change } : cell)) };
}

/** A new empty code cell after `after` (at the end when null); nbformat 4.5 and later give each cell an id. */
export function addCell(doc: NotebookDoc, after: string | null): { doc: NotebookDoc; key: string } {
	const minor = typeof doc.raw.nbformat_minor === "number" ? doc.raw.nbformat_minor : 0;
	const raw: Record<string, unknown> = { cell_type: "code", metadata: {} };
	if (doc.raw.nbformat === 4 && minor >= 5) raw.id = crypto.randomUUID().slice(0, 8);
	const cell: DocCell = { key: nextKey(), kind: "code", source: "", executionCount: null, outputs: [], raw };
	const at = after === null ? doc.cells.length : doc.cells.findIndex(entry => entry.key === after) + 1;
	const cells = [...doc.cells];
	cells.splice(at <= 0 ? cells.length : at, 0, cell);
	return { doc: { ...doc, cells }, key: cell.key };
}

/** UTF-8 bytes of `text`, without encoding it. */
export function utf8Bytes(text: string): number {
	let total = 0;
	for (let i = 0; i < text.length; i++) {
		const code = text.charCodeAt(i);
		if (code < 0x80) total += 1;
		else if (code < 0x800) total += 2;
		else if (code >= 0xd800 && code < 0xdc00 && i + 1 < text.length) {
			total += 4;
			i++;
		} else total += 3;
	}
	return total;
}

/**
 * `doc` cut to `max` bytes of text by the outputs of the cells in `running` (runs under way) only: their last outputs
 * go first, a stream is cut at its end, and `note` (a stderr stream) closes each cut cell's outputs. Sources and every
 * other cell stay exactly as they are: a notebook the person's own text keeps past `max` comes back unchanged, and its
 * save then fails with the draft kept. A cell that prints without end would otherwise make every save fail.
 */
export function fitOutputs(
	doc: NotebookDoc,
	running: ReadonlySet<string>,
	max: number,
	note: string,
): { doc: NotebookDoc; cut: string[] } {
	const cut = new Set<string>();
	const noted = (current: NotebookDoc): NotebookDoc =>
		cut.size === 0
			? current
			: {
					...current,
					cells: current.cells.map(cell =>
						cut.has(cell.key)
							? { ...cell, outputs: [...cell.outputs, { output_type: "stream", name: "stderr", text: note }] }
							: cell,
					),
				};
	let current = doc;
	// Each round frees at least what it measured over; the note's own bytes may take one more.
	for (let round = 0; round < 8; round++) {
		const over = utf8Bytes(notebookText(noted(current))) - max;
		if (over <= 0) break;
		const cell = current.cells.findLast(entry => running.has(entry.key) && entry.outputs.length > 0);
		if (!cell) break;
		const outputs = [...cell.outputs];
		let freed = 0;
		while (outputs.length > 0 && freed < over) {
			const last = outputs[outputs.length - 1] as NbOutput;
			// Written nested in the notebook, an output takes more than this measure of it: dropping one frees enough.
			const written = utf8Bytes(JSON.stringify(writtenOutput(last), null, 1));
			const text = last.output_type === "stream" ? joined(last.text) : "";
			// A stream loses characters from its end at no more than the bytes each costs written (quotes, escapes, line
			// breaks, a little more indentation per line than measured): a short cut is finished in the next round.
			const perChar = (written + 4 * lines(text).length) / Math.max(1, text.length);
			const cutChars = Math.ceil((over - freed) / Math.max(1, perChar));
			if (text && cutChars < text.length) {
				let end = text.length - cutChars;
				const code = text.charCodeAt(end - 1);
				if (code >= 0xd800 && code < 0xdc00) end--;
				outputs[outputs.length - 1] = { ...last, text: text.slice(0, end) };
				freed = over;
			} else {
				freed += written;
				outputs.pop();
			}
		}
		cut.add(cell.key);
		current = editCell(current, cell.key, { outputs });
	}
	return cut.size === 0 ? { doc, cut: [] } : { doc: noted(current), cut: [...cut] };
}

/** A run's outputs as they arrive. */
export interface RunOutputs {
	outputs: NbOutput[];
	/** Display ids (`transient.display_id`) to the outputs that show them. */
	displays: Map<string, number[]>;
	/** A `clear_output` with `wait`: the outputs go when the next one comes. */
	clearPending: boolean;
}

export function startRun(): RunOutputs {
	return { outputs: [], displays: new Map(), clearPending: false };
}

/** `run` with `frame` taken in. */
export function applyFrame(run: RunOutputs, frame: NotebookFrame): RunOutputs {
	if (frame.type === "done") return run;
	if (frame.type === "clear_output") {
		return frame.content.wait ? { ...run, clearPending: true } : startRun();
	}
	const base = run.clearPending ? startRun() : run;
	const outputs = [...base.outputs];
	const displays = new Map(base.displays);
	if (frame.type === "stream") {
		const name = frame.content.name ?? "stdout";
		const text = frame.content.text ?? "";
		const last = outputs.at(-1);
		if (last?.output_type === "stream" && last.name === name) {
			outputs[outputs.length - 1] = { ...last, text: joined(last.text) + text };
		} else {
			outputs.push({ output_type: "stream", name, text });
		}
		return { outputs, displays, clearPending: false };
	}
	if (frame.type === "error") {
		outputs.push({
			output_type: "error",
			ename: frame.content.ename ?? "Error",
			evalue: frame.content.evalue ?? "",
			traceback: frame.content.traceback ?? [],
		});
		return { outputs, displays, clearPending: false };
	}
	const content = frame.content;
	const output: NbOutput = {
		output_type: frame.type === "execute_result" ? "execute_result" : "display_data",
		data: content.data ?? {},
		metadata: content.metadata ?? {},
		...(frame.type === "execute_result" ? { execution_count: content.execution_count ?? null } : {}),
	};
	const displayId = content.transient?.display_id;
	if (frame.type === "update_display_data") {
		// An update changes every output of its display id and adds none.
		for (const index of (displayId && displays.get(displayId)) || []) outputs[index] = output;
		return { outputs, displays, clearPending: false };
	}
	if (displayId) displays.set(displayId, [...(displays.get(displayId) ?? []), outputs.length]);
	outputs.push(output);
	return { outputs, displays, clearPending: false };
}
