/**
 * The Files panel's notebook in Edit (unit 5, F03; Orca's `IpynbKernelToolbar.tsx` and `useIpynbCellExecution.ts`,
 * MIT): every cell's source is editable, a code cell runs in the notebook's kernel (Run, or Shift+Enter in it), and
 * the toolbar runs them all, interrupts the one running and restarts the kernel. Its outputs replace the cell's as
 * they arrive and are saved with the notebook through the editor's one save path (FileEditor's `FileEditorSaves`:
 * the Save button, ⌘S, autosave and the conflict rules). The kernel starts on the first run and stops when this view
 * goes (notebook-kernel.ts); a tab of a paired host has none. A load of the disk's version (`generation`) replaces the
 * cells and keeps the kernel, as Jupyter's "Revert" does: what the cells ran stays defined.
 *
 * The notebook stays inside what one save can write (`FS_WRITE_MAX_BYTES`): a run whose outputs would pass it is cut
 * from its end with a note, and its later outputs are not kept (`fitOutputs`), so a cell that prints without end never
 * makes every save fail. The cells' sources are never cut.
 */
import { CirclePlay, Plus, RotateCcw, Square } from "lucide-react";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { FS_WRITE_MAX_BYTES } from "../../../../shared/ipc-types";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { Banner, Button, IconButton } from "../../common";
import { NotebookOutputs } from "./NotebookOutputs";
import {
	addCell,
	applyFrame,
	type DocCell,
	editCell,
	fitOutputs,
	type NotebookDoc,
	notebookText,
	type RunOutputs,
	readNotebookDoc,
	startRun,
	utf8Bytes,
} from "./notebook-document";
import { type KernelView, NotebookKernelSession } from "./notebook-kernel";
import { parseOutput } from "./parse";

function CellOutputs({ cell, index }: { cell: DocCell; index: number }) {
	const shown = useMemo(() => cell.outputs.flatMap(parseOutput), [cell.outputs]);
	return <NotebookOutputs cell={index + 1} outputs={shown} />;
}

export function NotebookEditor({
	path,
	tabId,
	text,
	generation,
	onChange,
	onSave,
	fallback,
}: {
	path: string;
	tabId: string | undefined;
	/** The notebook as the editor holds it; read when `generation` changes, else this view's edits and runs write it. */
	text: string;
	/** Bumped when the editor's text was replaced from disk. */
	generation: number;
	onChange: (text: string) => void;
	onSave: () => void;
	/** What shows a file that is not a notebook (the plain text editor). */
	fallback: ReactNode;
}) {
	const t = useT();
	const [doc, setDoc] = useState<NotebookDoc | null>(() => readNotebookDoc(text));
	const docRef = useRef(doc);
	const onChangeRef = useRef(onChange);
	onChangeRef.current = onChange;
	const [kernel, setKernel] = useState<KernelView>({ status: "off", running: null, queued: [], lost: false });
	const [session, setSession] = useState<NotebookKernelSession | null>(null);
	/** The runs under way by cell, and the cells whose run was cut at the save limit (later outputs not kept). */
	const runs = useRef(new Map<string, RunOutputs>());
	const cut = useRef(new Set<string>());
	/** The cells given output since the notebook was last fitted: a run whose end came in the same poll is fitted too. */
	const touched = useRef(new Set<string>());
	const cutNote = t("notebook.outputCut");
	const cutNoteRef = useRef(cutNote);
	cutNoteRef.current = cutNote;

	/** The draft's text waits for the end of this turn: a poll's many frames write the notebook's JSON once. */
	const pending = useRef(false);
	const alive = useRef(true);
	useEffect(() => {
		alive.current = true;
		return () => {
			alive.current = false;
		};
	}, []);

	/** The one way the notebook changes: the view and the editor's draft follow. */
	const change = (edit: (current: NotebookDoc) => NotebookDoc) => {
		const current = docRef.current;
		if (!current) return;
		const next = edit(current);
		if (next === current) return;
		docRef.current = next;
		setDoc(next);
		if (pending.current) return;
		pending.current = true;
		queueMicrotask(() => {
			pending.current = false;
			const running = new Set([...runs.current.keys(), ...touched.current]);
			touched.current.clear();
			// A view replaced (the disk's version loaded) hands nothing to the editor that replaced it.
			if (!alive.current || !docRef.current) return;
			let text = notebookText(docRef.current);
			// A UTF-16 unit is at most 3 bytes of UTF-8: most notebooks are known to fit without counting.
			if (text.length * 3 > FS_WRITE_MAX_BYTES && utf8Bytes(text) > FS_WRITE_MAX_BYTES) {
				const fitted = fitOutputs(docRef.current, running, FS_WRITE_MAX_BYTES, cutNoteRef.current);
				if (fitted.cut.length > 0) {
					for (const key of fitted.cut) cut.current.add(key);
					docRef.current = fitted.doc;
					setDoc(fitted.doc);
					text = notebookText(fitted.doc);
				}
			}
			onChangeRef.current(text);
		});
	};
	const changeRef = useRef(change);
	changeRef.current = change;

	const shownGeneration = useRef(generation);
	useEffect(() => {
		if (generation === shownGeneration.current) return;
		shownGeneration.current = generation;
		const next = readNotebookDoc(text);
		docRef.current = next;
		setDoc(next);
	}, [generation, text]);

	useEffect(() => {
		if (!tabId) return;
		const live = runs.current;
		live.clear();
		const session = new NotebookKernelSession(
			{
				request: operation => window.omp.notebook.request(tabId, operation),
				changed: setKernel,
				started: key => {
					live.set(key, startRun());
					cut.current.delete(key);
					changeRef.current(current => editCell(current, key, { outputs: [], executionCount: null }));
				},
				output: (key, frame) => {
					// A run cut at the save limit keeps what it showed then.
					if (cut.current.has(key)) return;
					const run = applyFrame(live.get(key) ?? startRun(), frame);
					live.set(key, run);
					touched.current.add(key);
					changeRef.current(current => editCell(current, key, { outputs: run.outputs }));
				},
				done: (key, count) => {
					live.delete(key);
					if (count !== null) changeRef.current(current => editCell(current, key, { executionCount: count }));
				},
			},
			path,
		);
		setSession(session);
		return () => session.close();
	}, [path, tabId]);

	if (!doc) return <>{fallback}</>;

	const runCell = (cell: DocCell) => {
		if (cell.kind === "code" && session) session.run(cell.key, cell.source);
	};
	const busy = kernel.running !== null || kernel.queued.length > 0;
	const status =
		kernel.status === "missing"
			? kernel.failure === "no_python"
				? t("notebook.noPython")
				: t("notebook.noKernel", { python: kernel.python ?? "python" })
			: kernel.status === "unavailable" || kernel.status === "exited" || kernel.status === "failed"
				? t(`notebook.status.${kernel.status}`)
				: null;

	return (
		<div className="flex h-full min-h-0 flex-col" data-notebook-editor>
			<div className="flex shrink-0 flex-wrap items-center gap-1 border-b border-(--sc-line) px-3 py-1.5">
				<Button
					disabled={!tabId}
					icon={<CirclePlay />}
					onClick={() => {
						for (const cell of docRef.current?.cells ?? []) runCell(cell);
					}}
					size="sm"
					variant="secondary"
				>
					{t("notebook.runAll")}
				</Button>
				<IconButton
					disabled={!busy}
					icon={<Square />}
					label={t("notebook.interrupt")}
					onClick={() => session?.interrupt()}
					size="sm"
				/>
				<IconButton
					disabled={!tabId || kernel.status === "off"}
					icon={<RotateCcw />}
					label={t("notebook.restart")}
					onClick={() => void session?.restart()}
					size="sm"
				/>
				<IconButton
					icon={<Plus />}
					label={t("notebook.addCell")}
					onClick={() => change(current => addCell(current, null).doc)}
					size="sm"
				/>
				<span className="ms-auto truncate text-sc-xs text-(--sc-text-muted)" data-kernel-status={kernel.status}>
					{t(busy && kernel.status === "ready" ? "notebook.kernel.busy" : `notebook.kernel.${kernel.status}`)}
				</span>
			</div>
			{(!tabId || status) && (
				<div className="shrink-0 px-3 pt-2">
					<Banner live variant="warning">
						{tabId ? status : t("notebook.status.unavailable")}
						{kernel.detail && kernel.status !== "missing" ? (
							<pre className="mt-1 max-h-24 overflow-auto font-mono text-sc-xs whitespace-pre-wrap">
								{kernel.detail}
							</pre>
						) : null}
					</Banner>
				</div>
			)}
			{kernel.lost && (
				<div className="shrink-0 px-3 pt-2">
					<Banner variant="info">{t("notebook.lost")}</Banner>
				</div>
			)}
			<div className="min-h-0 flex-1 overflow-auto p-3">
				<div className="flex flex-col gap-3">
					{doc.cells.map((cell, index) => {
						const running = kernel.running === cell.key;
						const queued = kernel.queued.includes(cell.key);
						return (
							<div className="flex min-w-0 flex-col gap-1.5" data-cell={cell.kind} key={cell.key}>
								<div className="flex items-center gap-1">
									{cell.kind === "code" && (
										<>
											<IconButton
												disabled={!tabId}
												icon={<CirclePlay />}
												label={t("notebook.run")}
												onClick={() => runCell(cell)}
												size="sm"
											/>
											<span className="font-mono text-sc-xs text-(--sc-text-muted)" data-cell-count>
												{running || queued ? "In [*]" : `In [${cell.executionCount ?? " "}]`}
											</span>
										</>
									)}
									{cell.kind !== "code" && (
										<span className="text-sc-xs text-(--sc-text-muted)">
											{t(`notebook.cell.${cell.kind}`)}
										</span>
									)}
								</div>
								<textarea
									aria-label={t("notebook.cellLabel", { cell: index + 1 })}
									className="min-h-10 w-full resize-y rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-elevated) p-2 font-mono text-sc-sm text-(--sc-text) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring)"
									onChange={event => {
										const source = event.target.value;
										change(current => editCell(current, cell.key, { source }));
									}}
									onKeyDown={event => {
										if (isImeKeyEvent(event)) return;
										if (event.key === "Enter" && event.shiftKey) {
											event.preventDefault();
											runCell(cell);
										} else if (event.key.toLowerCase() === "s" && (event.metaKey || event.ctrlKey)) {
											event.preventDefault();
											onSave();
										}
									}}
									rows={Math.min(30, Math.max(2, cell.source.split("\n").length))}
									spellCheck={false}
									value={cell.source}
								/>
								{cell.kind === "code" && <CellOutputs cell={cell} index={index} />}
							</div>
						);
					})}
				</div>
			</div>
		</div>
	);
}
