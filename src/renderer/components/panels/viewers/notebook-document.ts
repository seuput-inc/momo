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
	// A cell gone (the disk's version loaded while it ran) leaves the notebook as it is.
	if (!doc.cells.some(cell => cell.key === key)) return doc;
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

/** The UTF-8 bytes and line breaks of a value as `JSON.stringify(value, null, 1)` writes it. */
interface Written {
	bytes: number;
	breaks: number;
}

function written(value: unknown): Written {
	const text = JSON.stringify(value, null, 1);
	let breaks = 0;
	for (let at = text.indexOf("\n"); at !== -1; at = text.indexOf("\n", at + 1)) breaks++;
	return { bytes: utf8Bytes(text), breaks };
}

/**
 * A list of `count` values, written as `bytes` and `breaks` in all, as the value of a key indented by `indent` spaces:
 * each value on its own lines one space further in, a comma after all but the last, the bracket closing at `indent`.
 */
function writtenList(count: number, bytes: number, breaks: number, indent: number): Written {
	if (count === 0) return { bytes: 2, breaks: 0 };
	return { bytes: bytes + (indent + 1) * (breaks + count) + 2 * count + indent + 2, breaks: breaks + count + 1 };
}

/** Where a notebook's text writes a cell's `outputs` key, and a stream output's `text` key. */
const OUTPUTS_INDENT = 3;
const TEXT_INDENT = 1;

/** The largest `n` in `lo..hi` with `fits(n)`, `fits` holding up to some point and not after it; `lo` holds or is kept. */
function largest(lo: number, hi: number, fits: (n: number) => boolean): number {
	while (lo < hi) {
		const mid = lo + Math.ceil((hi - lo) / 2);
		if (fits(mid)) lo = mid;
		else hi = mid - 1;
	}
	return lo;
}

/** `text`'s first `end` UTF-16 units, one fewer when the last would be half of a surrogate pair. */
function whole(text: string, end: number): number {
	const code = text.charCodeAt(end - 1);
	return end < text.length && code >= 0xd800 && code < 0xdc00 ? end - 1 : end;
}

/**
 * A stream output's written measure for each length of its text kept from the start: its lines are measured once,
 * so a length costs a search of them and the one line it ends inside.
 */
function streamMeasure(output: NbOutput): { at: (end: number) => Written } {
	const text = joined(output.text);
	const empty = written(writtenOutput({ ...output, text: "" }));
	const parts = lines(text);
	const ends = new Float64Array(parts.length);
	const sums = new Float64Array(parts.length + 1);
	let offset = 0;
	parts.forEach((part, i) => {
		offset += part.length;
		ends[i] = offset;
		sums[i + 1] = (sums[i] as number) + utf8Bytes(JSON.stringify(part));
	});
	return {
		at: end => {
			// The lines whole within `end`, then what of the next one it reaches.
			const full = largest(0, parts.length, n => n === 0 || (ends[n - 1] as number) <= end);
			const from = full === 0 ? 0 : (ends[full - 1] as number);
			const rest = end > from ? utf8Bytes(JSON.stringify(text.slice(from, end))) : 0;
			const list = writtenList(full + (end > from ? 1 : 0), (sums[full] as number) + rest, 0, TEXT_INDENT);
			// The empty output's `"text": []` gives way to the list.
			return { bytes: empty.bytes - 2 + list.bytes, breaks: empty.breaks + list.breaks };
		},
	};
}

/**
 * `doc` cut to `max` bytes of text by the outputs of the cells in `running` (runs under way, or ended since the
 * notebook was last fitted) only: their last outputs go first, a stream is cut at its end, and `note` (a stderr stream)
 * closes each cut cell's outputs when it fits too. Sources and every other cell stay exactly as they are: whenever the
 * notebook fits without those cells' outputs, what comes back fits; a notebook the person's own text keeps past `max`
 * does not, and its save then fails with the draft kept. A cell that prints without end would otherwise make every
 * save fail.
 *
 * The cut is the exact one: the notebook's written bytes are known for any number of a cell's outputs kept and any
 * length of a stream's text, so a search finds the most that fits, never a character more, and never half of one.
 */
export function fitOutputs(
	doc: NotebookDoc,
	running: ReadonlySet<string>,
	max: number,
	note: string,
): { doc: NotebookDoc; cut: string[] } {
	if (utf8Bytes(notebookText(doc)) <= max) return { doc, cut: [] };
	const noteOutput: NbOutput = { output_type: "stream", name: "stderr", text: note };
	const noteWritten = written(writtenOutput(noteOutput));
	const cut: string[] = [];
	let current = doc;
	for (const cell of [...doc.cells].reverse()) {
		if (!running.has(cell.key) || cell.outputs.length === 0) continue;
		if (cut.length > 0 && utf8Bytes(notebookText(current)) <= max) break;
		// The notebook with this cell's outputs as `[]`, and what its first outputs take written.
		const bare = utf8Bytes(notebookText(editCell(current, cell.key, { outputs: [] }))) - 2;
		const before: Written[] = [{ bytes: 0, breaks: 0 }];
		for (const output of cell.outputs) {
			const part = written(writtenOutput(output));
			const sum = before.at(-1) as Written;
			before.push({ bytes: sum.bytes + part.bytes, breaks: sum.breaks + part.breaks });
		}
		const size = (kept: number, extra: readonly Written[]): number => {
			let { bytes, breaks } = before[kept] as Written;
			for (const part of extra) {
				bytes += part.bytes;
				breaks += part.breaks;
			}
			return bare + writtenList(kept + extra.length, bytes, breaks, OUTPUTS_INDENT).bytes;
		};
		// The note's bytes are kept for it first; with no room for it, the cell's outputs fit without one.
		const tail = size(0, [noteWritten]) <= max ? [noteWritten] : [];
		const kept = largest(0, cell.outputs.length, n => size(n, tail) <= max);
		const outputs = cell.outputs.slice(0, kept);
		const next = cell.outputs[kept];
		if (next?.output_type === "stream") {
			const text = joined(next.text);
			const stream = streamMeasure(next);
			const fits = (n: number) => n === 0 || size(kept, [stream.at(whole(text, n)), ...tail]) <= max;
			const end = whole(text, largest(0, text.length - 1, fits));
			if (end > 0) outputs.push({ ...next, text: text.slice(0, end) });
		}
		if (tail.length > 0) outputs.push(noteOutput);
		cut.push(cell.key);
		current = editCell(current, cell.key, { outputs });
	}
	return cut.length === 0 ? { doc, cut: [] } : { doc: current, cut };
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
