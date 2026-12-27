/**
 * The open document: one row of controls, its YAML as chips, and the text to read, to edit, or to edit beside what it
 * will look like. The three ways keep the reader's place.
 */
import { ArrowLeft, ArrowRight, BookOpen, Ellipsis, PencilLine, Star } from "lucide-react";
import { type ReactNode, type RefObject, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import type { HomeEdge } from "../../../shared/home-repo";
import { copyText } from "../../lib/format";
import { motionAllowed } from "../../lib/motion";
import { fill, useHomeWords } from "../../locales/home-repo";
import { type HomeDocument, homeError, useHomeRepoStore } from "../../stores/home-repo";
import {
	Badge,
	Button,
	Chip,
	EmptyState,
	IconButton,
	InlineNotice,
	LinkButton,
	MenuButton,
	SegmentedChoice,
} from "../common";
import type { TextEditorHandle } from "../common/TextEditor";
import "../../styles/home-repo-editor.css";
import { statusTone } from "./DocumentPeek";
import { type FrontmatterField, readFrontmatter } from "./frontmatter";
import { HomeMarkdown } from "./HomeMarkdown";
import { errorText, maySave } from "./home-actions";
import { MergeEditor } from "./MergeEditor";
import { findHeading, headingElements, type OutlineItem } from "./outline";
import { Rows } from "./Rows";
import { carried, drawnPlaces, headingAt, useReadingPlace } from "./reading-place";
import { useViewCycle } from "./use-document-keys";
import { WikiEditor } from "./WikiEditor";
import { linkText, resolveLink } from "./wiki-links";

type Mode = "read" | "edit" | "split";
const MODES: readonly Mode[] = ["read", "edit", "split"];
/** A heading this far under the top edge is the one being read. */
const READING_LINE = 72;

/** Goes to an outline item in whichever view is on screen. */
export type ShowHeading = (item: number) => void;

export function DocumentPane({
	document,
	edges,
	index,
	outline,
	showHeading,
	leading,
	trailing,
	onTag,
	onMissing,
	onRename,
	onGraph,
	phone,
}: {
	document: HomeDocument | null;
	edges: readonly HomeEdge[];
	index: ReadonlyMap<string, string | null>;
	outline: readonly OutlineItem[];
	/** Set here: how the outline moves this pane. */
	showHeading: RefObject<ShowHeading>;
	leading?: ReactNode;
	trailing?: ReactNode;
	onTag: (tag: string) => void;
	onMissing: (name: string) => void;
	onRename: (path: string) => void;
	/** Shows the graph around this document. */
	onGraph: () => void;
	phone: boolean;
}) {
	const words = useHomeWords();
	const path = useHomeRepoStore(state => state.path);
	const draft = useHomeRepoStore(state => (state.path ? state.drafts[state.path] : undefined));
	const saving = useHomeRepoStore(state => state.path !== null && state.saving[state.path] === true);
	const saveFailure = useHomeRepoStore(state => (state.saveFailure?.path === state.path ? state.saveFailure : null));
	const failure = useHomeRepoStore(state =>
		state.documentFailure?.path === state.path ? state.documentFailure.error : null,
	);
	const clash = useHomeRepoStore(state => (state.clash?.path === state.path ? state.clash : null));
	const heading = useHomeRepoStore(state => state.heading);
	const editing = useHomeRepoStore(state => state.editing) && maySave();
	const split = useReadingPlace(state => state.split) && !phone;
	const repositoryConflict = useHomeRepoStore(state => state.snapshot?.sync === "conflict");
	const favourite = useHomeRepoStore(state => state.path !== null && state.marks.favourites.includes(state.path));
	const canBack = useHomeRepoStore(state => state.back.length > 0);
	const canForward = useHomeRepoStore(state => state.forward.length > 0);
	const scroller = useRef<HTMLDivElement>(null);
	const text = draft?.text ?? document?.markdown ?? null;

	const editor = useRef<TextEditorHandle | null>(null);
	const [loaded, setLoaded] = useState<string | null>(null);
	/** What the editor shows: another text means the document changed under it (a merge, a pull). */
	const typed = useRef<string | null>(null);
	const editorOn = editing && document !== null && !clash;
	const mode: Mode = !editing ? "read" : split ? "split" : "edit";
	const drawn = text !== null && document !== null && !clash && mode !== "edit";
	useEffect(() => {
		if (!editorOn) {
			setLoaded(null);
			typed.current = null;
		}
	}, [editorOn]);
	useEffect(() => {
		if (loaded !== path || text === null || typed.current === text) return;
		typed.current = text;
		editor.current?.replace(text);
	}, [loaded, path, text]);

	/** The text as it is drawn: typing goes first, the picture of it follows. */
	const view = useDeferredValue(useMemo(() => ({ path, text }), [path, text]));
	const shownText = view.path === path ? view.text : text;
	/** Where the text on screen begins, as an offset in it, and whether its last line shows. The next view starts there. */
	const top = useRef({ offset: 0, end: false });
	/** The view that still has to be put there after a change of mode. */
	const waiting = useRef<"editor" | "drawn" | null>(null);
	/** An outline item that was picked stays the current one until the person scrolls: the last ones never reach the top. */
	const picked = useRef(false);
	const moved = () => {
		picked.current = false;
	};
	const setActive = useReadingPlace(state => state.setActive);
	const places = () => (scroller.current && drawn ? drawnPlaces(scroller.current, outline, text?.length ?? 0) : null);
	/** Puts the drawn text at `top`; false while its headings are not drawn yet. */
	const followTop = (): boolean => {
		const [root, marks] = [scroller.current, places()];
		if (!root || !marks || marks.items.length < outline.length) return false;
		const { offset, end } = top.current;
		root.scrollTop = end ? root.scrollHeight : carried(offset, marks.offsets, marks.tops);
		return true;
	};
	const readDrawn = () => {
		const [root, marks] = [scroller.current, places()];
		// Beside the editor the drawn text follows it, and the editor says where the person is.
		if (!root || !marks || editorOn || waiting.current) return;
		const end = root.scrollTop > 0 && root.scrollTop + root.clientHeight >= root.scrollHeight - 1;
		top.current = { offset: carried(root.scrollTop, marks.tops, marks.offsets), end };
		if (picked.current) return;
		const tops = marks.tops.slice(1, -1);
		const line = root.scrollTop + READING_LINE;
		const at = end ? tops.length - 1 : tops.findLastIndex(place => place <= line);
		// At the top of a page its first heading is the one being read, with its chips above it.
		const first = (tops[0] ?? Infinity) < root.clientHeight / 2 ? 0 : -1;
		setActive(marks.items[at < 0 ? first : at] ?? -1);
	};
	const readEditor = (offset: number, end: boolean) => {
		if (waiting.current) return;
		top.current = { offset, end };
		if (!picked.current) setActive(Math.max(headingAt(outline, offset), outline.length > 0 ? 0 : -1));
		if (mode === "split") followTop();
	};
	const newest = useRef({ readDrawn, followTop });
	newest.current = { readDrawn, followTop };
	const frame = useRef(0);
	const onScroll = () => {
		cancelAnimationFrame(frame.current);
		frame.current = requestAnimationFrame(() => newest.current.readDrawn());
	};
	useEffect(() => () => cancelAnimationFrame(frame.current), []);

	const go = (item: number, smooth: boolean) => {
		const target = outline[item];
		if (!target) return;
		picked.current = true;
		waiting.current = null;
		setActive(item);
		if (editorOn) return editor.current?.reveal(target.offset);
		if (!scroller.current) return;
		const element = headingElements(scroller.current, outline)[item];
		element?.scrollIntoView?.({ block: "start", behavior: smooth && motionAllowed() ? "smooth" : "auto" });
		element?.setAttribute("tabindex", "-1");
		element?.focus({ preventScroll: true });
	};
	showHeading.current = item => go(item, true);
	// biome-ignore lint/correctness/useExhaustiveDependencies: another document starts at its top.
	useEffect(() => {
		if (scroller.current) scroller.current.scrollTop = 0;
		top.current = { offset: 0, end: false };
		waiting.current = null;
		picked.current = false;
		setActive(-1);
	}, [path]);
	// A link to a heading waits for its document's outline, then for the text to be drawn.
	const goNewest = useRef(go);
	goNewest.current = go;
	useEffect(() => {
		if (heading === null || outline.length === 0 || (editorOn && loaded !== path)) return;
		const item = findHeading(outline, heading);
		const frame = requestAnimationFrame(() => {
			if (item >= 0) goNewest.current(item, false);
			useHomeRepoStore.getState().headingShown();
		});
		return () => cancelAnimationFrame(frame);
	}, [heading, outline, editorOn, loaded, path]);
	// Another way of looking at the same document starts where the last one was.
	const showMode = (next: Mode) => {
		if (next === mode) return;
		const inside = top.current.offset > 0;
		waiting.current = inside && mode === "read" ? "editor" : inside && next === "read" ? "drawn" : null;
		if (next !== "read") useReadingPlace.getState().setLayout({ split: next === "split" });
		useHomeRepoStore.getState().setEditing(next !== "read");
	};
	// biome-ignore lint/correctness/useExhaustiveDependencies: newly drawn text moves the headings.
	useEffect(() => {
		if (editorOn && loaded !== path) return;
		const frame = requestAnimationFrame(() => {
			if (editorOn && waiting.current === "editor") {
				waiting.current = null;
				// Putting the text in place takes the focus; a field the person went on to meanwhile keeps it.
				const held = window.document.activeElement;
				editor.current?.reveal(top.current.offset);
				if (held instanceof HTMLElement && held.matches("input, textarea")) held.focus();
			}
			if (!drawn) return;
			if (editorOn) newest.current.followTop();
			else if (waiting.current === "drawn" && newest.current.followTop()) waiting.current = null;
			newest.current.readDrawn();
		});
		return () => cancelAnimationFrame(frame);
	}, [drawn, shownText, outline, editorOn, loaded, path]);
	useViewCycle(() => {
		if (!maySave() || !document || clash) return;
		showMode(mode === "read" ? "edit" : mode === "edit" && !phone ? "split" : "read");
	});

	const slash = path?.lastIndexOf("/") ?? -1;
	const name = path?.slice(slash + 1).replace(/\.md$/i, "") ?? "";
	const front = shownText === null ? null : readFrontmatter(shownText);

	let body: ReactNode = null;
	if (path === null) body = <EmptyState size="sm" title={words.noMatch} />;
	else if (clash)
		body = (
			<div className="p-3">
				<MergeEditor
					busy={saving}
					onResolve={merged => void useHomeRepoStore.getState().resolveClash(merged)}
					parts={clash.parts}
					path={clash.path}
				/>
			</div>
		);
	else if (text === null || !document)
		body = failure ? (
			<div className="p-3">
				<InlineNotice
					action={
						<Button
							onClick={() =>
								void useHomeRepoStore
									.getState()
									.refresh()
									.then(() => useHomeRepoStore.getState().open(path))
							}
							size="sm"
						>
							{words.retry}
						</Button>
					}
					live
					title={
						homeError(failure) === "invalid_path" ? words.notFound : errorText(words, failure, words.readFailed)
					}
					tone="danger"
				/>
			</div>
		) : (
			<div className="mx-auto w-full max-w-[46rem] p-4">
				<Rows count={8} />
			</div>
		);
	else if (drawn)
		body = (
			<article className="mx-auto w-full max-w-[46rem] px-4 py-3 text-sc-md" data-home-document={path}>
				{front && (front.fields.length > 0 || front.invalid) && (
					<Properties
						fields={front.fields}
						index={index}
						invalid={front.invalid || document.indexError !== undefined}
						onTag={onTag}
						path={path}
					/>
				)}
				<HomeMarkdown
					links={{
						source: path,
						edges,
						index,
						open: useHomeRepoStore.getState().open,
						missing: maySave() ? onMissing : undefined,
					}}
					text={shownText ?? text}
				/>
			</article>
		);

	return (
		<div className="flex min-h-0 min-w-0 flex-1 flex-col" data-home-pane>
			<div className="flex h-9 shrink-0 items-center gap-0.5 border-b border-(--sc-line) px-1.5">
				{leading}
				{(!phone || canBack) && (
					<IconButton
						disabled={!canBack}
						icon={<ArrowLeft />}
						label={words.back}
						onClick={() => useHomeRepoStore.getState().step("back")}
						size="sm"
					/>
				)}
				{!phone && (
					<IconButton
						disabled={!canForward}
						icon={<ArrowRight />}
						label={words.forward}
						onClick={() => useHomeRepoStore.getState().step("forward")}
						size="sm"
					/>
				)}
				<h2 className="flex min-w-0 flex-1 items-baseline px-1 text-sc-sm" title={path ?? undefined}>
					{slash > 0 && !phone && (
						<span className="min-w-0 shrink-[4] truncate text-(--sc-text-muted)">{path?.slice(0, slash)}/</span>
					)}
					<span className="min-w-0 truncate font-medium">{name}</span>
				</h2>
				{draft && (
					<span className="shrink-0 px-1 text-sc-xs text-(--sc-text-muted)" data-home-draft>
						{saving ? words.saving : words.unsaved}
					</span>
				)}
				{path && (
					<>
						<IconButton
							className="omp-home-favourite"
							icon={<Star />}
							label={favourite ? words.removeFavourite : words.addFavourite}
							onClick={() => useHomeRepoStore.getState().toggleFavourite(path)}
							pressed={favourite}
							size="sm"
						/>
						{maySave() &&
							(phone ? (
								<IconButton
									data-home-mode={editing ? "read" : "edit"}
									disabled={!document}
									icon={editing ? <BookOpen /> : <PencilLine />}
									label={editing ? words.read : words.edit}
									onClick={() => showMode(editing ? "read" : "edit")}
									size="sm"
								/>
							) : (
								<SegmentedChoice<Mode>
									aria-label={words.mode}
									className="omp-home-modes"
									disabled={!document}
									fit="content"
									onChange={showMode}
									optionAttr="data-home-mode"
									options={MODES.map(value => ({ value, label: words[value] }))}
									value={mode}
								/>
							))}
						<MenuButton
							align="end"
							icon={<Ellipsis />}
							items={[
								...(draft
									? [
											{
												id: "save",
												label: words.save,
												shortcut: "⌘S",
												onSelect: () => void useHomeRepoStore.getState().save(path),
											},
											{
												id: "discard",
												label: words.discard,
												danger: true,
												onSelect: () => useHomeRepoStore.getState().discard(path),
											},
										]
									: []),
								{ id: "graph", label: words.localGraph, onSelect: onGraph },
								{
									id: "copy",
									label: words.copyLink,
									onSelect: () => void copyText(`[[${linkText(path, index)}]]`),
								},
								...(maySave() ? [{ id: "rename", label: words.rename, onSelect: () => onRename(path) }] : []),
							]}
							label={words.menu}
							size="sm"
							variant="ghost"
						/>
					</>
				)}
				{trailing}
			</div>
			{saveFailure && (
				<InlineNotice
					action={
						repositoryConflict && homeError(saveFailure.error) === "revision_conflict" ? (
							<Button onClick={() => useHomeRepoStore.getState().show("inbox", "conflicts")} size="sm">
								{words.conflicts}
							</Button>
						) : (
							<Button onClick={() => void useHomeRepoStore.getState().save(saveFailure.path)} size="sm">
								{words.retry}
							</Button>
						)
					}
					className="shrink-0 border-b border-(--sc-line) px-3"
					live
					title={errorText(words, saveFailure.error, fill(words.saveFailed, { name }))}
					tone="danger"
				/>
			)}
			<div className="omp-home-body" data-home-body={editorOn ? mode : "read"}>
				{editorOn && path !== null && text !== null && (
					<div className="min-h-0 min-w-0">
						<WikiEditor
							handle={editor}
							index={index}
							key={path}
							label={fill(words.editorLabel, { name })}
							lineBreak={document.markdown.includes("\r\n") ? "\r\n" : "\n"}
							nodes={useHomeRepoStore.getState().nodes}
							onChange={next => {
								typed.current = next;
								useHomeRepoStore.getState().edit(path, next);
							}}
							onLoaded={() => {
								typed.current ??= text;
								setLoaded(path);
							}}
							onMoved={moved}
							onSave={() => void useHomeRepoStore.getState().save(path)}
							onTop={readEditor}
							path={path}
							value={text}
						/>
					</div>
				)}
				{body !== null && (
					<div
						className="min-h-0 min-w-0 overflow-y-auto"
						data-home-drawn
						onKeyDown={moved}
						onPointerDown={moved}
						onScroll={onScroll}
						onTouchMove={moved}
						onWheel={moved}
						ref={scroller}
					>
						{body}
					</div>
				)}
			</div>
		</div>
	);
}

/** The YAML block as chips. A tag filters the list; a replacement opens the other document. */
function Properties({
	fields,
	invalid,
	path,
	index,
	onTag,
}: {
	fields: FrontmatterField[];
	invalid: boolean;
	path: string;
	index: ReadonlyMap<string, string | null>;
	onTag: (tag: string) => void;
}) {
	const words = useHomeWords();
	return (
		<div className="mb-3 flex flex-wrap items-center gap-1 text-sc-xs" data-home-properties>
			{invalid && <Badge variant="warning">{words.unreadableYaml}</Badge>}
			{fields.map(({ key, values }) => {
				if (key === "title") return null;
				if (key === "tags")
					return values.map(tag => (
						<Chip key={`tag:${tag}`} onClick={() => onTag(tag)}>
							#{tag}
						</Chip>
					));
				if (key === "status")
					return (
						<Badge key={key} variant={statusTone(values[0] ?? "")}>
							{values[0]}
						</Badge>
					);
				const relation = key === "supersedes" || key === "superseded_by";
				return (
					<span
						className="inline-flex min-w-0 items-baseline gap-1 rounded-(--sc-radius-sm) border border-(--sc-line) px-1.5 py-0.5"
						key={key}
					>
						<span className="text-(--sc-text-muted)">{key}</span>
						{values.map(value => {
							const target = relation ? resolveLink(path, value, false, index).path : null;
							return target ? (
								<LinkButton
									className="text-sc-xs underline"
									key={value}
									onClick={() => useHomeRepoStore.getState().open(target)}
								>
									{value}
								</LinkButton>
							) : (
								<span className="min-w-0 truncate" key={value}>
									{value}
								</span>
							);
						})}
					</span>
				);
			})}
		</div>
	);
}
