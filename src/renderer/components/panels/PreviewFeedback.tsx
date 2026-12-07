/**
 * Feedback on the shown preview page (C137–C139) and the agent's visual bar (C141):
 * element/region picking, numbered pins, region screenshot markup, CSS variable tweaks,
 * and sending feedback to the composer.
 */
import {
	ArrowUpToLine,
	Crosshair,
	Eraser,
	MousePointerClick,
	Pencil,
	RotateCcw,
	Send,
	SlidersHorizontal,
	SquareDashed,
	Undo2,
	X,
} from "lucide-react";
import { type PointerEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
	PreviewCssVariable,
	PreviewElement,
	PreviewPageRequest,
	PreviewRequest,
	PreviewState,
} from "../../../shared/preview";
import type { ImageContent } from "../../../shared/rpc-types";
import { handToTab } from "../../lib/composer-handoff";
import { formatTimeAgo } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { previewPageLines } from "../../lib/review-notes";
import { previewPageKey, useReviewNotesStore } from "../../stores/review-notes";
import { toastError } from "../../stores/toast";
import { AsyncSection, Button, Chip, IconButton, Input, Modal, Select, Tooltip } from "../common";
import { useNotesOwner, useSessionNotes } from "./notes/ReviewNotes";
import { causeMessage, useDialogData } from "./panel-hooks";

export interface PreviewNote {
	id: string;
	n: number;
	kind: "element" | "region";
	elements: PreviewElement[];
	image?: string;
	comment: string;
}

type Translate = (key: string, params?: Record<string, string | number>) => string;
type Stroke = [number, number][];

const PEN_COLOR = "#ef4444";
const pageAction = <R extends PreviewPageRequest>(request: R) => window.omp.preview.page(request);
const elementLabel = (el: PreviewElement | undefined) => (el ? `<${el.tag}>${el.text ? ` ${el.text}` : ""}` : "");

export function paintMarkup(canvas: HTMLCanvasElement, image: HTMLImageElement, strokes: readonly Stroke[]): void {
	const ctx = canvas.getContext("2d");
	if (!ctx) return;
	ctx.drawImage(image, 0, 0);
	ctx.strokeStyle = PEN_COLOR;
	ctx.lineCap = "round";
	ctx.lineJoin = "round";
	ctx.lineWidth = Math.max(4, Math.round(Math.max(image.naturalWidth, image.naturalHeight) / 250));
	for (const [first, ...rest] of strokes) {
		if (!first) continue;
		ctx.beginPath();
		ctx.moveTo(...first);
		if (rest.length === 0) ctx.lineTo(first[0] + 0.01, first[1]);
		for (const point of rest) ctx.lineTo(...point);
		ctx.stroke();
	}
}

function PreviewMarkupDialog({
	image,
	n,
	onSave,
	onClose,
}: {
	image: string | null;
	n: number;
	onSave: (image: string) => void;
	onClose: () => void;
}) {
	const t = useT();
	const tf = (k: string, p?: Record<string, string | number>) => t(`panel.preview.feedback.${k}`, p);
	const canvas = useRef<HTMLCanvasElement | null>(null);
	const [picture, setPicture] = useState<HTMLImageElement | null>(null);
	const [strokes, setStrokes] = useState<Stroke[]>([]);
	const drawing = useRef(false);

	useEffect(() => {
		setStrokes([]);
		setPicture(null);
		if (!image) return;
		const next = new Image();
		let live = true;
		next.onload = () => live && setPicture(next);
		next.src = `data:image/png;base64,${image}`;
		return () => {
			live = false;
		};
	}, [image]);

	useEffect(() => {
		const target = canvas.current;
		if (!target || !picture) return;
		if (target.width !== picture.naturalWidth) target.width = picture.naturalWidth;
		if (target.height !== picture.naturalHeight) target.height = picture.naturalHeight;
		paintMarkup(target, picture, strokes);
	}, [picture, strokes]);

	const at = (e: PointerEvent<HTMLCanvasElement>): [number, number] => {
		const box = e.currentTarget.getBoundingClientRect();
		const scale = e.currentTarget.width / (box.width || 1);
		return [(e.clientX - box.left) * scale, (e.clientY - box.top) * scale];
	};
	const stop = () => {
		drawing.current = false;
	};
	const save = () => {
		const data = canvas.current?.toDataURL("image/png");
		if (data) onSave(data.slice(data.indexOf(",") + 1));
		onClose();
	};
	return (
		<Modal
			footer={
				<>
					{(
						[
							["drawUndo", <Undo2 key="u" />, () => setStrokes(c => c.slice(0, -1))],
							["drawClear", <Eraser key="e" />, () => setStrokes([])],
						] as const
					).map(([key, icon, onClick]) => (
						<Button
							disabled={strokes.length === 0}
							icon={icon}
							key={key}
							onClick={onClick}
							size="sm"
							variant="ghost"
						>
							{tf(key)}
						</Button>
					))}
					<span className="flex-1" />
					<Button onClick={onClose} size="sm" variant="secondary">
						{t("common.cancel")}
					</Button>
					<Button disabled={!picture} onClick={save} size="sm" variant="primary">
						{t("common.save")}
					</Button>
				</>
			}
			onClose={onClose}
			open={image !== null}
			size="lg"
			title={tf("drawTitle", { n })}
		>
			<p className="pb-2 text-sc-xs text-(--sc-text-muted)">{tf("drawHint")}</p>
			<canvas
				aria-label={tf("regionImage", { n })}
				className="mx-auto block h-auto max-w-full cursor-crosshair touch-none rounded-(--sc-radius-sm) border border-(--sc-line-strong)"
				data-preview-markup
				onPointerCancel={stop}
				onPointerDown={e => {
					e.currentTarget.setPointerCapture(e.pointerId);
					drawing.current = true;
					const pt = at(e);
					setStrokes(c => [...c, [pt]]);
				}}
				onPointerMove={e => {
					if (!drawing.current) return;
					const pt = at(e);
					setStrokes(c => (c.length ? [...c.slice(0, -1), [...(c.at(-1) as Stroke), pt]] : c));
				}}
				onPointerUp={stop}
				ref={canvas}
				role="img"
			/>
		</Modal>
	);
}

export function previewFeedbackMessage(
	t: Translate,
	page: { title: string; url: string },
	notes: readonly PreviewNote[],
	changed: Readonly<Record<string, [string, string]>>,
): { text: string; images: ImageContent[] } {
	const images: ImageContent[] = [];
	const lines = previewPageLines(
		t,
		page,
		notes.map(n => ({ anchor: { n: n.n, pick: n.kind, elements: n.elements, image: n.image }, body: n.comment })),
		images,
	);
	const variables = Object.entries(changed).filter(([, [from, to]]) => from !== to);
	if (variables.length > 0) {
		lines.push(t("panel.preview.feedback.variablesLine"));
		for (const [name, [from, to]] of variables) lines.push(`- ${name}: ${from || "∅"} → ${to}`);
	}
	return { text: lines.join("\n"), images };
}

export type PreviewFeedback = ReturnType<typeof usePreviewFeedback>;

export function usePreviewFeedback(state: PreviewState, tabId: string | null) {
	const t = useT();
	const { owner } = useNotesOwner(tabId);
	const pageKey = previewPageKey(state);
	const sessionNotes = useSessionNotes(owner);
	const notes = useMemo<PreviewNote[]>(
		() =>
			sessionNotes.flatMap(n =>
				n.anchor.kind === "preview" && n.anchor.page === pageKey
					? [
							{
								id: n.id,
								n: n.anchor.n,
								kind: n.anchor.pick,
								elements: n.anchor.elements,
								...(n.anchor.image ? { image: n.anchor.image } : {}),
								comment: n.body,
							},
						]
					: [],
			),
		[sessionNotes, pageKey],
	);
	const [picking, setPicking] = useState<"element" | "region" | null>(null);
	const [variables, setVariables] = useState<PreviewCssVariable[] | null>(null);
	const [changed, setChanged] = useState<Record<string, [string, string]>>({});
	const shownKey = useRef(pageKey);
	useEffect(() => {
		if (shownKey.current === pageKey) return;
		shownKey.current = pageKey;
		setPicking(null);
		setVariables(null);
		setChanged({});
	}, [pageKey]);
	const failed = useCallback(
		(error: unknown) => toastError({ title: t("panel.preview.feedback.failed"), error }),
		[t],
	);
	const pinsKey = JSON.stringify(
		notes.flatMap(n => (n.kind === "element" && n.elements[0] ? [{ n: n.n, selector: n.elements[0].selector }] : [])),
	);
	const pinsShown = useRef("[]");
	useEffect(() => {
		if (pinsShown.current === pinsKey || !state.url) return;
		pinsShown.current = pinsKey;
		void pageAction({ action: "pins", pins: JSON.parse(pinsKey) }).catch(() => {});
	}, [pinsKey, state.url]);

	const store = useReviewNotesStore.getState;
	const addNote = (kind: "element" | "region", elements: PreviewElement[], image?: string) => {
		if (!owner) return;
		store().add({
			owner,
			anchor: {
				kind: "preview",
				page: pageKey,
				title: state.title,
				url: state.url,
				pick: kind,
				elements,
				...(image ? { image } : {}),
			},
			body: "",
		});
	};
	const pick = async (kind: "element" | "region") => {
		setPicking(kind);
		try {
			if (kind === "element") {
				const el = await pageAction({ action: "pick" });
				if (el) addNote(kind, [el]);
			} else {
				const region = await pageAction({ action: "region" });
				if (region) addNote(kind, region.elements, region.image);
			}
		} catch (error) {
			failed(error);
		} finally {
			setPicking(null);
		}
	};

	return {
		notes,
		updateNote: (id: string, change: { comment?: string; elements?: PreviewElement[]; image?: string }) => {
			const note = store().notes.find(entry => entry.id === id);
			if (note?.anchor.kind !== "preview") return;
			store().update(id, {
				...(change.comment === undefined ? {} : { body: change.comment }),
				...(change.elements || change.image
					? {
							anchor: {
								...note.anchor,
								...(change.elements ? { elements: change.elements } : {}),
								...(change.image ? { image: change.image } : {}),
							},
						}
					: {}),
			});
		},
		removeNote: (id: string) => store().remove([id]),
		picking,
		variables,
		changed,
		pick: (kind: "element" | "region") => void pick(kind),
		cancel: () => void pageAction({ action: "cancel" }).catch(() => {}),
		openVariables: () => void pageAction({ action: "tweaks" }).then(setVariables, failed),
		closeVariables: () => setVariables(null),
		setVariable: (name: string, value: string) => {
			const before = variables?.find(v => v.name === name)?.value ?? "";
			setChanged(cur => ({ ...cur, [name]: [cur[name]?.[0] ?? before, value] }));
			setVariables(cur => cur?.map(v => (v.name === name ? { ...v, value } : v)) ?? null);
			void pageAction({ action: "setVariable", name, value }).catch(failed);
		},
		resetVariables: async () => {
			try {
				await pageAction({ action: "clearVariables" });
				setChanged({});
				setVariables(await pageAction({ action: "tweaks" }));
			} catch (error) {
				failed(error);
			}
		},
		send: () => {
			const msg = previewFeedbackMessage(t, state, notes, changed);
			if (tabId) handToTab(tabId, { ...msg, mode: "prepend" });
			else window.dispatchEvent(new CustomEvent("omp:fill-composer", { detail: { ...msg, prepend: true } }));
			store().remove(notes.map(n => n.id));
			setChanged({});
		},
		discard: () => store().remove(notes.map(n => n.id)),
	};
}

export function PreviewFeedbackBar({
	state,
	feedback,
	command,
	tabId,
	pageReady,
}: {
	state: PreviewState;
	feedback: PreviewFeedback;
	command: (request: PreviewRequest) => void;
	tabId: string | null;
	pageReady: boolean;
}) {
	const t = useT();
	const tf = (k: string, p?: Record<string, string | number>) => t(`panel.preview.feedback.${k}`, p);
	const { notes, picking, variables } = feedback;
	const [drawingOn, setDrawingOn] = useState<PreviewNote | null>(null);
	const visual = state.visual;
	const sendable = notes.length > 0 || Object.values(feedback.changed).some(([from, to]) => from !== to);
	if (!visual && !picking && notes.length === 0 && !variables) return null;
	const highlight = (selector: string) => void pageAction({ action: "highlight", selector }).catch(() => {});

	const tools = [
		[
			"element",
			<MousePointerClick key="e" />,
			picking === "element",
			() => (picking === "element" ? feedback.cancel() : feedback.pick("element")),
		],
		[
			"region",
			<SquareDashed key="r" />,
			picking === "region",
			() => (picking === "region" ? feedback.cancel() : feedback.pick("region")),
		],
		[
			"variables",
			<SlidersHorizontal key="v" />,
			variables !== null,
			() => (variables ? feedback.closeVariables() : feedback.openVariables()),
		],
	] as const;

	return (
		<div className="flex max-h-[45%] min-w-0 shrink-0 flex-col border-b border-(--sc-line)" data-preview-feedback>
			<div className="flex min-w-0 items-center gap-1 px-3 py-1">
				{visual ? (
					<div className="flex min-w-0 flex-1 items-center gap-2" data-preview-visual={visual.id}>
						<Tooltip content={visual.label} describe={false}>
							<span className="truncate text-sc-xs font-medium text-(--sc-text)" tabIndex={0}>
								{visual.label}
							</span>
						</Tooltip>
						{visual.versions.length > 1 && (
							<Select
								aria-label={t("panel.preview.visual.version")}
								className="w-auto"
								controlSize="sm"
								onChange={e =>
									tabId &&
									command({
										action: "showVisual",
										tabId,
										visualId: visual.id,
										version: Number(e.target.value),
									})
								}
								options={[...visual.versions].reverse().map(v => ({
									value: String(v.version),
									label: t("panel.preview.visual.versionOf", {
										version: v.version,
										count: visual.versions.length,
									}),
								}))}
								value={String(visual.version)}
							/>
						)}
					</div>
				) : (
					<span className="min-w-0 flex-1" />
				)}
				{tools.map(([key, icon, pressed, onClick]) => (
					<IconButton
						disabled={!pageReady}
						icon={icon}
						key={key}
						label={tf(key)}
						onClick={onClick}
						pressed={pressed}
						size="sm"
					/>
				))}
			</div>
			{picking && (
				<div
					className="flex min-w-0 items-center gap-2 bg-(--sc-accent-soft) px-3 py-1.5 text-sc-xs text-(--sc-text)"
					data-preview-picking={picking}
					role="status"
				>
					<span className="min-w-0 flex-1">{tf(picking === "element" ? "pickHint" : "regionHint")}</span>
					<Button onClick={feedback.cancel} size="sm" variant="secondary">
						{t("common.cancel")}
					</Button>
				</div>
			)}
			<div className="min-h-0 overflow-y-auto">
				{notes.length > 0 && (
					<ol aria-label={tf("notes")} className="flex flex-col gap-1 px-3 py-1.5" data-preview-notes>
						{notes.map(note => {
							const [first] = note.elements;
							return (
								<li className="flex min-w-0 flex-col gap-1" data-preview-note={note.n} key={note.n}>
									<div className="flex min-w-0 items-center gap-1.5 text-sc-xs">
										<span className="inline-flex size-4 shrink-0 items-center justify-center rounded-full bg-(--sc-accent) text-sc-2xs font-semibold text-(--sc-accent-fg)">
											{note.n}
										</span>
										<Tooltip content={first?.selector ?? ""} hidden={!first}>
											<span
												className="min-w-0 flex-1 truncate font-mono text-(--sc-text-muted)"
												tabIndex={first ? 0 : undefined}
											>
												{note.kind === "element"
													? elementLabel(first)
													: tf("regionTitle", { count: note.elements.length })}
											</span>
										</Tooltip>
										{note.kind === "element" && first && (
											<>
												<IconButton
													icon={<Crosshair />}
													label={tf("show", { n: note.n })}
													onClick={() => highlight(first.selector)}
													size="sm"
												/>
												<IconButton
													icon={<ArrowUpToLine />}
													label={tf("parent", { n: note.n })}
													onClick={async () => {
														const parent = await pageAction({
															action: "parent",
															selector: first.selector,
														}).catch(() => null);
														if (parent) feedback.updateNote(note.id, { elements: [parent] });
													}}
													size="sm"
												/>
											</>
										)}
										<IconButton
											icon={<X />}
											label={tf("remove", { n: note.n })}
											onClick={() => feedback.removeNote(note.id)}
											size="sm"
										/>
									</div>
									{note.kind === "region" && (
										<div className="flex min-w-0 items-start gap-2">
											{note.image && (
												<div className="flex shrink-0 flex-col items-center gap-0.5">
													<img
														alt={tf("regionImage", { n: note.n })}
														className="max-h-16 max-w-24 rounded-(--sc-radius-sm) border border-(--sc-line-strong) object-contain"
														src={`data:image/png;base64,${note.image}`}
													/>
													<IconButton
														icon={<Pencil />}
														label={tf("draw", { n: note.n })}
														onClick={() => setDrawingOn(note)}
														size="sm"
													/>
												</div>
											)}
											<ul
												aria-label={tf("elements")}
												className="flex min-w-0 flex-1 flex-wrap gap-1"
												data-preview-elements
											>
												{note.elements.map(el => (
													<Chip
														as="li"
														className="max-w-48 font-mono"
														key={el.selector}
														onClick={() => highlight(el.selector)}
														tooltip={el.selector}
													>
														{elementLabel(el)}
													</Chip>
												))}
											</ul>
										</div>
									)}
									<Input
										aria-label={tf("comment", { n: note.n })}
										controlSize="sm"
										onChange={e => feedback.updateNote(note.id, { comment: e.target.value })}
										placeholder={tf("commentPlaceholder")}
										value={note.comment}
									/>
								</li>
							);
						})}
					</ol>
				)}
				{variables && (
					<section aria-label={tf("variables")} className="px-3 py-1.5" data-preview-variables>
						{variables.length === 0 ? (
							<p className="text-sc-xs text-(--sc-text-muted)">{tf("noVariables")}</p>
						) : (
							<div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] items-center gap-x-2 gap-y-1">
								{variables.map(v => (
									<label className="contents" key={v.name}>
										<Tooltip content={v.name} describe={false}>
											<span className="truncate font-mono text-sc-xs text-(--sc-text-muted)" tabIndex={0}>
												{v.name}
											</span>
										</Tooltip>
										<Input
											controlSize="sm"
											mono
											onChange={e => feedback.setVariable(v.name, e.target.value)}
											value={v.value}
										/>
									</label>
								))}
							</div>
						)}
						<div className="flex justify-end pt-1">
							<Button
								disabled={Object.keys(feedback.changed).length === 0}
								icon={<RotateCcw />}
								onClick={() => void feedback.resetVariables()}
								size="sm"
								variant="ghost"
							>
								{tf("resetVariables")}
							</Button>
						</div>
					</section>
				)}
			</div>
			{sendable && (
				<div className="flex items-center justify-end gap-1 px-3 py-1.5">
					<Button disabled={notes.length === 0} onClick={feedback.discard} size="sm" variant="ghost">
						{tf("discard")}
					</Button>
					<Button icon={<Send />} onClick={feedback.send} size="sm" variant="primary">
						{tf("send")}
					</Button>
				</div>
			)}
			<PreviewMarkupDialog
				image={drawingOn?.image ?? null}
				n={drawingOn?.n ?? 0}
				onClose={() => setDrawingOn(null)}
				onSave={image => drawingOn && feedback.updateNote(drawingOn.id, { image })}
			/>
		</div>
	);
}

export function AllVisualsDialog({
	open,
	onClose,
	onOpen,
}: {
	open: boolean;
	onClose: () => void;
	onOpen: (visualId: string) => void;
}) {
	const t = useT();
	const tv = (k: string, p?: Record<string, string | number>) => t(`panel.preview.visual.${k}`, p);
	const { data: records, error, load } = useDialogData(open, () => window.omp.preview.visuals());
	return (
		<Modal onClose={onClose} open={open} size="md" title={tv("allTitle")}>
			<AsyncSection
				empty={records?.length === 0}
				emptyLabel={tv("none")}
				error={error ? causeMessage(error) : null}
				hasData={records !== null}
				loading={records === null && !error}
				onRetry={() => void load()}
			>
				<ul className="flex flex-col" data-preview-visual-list>
					{records?.map(r => (
						<li className="flex min-w-0 items-center gap-2 border-b border-(--sc-line) py-2" key={r.id}>
							<div className="min-w-0 flex-1">
								<div className="truncate text-sc-sm font-medium text-(--sc-text)">{r.label}</div>
								<Tooltip content={r.target || r.cwd} describe={false}>
									<div className="truncate text-sc-xs text-(--sc-text-muted)" tabIndex={0}>
										{tv(`kind.${r.kind}`)} · {r.target || r.cwd}
									</div>
								</Tooltip>
								<div className="text-sc-xs text-(--sc-text-muted)">
									{tv("meta", { count: r.versions, when: formatTimeAgo(r.updatedAt) })}
								</div>
							</div>
							<Button
								aria-label={tv("open", { label: r.label })}
								onClick={() => {
									onOpen(r.id);
									onClose();
								}}
								size="sm"
								variant="secondary"
							>
								{tv("openShort")}
							</Button>
						</li>
					))}
				</ul>
			</AsyncSection>
		</Modal>
	);
}
