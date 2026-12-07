/**
 * The Files panel's notebook in Edit (unit 5, F03; Orca's `IpynbKernelToolbar.tsx` and `useIpynbCellExecution.ts`,
 * MIT): editable cells, kernel execution (Run / Shift+Enter / Run all / Interrupt / Restart), and output capping
 * within `FS_WRITE_MAX_BYTES` (`fitOutputs`).
 */
import { CirclePlay, Plus, RotateCcw, Square } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { FS_WRITE_MAX_BYTES } from "../../../../shared/ipc-types";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { Button, IconButton } from "../../common";
import { useLatest } from "../panel-hooks";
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
import { EditorBanner, ViewerToolbar } from "./viewer-chrome";

function CellOutputs({ cell, index }: { cell: DocCell; index: number }) {
	const shown = useMemo(() => cell.outputs.flatMap(parseOutput), [cell.outputs]);
	return <NotebookOutputs cell={index + 1} outputs={shown} />;
}

interface NotebookEditorProps {
	path: string;
	tabId: string | undefined;
	text: string;
	generation: number;
	onChange: (text: string) => void;
	onSave: () => void;
	fallback: ReactNode;
}

export function NotebookEditor({ path, tabId, text, generation, onChange, onSave, fallback }: NotebookEditorProps) {
	const t = useT();
	const [doc, setDoc] = useState<NotebookDoc | null>(() => readNotebookDoc(text));
	const docRef = useRef(doc);
	const onChangeRef = useLatest(onChange);
	const cutNoteRef = useLatest(t("notebook.outputCut"));
	const [kernel, setKernel] = useState<KernelView>({ status: "off", running: null, queued: [], lost: false });
	const [session, setSession] = useState<NotebookKernelSession | null>(null);
	const runs = useRef(new Map<string, RunOutputs>());
	const cut = useRef(new Set<string>());
	const touched = useRef(new Set<string>());
	const pending = useRef(false);
	const alive = useRef(true);

	const applyDoc = useCallback((next: NotebookDoc | null) => {
		docRef.current = next;
		setDoc(next);
	}, []);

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
		applyDoc(next);
		if (pending.current) return;
		pending.current = true;
		queueMicrotask(() => {
			pending.current = false;
			const running = new Set([...runs.current.keys(), ...touched.current]);
			touched.current.clear();
			if (!alive.current || !docRef.current) return;
			let nextText = notebookText(docRef.current);
			if (nextText.length * 3 > FS_WRITE_MAX_BYTES && utf8Bytes(nextText) > FS_WRITE_MAX_BYTES) {
				const fitted = fitOutputs(docRef.current, running, FS_WRITE_MAX_BYTES, cutNoteRef.current);
				if (fitted.cut.length > 0) {
					for (const key of fitted.cut) cut.current.add(key);
					applyDoc(fitted.doc);
					nextText = notebookText(fitted.doc);
				}
			}
			onChangeRef.current(nextText);
		});
	};
	const changeRef = useLatest(change);

	const shownGeneration = useRef(generation);
	useEffect(() => {
		if (generation === shownGeneration.current) return;
		shownGeneration.current = generation;
		applyDoc(readNotebookDoc(text));
	}, [generation, text, applyDoc]);

	useEffect(() => {
		if (!tabId) return;
		const live = runs.current;
		live.clear();
		const nextSession = new NotebookKernelSession(
			{
				request: operation => window.omp.notebook.request(tabId, operation),
				changed: setKernel,
				started: key => {
					live.set(key, startRun());
					cut.current.delete(key);
					changeRef.current(current => editCell(current, key, { outputs: [], executionCount: null }));
				},
				output: (key, frame) => {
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
		setSession(nextSession);
		return () => nextSession.close();
	}, [path, tabId, changeRef]);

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
			<ViewerToolbar className="px-3 py-1.5">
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
			</ViewerToolbar>
			{(!tabId || status) && (
				<EditorBanner live variant="warning">
					{tabId ? status : t("notebook.status.unavailable")}
					{kernel.detail && kernel.status !== "missing" && (
						<pre className="mt-1 max-h-24 overflow-auto font-mono text-sc-xs whitespace-pre-wrap">
							{kernel.detail}
						</pre>
					)}
				</EditorBanner>
			)}
			{kernel.lost && <EditorBanner variant="info">{t("notebook.lost")}</EditorBanner>}
			<div className="min-h-0 flex-1 overflow-auto p-3">
				<div className="flex flex-col gap-3">
					{doc.cells.map((cell, index) => {
						const active = kernel.running === cell.key || kernel.queued.includes(cell.key);
						return (
							<div className="flex min-w-0 flex-col gap-1.5" data-cell={cell.kind} key={cell.key}>
								<div className="flex items-center gap-1">
									{cell.kind === "code" ? (
										<>
											<IconButton
												disabled={!tabId}
												icon={<CirclePlay />}
												label={t("notebook.run")}
												onClick={() => runCell(cell)}
												size="sm"
											/>
											<span className="font-mono text-sc-xs text-(--sc-text-muted)" data-cell-count>
												{active ? "In [*]" : `In [${cell.executionCount ?? " "}]`}
											</span>
										</>
									) : (
										<span className="text-sc-xs text-(--sc-text-muted)">
											{t(`notebook.cell.${cell.kind}`)}
										</span>
									)}
								</div>
								<textarea
									aria-label={t("notebook.cellLabel", { cell: index + 1 })}
									className="min-h-10 w-full resize-y rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-elevated) p-2 font-mono text-sc-sm text-(--sc-text) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring)"
									onChange={e => change(current => editCell(current, cell.key, { source: e.target.value }))}
									onKeyDown={e => {
										if (isImeKeyEvent(e)) return;
										if (e.key === "Enter" && e.shiftKey) {
											e.preventDefault();
											runCell(cell);
										} else if (e.key.toLowerCase() === "s" && (e.metaKey || e.ctrlKey)) {
											e.preventDefault();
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
