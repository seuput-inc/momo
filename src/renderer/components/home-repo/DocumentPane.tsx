/** The open document: one row of controls, its YAML as chips, and the text to read or edit. */
import { ArrowLeft, ArrowRight, BookOpen, Ellipsis, PencilLine, Star } from "lucide-react";
import { type ReactNode, type RefObject, useEffect, useRef, useState } from "react";
import type { HomeEdge } from "../../../shared/home-repo";
import { copyText } from "../../lib/format";
import { fill, useHomeWords } from "../../locales/home-repo";
import { type HomeDocument, homeError, useHomeRepoStore } from "../../stores/home-repo";
import { Badge, Button, Chip, EmptyState, IconButton, InlineNotice, LinkButton, MenuButton } from "../common";
import type { TextEditorHandle } from "../common/TextEditor";
import { type FrontmatterField, readFrontmatter } from "./frontmatter";
import { HomeMarkdown } from "./HomeMarkdown";
import { errorText, maySave } from "./home-actions";
import { MergeEditor } from "./MergeEditor";
import { findHeading, headingElement, type OutlineItem } from "./outline";
import { Rows } from "./Rows";
import { WikiEditor } from "./WikiEditor";
import { linkText, resolveLink } from "./wiki-links";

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

	showHeading.current = item => {
		const target = outline[item];
		if (!target) return;
		if (editorOn) editor.current?.reveal(target.offset);
		else if (scroller.current) {
			const element = headingElement(scroller.current, outline, item);
			element?.scrollIntoView?.({ block: "start" });
			element?.setAttribute("tabindex", "-1");
			element?.focus({ preventScroll: true });
		}
	};
	// biome-ignore lint/correctness/useExhaustiveDependencies: another document starts at its top.
	useEffect(() => {
		if (scroller.current) scroller.current.scrollTop = 0;
	}, [path]);
	// A link to a heading waits for its document's outline, then for the text to be drawn.
	useEffect(() => {
		if (heading === null || outline.length === 0 || (editorOn && loaded !== path)) return;
		const item = findHeading(outline, heading);
		const frame = requestAnimationFrame(() => {
			if (item >= 0) showHeading.current(item);
			useHomeRepoStore.getState().headingShown();
		});
		return () => cancelAnimationFrame(frame);
	}, [heading, outline, editorOn, loaded, path, showHeading]);

	const slash = path?.lastIndexOf("/") ?? -1;
	const name = path?.slice(slash + 1).replace(/\.md$/i, "") ?? "";
	const front = text === null ? null : readFrontmatter(text);

	let body: ReactNode;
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
	else if (editing)
		body = (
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
				onSave={() => void useHomeRepoStore.getState().save(path)}
				path={path}
				value={text}
			/>
		);
	else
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
					text={text}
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
						{maySave() && (
							<IconButton
								data-home-edit
								disabled={!document}
								icon={editing ? <BookOpen /> : <PencilLine />}
								label={editing ? words.read : words.edit}
								onClick={() => useHomeRepoStore.getState().setEditing(!editing)}
								size="sm"
							/>
						)}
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
			<div className="min-h-0 flex-1 overflow-y-auto" ref={scroller}>
				{body}
			</div>
		</div>
	);
}

const TONE: Record<string, "success" | "warning" | "muted"> = {
	active: "success",
	draft: "warning",
	superseded: "warning",
	archived: "muted",
};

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
						<Badge key={key} variant={TONE[values[0]?.toLowerCase() ?? ""] ?? "muted"}>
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
