/**
 * Virtualized rows, repository diff parsing/body (`DiffLines`, `DiffBody`, `ImageDiff`), and syntax highlighting
 * shared by the Changes list, combined diff, commit history, and edit timeline.
 */
import { useVirtualizer } from "@tanstack/react-virtual";
import type { HLJSApi } from "highlight.js";
import { Plus } from "lucide-react";
import { type CSSProperties, type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import type { RpcGitDiff, RpcGitImage } from "../../../../shared/rpc-types";
import { type DiffLine, parseDiff } from "../../../lib/diff";
import { cx, languageFromPath } from "../../../lib/format";
import {
	getLoadedHljs,
	HIGHLIGHT_CHAR_CAP,
	type HighlightToken,
	loadHljs,
	splitHighlightedLines,
} from "../../../lib/highlight";
import { useT } from "../../../lib/i18n";
import { noteLabel } from "../../../lib/review-notes";
import type { TabRpc } from "../../../lib/tab-rpc";
import { type NoteLines, type ReviewNote, useReviewNotesStore } from "../../../stores/review-notes";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { Card, EmptyState, IconButton, LinkButton, Skeleton, ZoomableImage } from "../../common";
import { NoteCard, NoteEditor } from "../notes/ReviewNotes";
import { joinPath } from "../panel-hooks";

const GIT_META_LINE =
	/^(diff --git |index |(?:new|deleted) file mode |(?:old|new) mode |similarity index |rename (?:from|to) )/;

export function parseRepositoryDiff(diff: string): DiffLine[] {
	return parseDiff(
		diff
			.split("\n")
			.filter(line => !GIT_META_LINE.test(line))
			.join("\n"),
	);
}

export function changeStarts(lines: readonly { type: string }[]): number[] {
	return lines.flatMap((line, i) =>
		line.type !== "context" && (i === 0 || lines[i - 1]?.type === "context") ? [i] : [],
	);
}

interface VirtualRowsProps<T> {
	items: readonly T[];
	scroller: HTMLElement | null;
	estimate: number | ((index: number) => number);
	itemKey: (item: T, index: number) => string | number;
	children: (item: T, index: number) => ReactNode;
	inFlow?: boolean;
	scrollTo?: { index: number; serial: number };
	overscan?: number;
	remeasureKey?: unknown;
	measureRect?: boolean;
}

export function VirtualRows<T>(props: VirtualRowsProps<T>) {
	const {
		items,
		scroller,
		estimate,
		itemKey,
		children,
		inFlow,
		scrollTo,
		overscan = 12,
		remeasureKey,
		measureRect,
	} = props;
	const anchor = useRef<HTMLDivElement>(null);
	const [margin, setMargin] = useState(0);
	useEffect(() => {
		if (!inFlow || !scroller) return;
		const measure = () => {
			const top = anchor.current?.getBoundingClientRect().top;
			if (top !== undefined) setMargin(top - scroller.getBoundingClientRect().top + scroller.scrollTop);
		};
		measure();
		const observer = new ResizeObserver(measure);
		observer.observe(scroller.firstElementChild ?? scroller);
		return () => observer.disconnect();
	}, [inFlow, scroller]);
	const estimateAt = (index: number) => (typeof estimate === "function" ? estimate(index) : estimate);
	const virtualizer = useVirtualizer({
		count: items.length,
		getScrollElement: () => scroller,
		estimateSize: estimateAt,
		getItemKey: index => itemKey(items[index] as T, index),
		scrollMargin: margin,
		overscan,
		measureElement: measureRect
			? element => element.getBoundingClientRect().height
			: (element, entry, instance) => {
					const idx = instance.indexFromElement(element);
					const fallback = estimateAt(idx);
					return entry
						? entry.borderBoxSize[0]?.blockSize || fallback
						: (instance.measurementsCache[idx]?.size ?? fallback);
				},
	});
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new serial is the request; the index rides with it.
	useEffect(() => {
		if (scrollTo) virtualizer.scrollToIndex(scrollTo.index, { align: "start" });
	}, [scrollTo?.serial]);
	const lastRemeasure = useRef(remeasureKey);
	useEffect(() => {
		if (lastRemeasure.current === remeasureKey) return;
		lastRemeasure.current = remeasureKey;
		virtualizer.measure();
	}, [virtualizer, remeasureKey]);
	return (
		<div ref={anchor} style={{ height: virtualizer.getTotalSize(), position: "relative", width: "100%" }}>
			{virtualizer.getVirtualItems().map(item => (
				<div
					data-index={item.index}
					key={item.key}
					ref={virtualizer.measureElement}
					style={{
						position: "absolute",
						top: 0,
						left: 0,
						width: "100%",
						transform: `translateY(${item.start - margin}px)`,
					}}
				>
					{children(items[item.index] as T, item.index)}
				</div>
			))}
		</div>
	);
}

export function highlightDiffLines(
	lines: readonly DiffLine[],
	hljs: HLJSApi,
	language: string,
): (HighlightToken[] | undefined)[] | null {
	if (language === "plaintext" || !hljs.getLanguage(language)) return null;
	const sides = { new: [] as number[], old: [] as number[] };
	let size = 0;
	lines.forEach((line, index) => {
		(line.type === "remove" ? sides.old : sides.new).push(index);
		size += line.content.length + 1;
	});
	if (size > HIGHLIGHT_CHAR_CAP * 5) return null;
	const tokens: (HighlightToken[] | undefined)[] = new Array(lines.length);
	for (const indices of [sides.new, sides.old]) {
		if (indices.length === 0) continue;
		try {
			const perLine = splitHighlightedLines(
				hljs.highlight(indices.map(i => lines[i]!.content).join("\n"), { language, ignoreIllegals: true }).value,
			);
			indices.forEach((lineIndex, k) => {
				tokens[lineIndex] = perLine[k];
			});
		} catch {}
	}
	return tokens;
}

const DIFF_SKELETON_WIDTHS = [90, 72, 84, 60, 78, 66, 88, 50] as const;

export function DiffSkeleton({ label }: { label: string }) {
	return (
		<div aria-label={label} className="flex flex-col gap-2 p-3" role="status">
			{DIFF_SKELETON_WIDTHS.map((width, index) => (
				<Skeleton className="h-3" key={`${index}-${width}`} style={{ width: `${width}%` }} />
			))}
		</div>
	);
}

type DiffRow =
	| { kind: "line"; index: number }
	| { kind: "note"; note: ReviewNote }
	| { kind: "draft"; lines: NoteLines | null }
	| { kind: "file" };

const GUTTER_CLASS = "omp-pane-gutter shrink-0 select-none pr-2 text-right text-(--sc-text-subtle)";
const inRange = (line: number | undefined, range: NoteLines | null) =>
	line !== undefined && range !== null && line >= range.start && line <= range.end;

export function DiffLines({
	lines,
	path,
	scroller,
	notes,
	inFlow,
	jump,
}: {
	lines: readonly DiffLine[];
	path: string;
	scroller: HTMLElement | null;
	notes?: { owner: string };
	inFlow?: boolean;
	jump?: { line: number; serial: number };
}) {
	const t = useT();
	const language = languageFromPath(path);
	const [hljs, setHljs] = useState(getLoadedHljs);
	useEffect(() => {
		if (hljs || language === "plaintext") return;
		let cancelled = false;
		void loadHljs().then(loaded => !cancelled && setHljs(loaded));
		return () => {
			cancelled = true;
		};
	}, [hljs, language]);
	const tokens = useMemo(() => (hljs ? highlightDiffLines(lines, hljs, language) : null), [lines, hljs, language]);
	const gutterDigits = String(lines.reduce((m, l) => Math.max(m, l.oldLine ?? 0, l.newLine ?? 0), 0)).length;
	const owner = notes?.owner ?? null;
	const allNotes = useReviewNotesStore(state => state.notes);
	const fileNotes = useMemo(
		() =>
			owner ? allNotes.filter(n => n.owner === owner && n.anchor.kind === "diff" && n.anchor.path === path) : [],
		[allNotes, owner, path],
	);
	const [draft, setDraft] = useState<NoteLines | "file" | null>(null);
	const [draftBody, setDraftBody] = useState("");
	const [drag, setDrag] = useState<{ from: number; to: number } | null>(null);
	const dragged = useRef(false);
	const clearDraft = () => {
		setDraft(null);
		setDraftBody("");
	};
	useEffect(() => {
		if (!drag) return;
		const end = () => {
			if (drag.from !== drag.to) {
				dragged.current = true;
				window.setTimeout(() => {
					dragged.current = false;
				}, 0);
				setDraft({ start: Math.min(drag.from, drag.to), end: Math.max(drag.from, drag.to) });
			}
			setDrag(null);
		};
		window.addEventListener("pointerup", end);
		window.addEventListener("pointercancel", end);
		return () => {
			window.removeEventListener("pointerup", end);
			window.removeEventListener("pointercancel", end);
		};
	}, [drag]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: path names the file the draft was on.
	useEffect(clearDraft, [path]);
	const rows = useMemo<DiffRow[]>(() => {
		const wholeFile = fileNotes.filter(n => n.anchor.kind === "diff" && !n.anchor.lines);
		const out: DiffRow[] = owner ? [{ kind: "file" }] : [];
		if (draft === "file") out.push({ kind: "draft", lines: null });
		for (const note of wholeFile) out.push({ kind: "note", note });
		const placed = new Set(wholeFile.map(n => n.id));
		lines.forEach((line, index) => {
			out.push({ kind: "line", index });
			if (line.newLine === undefined) return;
			for (const note of fileNotes) {
				if (note.anchor.kind === "diff" && note.anchor.lines?.end === line.newLine) {
					out.push({ kind: "note", note });
					placed.add(note.id);
				}
			}
			if (draft !== "file" && draft?.end === line.newLine) out.push({ kind: "draft", lines: draft });
		});
		for (const note of fileNotes) if (!placed.has(note.id)) out.push({ kind: "note", note });
		return out;
	}, [lines, fileNotes, draft, owner]);
	const marked = drag
		? { start: Math.min(drag.from, drag.to), end: Math.max(drag.from, drag.to) }
		: draft === "file"
			? null
			: draft;
	return (
		<div
			className="omp-pane-diff font-mono text-sc-xs leading-(--sc-leading-relaxed)"
			data-highlighted={tokens ? "true" : undefined}
			data-language={language}
			style={{ "--sc-gutter-digits": gutterDigits } as CSSProperties}
		>
			<VirtualRows
				estimate={20}
				inFlow={inFlow}
				itemKey={row => (row.kind === "line" ? row.index : row.kind === "note" ? row.note.id : row.kind)}
				items={rows}
				scroller={scroller}
				scrollTo={
					jump
						? {
								index: Math.max(
									0,
									rows.findIndex(r => r.kind === "line" && r.index === jump.line),
								),
								serial: jump.serial,
							}
						: undefined
				}
			>
				{row => {
					if (row.kind === "file")
						return (
							<div className="px-2 py-0.5 font-sans">
								<LinkButton
									className="text-sc-xs"
									data-note-file
									onClick={() => setDraft(c => (c === "file" ? null : "file"))}
									tone="muted"
								>
									{t("reviewNotes.addOnFile")}
								</LinkButton>
							</div>
						);
					if (row.kind === "note")
						return (
							<div className="border-y border-(--sc-line) bg-(--sc-surface-elevated) px-2 font-sans">
								<NoteCard note={row.note} />
							</div>
						);
					if (row.kind === "draft") {
						const anchor = { kind: "diff", path, lines: row.lines } as const;
						return (
							<div className="border-y border-(--sc-line) bg-(--sc-surface-elevated) font-sans">
								<NoteEditor
									initial={draftBody}
									label={t("reviewNotes.newLabel", { place: noteLabel(t, anchor) })}
									onCancel={clearDraft}
									onChange={setDraftBody}
									onSave={body => {
										if (owner) useReviewNotesStore.getState().add({ owner, anchor, body });
										clearDraft();
									}}
								/>
							</div>
						);
					}
					const line = lines[row.index] as DiffLine;
					const lineTokens = tokens?.[row.index];
					const ln = line.newLine;
					const isMarked = inRange(ln, marked);
					return (
						<div
							className={cx(
								"group flex items-start px-2",
								line.type === "add" && "bg-(--sc-success-soft)",
								line.type === "remove" && "bg-(--sc-danger-soft)",
								isMarked && "bg-(--sc-accent-soft)",
							)}
							data-note-marked={isMarked || undefined}
							onPointerEnter={() => drag && ln !== undefined && setDrag({ ...drag, to: ln })}
						>
							{owner && (
								<span className="flex w-5 shrink-0 justify-center">
									{ln !== undefined && (
										<IconButton
											className="opacity-0 group-hover:opacity-100 focus-visible:opacity-100 [@media(hover:none)]:opacity-100"
											data-note-add={ln}
											icon={<Plus />}
											label={t("reviewNotes.addOnLine", { line: ln })}
											onClick={event => {
												if (dragged.current) {
													dragged.current = false;
													return;
												}
												setDraft(c =>
													event.shiftKey && c && c !== "file"
														? { start: Math.min(c.start, ln), end: Math.max(c.end, ln) }
														: { start: ln, end: ln },
												);
											}}
											onPointerDown={event => {
												if (event.button !== 0 || event.shiftKey || event.pointerType === "touch") return;
												event.currentTarget.releasePointerCapture?.(event.pointerId);
												setDrag({ from: ln, to: ln });
											}}
											size="inline"
										/>
									)}
								</span>
							)}
							<span aria-hidden className={GUTTER_CLASS}>
								{line.oldLine}
							</span>
							<span aria-hidden className={GUTTER_CLASS}>
								{line.newLine}
							</span>
							<span aria-hidden className="shrink-0 pr-2 text-(--sc-text-subtle)">
								{line.type === "add" ? "+" : line.type === "remove" ? "−" : " "}
							</span>
							<span className="min-w-0 whitespace-pre-wrap break-words text-(--sc-text)">
								{lineTokens
									? lineTokens.map((tok, k) =>
											tok.className ? (
												<span className={tok.className} key={k}>
													{tok.text}
												</span>
											) : (
												tok.text
											),
										)
									: line.content}
							</span>
						</div>
					);
				}}
			</VirtualRows>
		</div>
	);
}

export interface ImageDiffProps {
	rpc: TabRpc;
	root: string;
	path: string;
	oldPath?: string;
	against?: string;
}

export function ImageDiff({ rpc, root, path, oldPath, against }: ImageDiffProps) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const [sides, setSides] = useState<{ before: string | null; after: string | null } | null>(null);
	useEffect(() => {
		let active = true;
		setSides(null);
		const file = joinPath(root, path);
		const before = rpc
			.command({ type: "get_git_image", path: oldPath ?? path, ...(against ? { against } : {}) })
			.then(res => (res.success ? ((res.data as RpcGitImage).before ?? null) : null))
			.catch(() => null);
		const after = (tabId ? window.omp.fs.readImage(file, tabId) : window.omp.fs.readImage(file))
			.then(res => (res.ok ? res.dataUrl : null))
			.catch(() => null);
		void Promise.all([before, after]).then(([b, a]) => active && setSides({ before: b, after: a }));
		return () => {
			active = false;
		};
	}, [rpc, root, path, oldPath, against, tabId]);
	const renderSide = (label: string, url: string | null | undefined, missing: string) => (
		<Card className="flex min-w-0 flex-1 flex-col gap-2" padding="sm">
			<span className="text-sc-xs text-(--sc-text-muted)">{label}</span>
			{url === undefined ? (
				<Skeleton className="h-32 w-full" />
			) : url ? (
				<ZoomableImage alt={`${label}: ${path}`} className="max-h-80 w-full object-contain" src={url} />
			) : (
				<p className="text-sc-sm text-(--sc-text-muted)">{missing}</p>
			)}
		</Card>
	);
	return (
		<div className="flex flex-wrap gap-2 p-3" data-image-diff>
			{renderSide(t("scm.image.before"), sides?.before, t("scm.image.noBefore"))}
			{renderSide(t("scm.image.after"), sides?.after, t("scm.image.noAfter"))}
		</div>
	);
}

interface DiffBodyProps {
	diff: RpcGitDiff | null | undefined;
	lines?: readonly DiffLine[];
	path: string;
	scroller: HTMLElement | null;
	error?: string | null;
	notes?: { owner: string };
	inFlow?: boolean;
	jump?: { line: number; serial: number };
	image?: ImageDiffProps;
	emptyAsState?: boolean;
}

export function DiffBody(props: DiffBodyProps) {
	const t = useT();
	const { diff, lines, path, scroller, error, notes, inFlow, jump, image, emptyAsState } = props;
	const parsed = useMemo(() => lines ?? (diff?.kind === "text" ? parseRepositoryDiff(diff.diff) : []), [lines, diff]);
	if (!diff) {
		if (error) return inFlow ? <p className="px-3 py-2 text-sc-sm text-(--sc-danger)">{error}</p> : null;
		return <DiffSkeleton label={t("common.loading")} />;
	}
	if (diff.kind === "text")
		return (
			<>
				<DiffLines inFlow={inFlow} jump={jump} lines={parsed} notes={notes} path={path} scroller={scroller} />
				{diff.truncated && !inFlow && (
					<p className="p-3 text-sc-xs text-(--sc-warning)">{t("diffPanel.previewLimited")}</p>
				)}
			</>
		);
	if (image) return <ImageDiff {...image} />;
	const label = t(`diffPanel.kind.${diff.kind}`);
	return emptyAsState ? (
		<EmptyState size="sm" title={label} />
	) : (
		<p className="px-3 py-2 text-sc-sm text-(--sc-text-muted)">{label}</p>
	);
}
