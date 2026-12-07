/**
 * A notebook being edited and run (unit 5, F03; Orca's `ipynb-kernel-outputs.ts`, MIT):
 * `.ipynb` JSON with round-trip preservation of unknown fields, Jupyter formatting,
 * kernel frame accumulation, and exact byte-budget output trimming (`fitOutputs`).
 */
import type { NotebookFrame } from "../../../../shared/notebook-types";

export type NbOutput = Record<string, unknown> & { output_type: string };

export interface DocCell {
	key: string;
	kind: "code" | "markdown" | "raw";
	source: string;
	executionCount: number | null;
	outputs: NbOutput[];
	raw: Record<string, unknown>;
}

export interface NotebookDoc {
	raw: Record<string, unknown>;
	language: string;
	cells: DocCell[];
}

export const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === "object" && value !== null && !Array.isArray(value);

/** nbformat's multiline text: a string or a list of lines. */
export const joined = (value: unknown): string =>
	typeof value === "string"
		? value
		: Array.isArray(value)
			? value.filter(part => typeof part === "string").join("")
			: "";

/** Text as nbformat writes it: lines each keeping its newline. */
export const lines = (text: string): string[] => text.match(/[^\n]*\n|[^\n]+$/g) ?? [];

let keys = 0;
const nextKey = () => `cell-${++keys}`;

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
			kind: cell.cell_type === "code" || cell.cell_type === "markdown" ? cell.cell_type : "raw",
			source: joined(cell.source),
			executionCount: typeof cell.execution_count === "number" ? cell.execution_count : null,
			outputs: Array.isArray(cell.outputs)
				? cell.outputs.filter((o): o is NbOutput => isRecord(o) && typeof o.output_type === "string")
				: [],
			raw: cell,
		}),
	);
	return { raw: value, language, cells };
}

function writtenOutput(output: NbOutput): NbOutput {
	const out: NbOutput = { ...output };
	if (typeof out.text === "string") out.text = lines(out.text);
	if (isRecord(out.data)) {
		out.data = Object.fromEntries(
			Object.entries(out.data).map(([mime, value]) => [
				mime,
				typeof value === "string" && (mime.startsWith("text/") || mime === "image/svg+xml") ? lines(value) : value,
			]),
		);
	}
	return out;
}

function writtenCell(cell: DocCell): Record<string, unknown> {
	const { execution_count: _, outputs: __, ...rest } = cell.raw;
	return {
		...rest,
		cell_type: cell.kind,
		metadata: isRecord(cell.raw.metadata) ? cell.raw.metadata : {},
		source: lines(cell.source),
		...(cell.kind === "code"
			? { execution_count: cell.executionCount, outputs: cell.outputs.map(writtenOutput) }
			: {}),
	};
}

/** The `.ipynb` text of `doc`, as Jupyter writes it. */
export const notebookText = (doc: NotebookDoc): string =>
	`${JSON.stringify({ ...doc.raw, cells: doc.cells.map(writtenCell) }, null, 1)}\n`;

export function editCell(
	doc: NotebookDoc,
	key: string,
	change: Partial<Pick<DocCell, "source" | "outputs" | "executionCount">>,
): NotebookDoc {
	if (!doc.cells.some(cell => cell.key === key)) return doc;
	return { ...doc, cells: doc.cells.map(cell => (cell.key === key ? { ...cell, ...change } : cell)) };
}

/** A new empty code cell after `after` (at the end when null); nbformat 4.5+ gives each cell an id. */
export function addCell(doc: NotebookDoc, after: string | null): { doc: NotebookDoc; key: string } {
	const minor = typeof doc.raw.nbformat_minor === "number" ? doc.raw.nbformat_minor : 0;
	const raw: Record<string, unknown> = {
		cell_type: "code",
		metadata: {},
		...(doc.raw.nbformat === 4 && minor >= 5 ? { id: crypto.randomUUID().slice(0, 8) } : {}),
	};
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

type Written = { bytes: number; breaks: number };
const OUTPUTS_INDENT = 3;
const TEXT_INDENT = 1;

function written(value: unknown): Written {
	const text = JSON.stringify(value, null, 1);
	let breaks = 0;
	for (let at = text.indexOf("\n"); at !== -1; at = text.indexOf("\n", at + 1)) breaks++;
	return { bytes: utf8Bytes(text), breaks };
}

const writtenList = (count: number, bytes: number, breaks: number, indent: number): Written =>
	count === 0
		? { bytes: 2, breaks: 0 }
		: { bytes: bytes + (indent + 1) * (breaks + count) + 2 * count + indent + 2, breaks: breaks + count + 1 };

function largest(lo: number, hi: number, fits: (n: number) => boolean): number {
	while (lo < hi) {
		const mid = lo + Math.ceil((hi - lo) / 2);
		if (fits(mid)) lo = mid;
		else hi = mid - 1;
	}
	return lo;
}

/** `text`'s first `end` UTF-16 units, one fewer when the last would be half of a surrogate pair. */
const whole = (text: string, end: number) => {
	const code = text.charCodeAt(end - 1);
	return end < text.length && code >= 0xd800 && code < 0xdc00 ? end - 1 : end;
};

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
			const full = largest(0, parts.length, n => n === 0 || (ends[n - 1] as number) <= end);
			const from = full === 0 ? 0 : (ends[full - 1] as number);
			const rest = end > from ? utf8Bytes(JSON.stringify(text.slice(from, end))) : 0;
			const list = writtenList(full + (end > from ? 1 : 0), (sums[full] as number) + rest, 0, TEXT_INDENT);
			return { bytes: empty.bytes - 2 + list.bytes, breaks: empty.breaks + list.breaks };
		},
	};
}

/** Cuts outputs of cells in `running` from the end so serialized bytes stay ≤ `max`, appending `note` when it fits. */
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
		const tail = size(0, [noteWritten]) <= max ? [noteWritten] : [];
		const kept = largest(0, cell.outputs.length, n => size(n, tail) <= max);
		const outputs = cell.outputs.slice(0, kept);
		const next = cell.outputs[kept];
		if (next?.output_type === "stream") {
			const text = joined(next.text);
			const stream = streamMeasure(next);
			const end = whole(
				text,
				largest(0, text.length - 1, n => n === 0 || size(kept, [stream.at(whole(text, n)), ...tail]) <= max),
			);
			if (end > 0) outputs.push({ ...next, text: text.slice(0, end) });
		}
		if (tail.length > 0) outputs.push(noteOutput);
		cut.push(cell.key);
		current = editCell(current, cell.key, { outputs });
	}
	return cut.length === 0 ? { doc, cut: [] } : { doc: current, cut };
}

export interface RunOutputs {
	outputs: NbOutput[];
	displays: Map<string, number[]>;
	clearPending: boolean;
}

export const startRun = (): RunOutputs => ({ outputs: [], displays: new Map(), clearPending: false });

/** `run` with `frame` taken in. */
export function applyFrame(run: RunOutputs, frame: NotebookFrame): RunOutputs {
	if (frame.type === "done") return run;
	if (frame.type === "clear_output") return frame.content.wait ? { ...run, clearPending: true } : startRun();
	const base = run.clearPending ? startRun() : run;
	const outputs = [...base.outputs];
	const displays = new Map(base.displays);
	if (frame.type === "stream") {
		const name = frame.content.name ?? "stdout";
		const text = frame.content.text ?? "";
		const last = outputs.at(-1);
		if (last?.output_type === "stream" && last.name === name) {
			outputs[outputs.length - 1] = { ...last, text: joined(last.text) + text };
		} else outputs.push({ output_type: "stream", name, text });
	} else if (frame.type === "error") {
		outputs.push({
			output_type: "error",
			ename: frame.content.ename ?? "Error",
			evalue: frame.content.evalue ?? "",
			traceback: frame.content.traceback ?? [],
		});
	} else {
		const c = frame.content;
		const output: NbOutput = {
			output_type: frame.type === "execute_result" ? "execute_result" : "display_data",
			data: c.data ?? {},
			metadata: c.metadata ?? {},
			...(frame.type === "execute_result" ? { execution_count: c.execution_count ?? null } : {}),
		};
		const displayId = c.transient?.display_id;
		if (frame.type === "update_display_data") {
			for (const index of (displayId && displays.get(displayId)) || []) outputs[index] = output;
		} else {
			if (displayId) displays.set(displayId, [...(displays.get(displayId) ?? []), outputs.length]);
			outputs.push(output);
		}
	}
	return { outputs, displays, clearPending: false };
}
