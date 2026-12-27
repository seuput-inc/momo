/**
 * The home repo's Markdown editor: the shared TextEditor with suggestions for pages after `[[`, their headings after
 * `[[page#` and the repository's tags after `#`. A key that belongs to an input method never picks one: while Hangul is
 * being composed, Enter and the arrows are the input method's.
 */
import type { EditorView } from "@codemirror/view";
import { FileText, Hash } from "lucide-react";
import { type RefObject, useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { HomeNode } from "../../../shared/home-repo";
import { isImeKeyEvent } from "../../lib/ime";
import { useHomeWords } from "../../locales/home-repo";
import { OptionRow, PopoverSurface } from "../common";
import { TextEditor, type TextEditorHandle } from "../common/TextEditor";
import { tagCounts } from "./document-filter";
import { rankDocuments } from "./home-tree";
import { draftOutline, slug } from "./outline";
import { type TagQuery, tagQueryAt } from "./tag-query";
import { useHomeRead, useHomeRevision } from "./use-home-read";
import { linkText, normalized, resolveLink, type WikiQuery, wikiQueryAt } from "./wiki-links";

const SUGGESTIONS = 8;

type Suggesting = (WikiQuery | TagQuery) & {
	/** Where the caret was when this was asked. */
	to: number;
	left: number;
	top: number;
	bottom: number;
};

interface Suggestion {
	id: string;
	label: string;
	detail?: string;
	/** What goes between `[[` and `]]`, or a whole tag. */
	insert: string;
	/** A tag; the others are pages, and headings with their level. */
	tag?: true;
	level?: number;
}

function suggestingAt(view: EditorView): Suggesting | null {
	const { from, empty } = view.state.selection.main;
	if (!empty || !view.hasFocus) return null;
	const text = view.state.doc.toString();
	const query = wikiQueryAt(text, from) ?? tagQueryAt(text, from);
	const at = query && view.coordsAtPos(query.from);
	return at ? { ...query, to: from, left: at.left, top: at.top, bottom: at.bottom } : null;
}

export function WikiEditor({
	value,
	path,
	label,
	nodes,
	index,
	handle,
	lineBreak,
	onChange,
	onSave,
	onLoaded,
	onTop,
	onMoved,
}: {
	value: string;
	path: string;
	label: string;
	nodes: readonly HomeNode[];
	index: ReadonlyMap<string, string | null>;
	handle: RefObject<TextEditorHandle | null>;
	lineBreak: "\n" | "\r\n";
	onChange: (text: string) => void;
	onSave: () => void;
	/** The editor is on screen and `handle` answers. */
	onLoaded: () => void;
	/** The offset of the first line on screen, as the text is reported, and whether the last line is on screen. */
	onTop?: (offset: number, end: boolean) => void;
	/** The person scrolled, clicked or typed. */
	onMoved?: () => void;
}) {
	const words = useHomeWords();
	const listId = useId();
	const revision = useHomeRevision();
	const viewRef = useRef<EditorView | null>(null);
	const [asking, setAsking] = useState<Suggesting | null>(null);
	const [active, setActive] = useState(0);
	const naming = asking && "name" in asking ? asking : null;
	const headingOf = naming?.heading === undefined ? null : resolveLink(path, naming.name.trim(), true, index).path;
	// This document's headings are the ones in the text being typed, not the saved ones.
	const own = headingOf === path;
	const outline = useHomeRead(headingOf && !own ? { op: "outline" as const, path: headingOf } : null, revision);
	const headings = useMemo(
		() =>
			own
				? draftOutline(value).map(({ heading, level, offset }) => ({ heading, level, at: offset }))
				: outline.data?.outline.map(({ heading, level, startByte }) => ({ heading, level, at: startByte })),
		[own, value, outline.data],
	);
	const options = useMemo<Suggestion[]>(() => {
		if (!asking) return [];
		if ("tag" in asking) {
			const typed = normalized(asking.tag);
			const found = tagCounts(nodes)
				.filter(({ tag }) => !/[\s,[\]]/.test(tag) && normalized(tag).includes(typed))
				.sort((a, b) => Number(normalized(b.tag).startsWith(typed)) - Number(normalized(a.tag).startsWith(typed)))
				.slice(0, SUGGESTIONS);
			// Nothing is left to complete: Enter is a new line again.
			if (found.length === 1 && normalized(found[0]?.tag ?? "") === typed) return [];
			return found.map(({ tag, count }) => ({
				id: tag,
				label: tag,
				detail: String(count),
				insert: asking.plain ? tag : `#${tag}`,
				tag: true,
			}));
		}
		if (asking.heading === undefined)
			return rankDocuments(nodes, asking.name, SUGGESTIONS).map(node => ({
				id: node.path,
				label: node.title,
				detail: node.path,
				insert: linkText(node.path, index),
			}));
		const typed = normalized(asking.heading);
		return (headings ?? [])
			.filter(({ heading }) => normalized(heading).includes(typed))
			.slice(0, SUGGESTIONS)
			.map(({ heading, level, at }) => ({
				id: String(at),
				label: heading,
				level,
				// A bracket or a bar would end the link: the heading's other name has none.
				insert: `${asking.name}#${/[[\]|]/.test(heading) ? slug(heading) : heading}`,
			}));
	}, [asking, nodes, index, headings]);
	const open = asking !== null && options.length > 0;
	const chosen = Math.min(active, options.length - 1);

	const pick = (option: Suggestion | undefined) => {
		const view = viewRef.current;
		const now = view && suggestingAt(view);
		if (!view || !now || !option) return;
		const closed = option.tag || view.state.doc.sliceString(now.to, now.to + 2) === "]]";
		view.dispatch({
			changes: { from: now.from, to: now.to, insert: closed ? option.insert : `${option.insert}]]` },
			selection: { anchor: now.from + option.insert.length + (option.tag ? 0 : 2) },
			userEvent: "input.complete",
		});
		setAsking(null);
	};

	// The editor keeps the first `extend` it was given; its handlers read the newest state here.
	const keys = useRef<(event: KeyboardEvent, view: EditorView) => boolean>(() => false);
	keys.current = (event, view) => {
		if (!open || view.composing || isImeKeyEvent(event)) return false;
		if (event.key === "ArrowDown" || event.key === "ArrowUp") {
			setActive((chosen + (event.key === "ArrowDown" ? 1 : options.length - 1)) % options.length);
			return true;
		}
		if ((event.key === "Enter" || event.key === "Tab") && !event.shiftKey && !event.metaKey && !event.ctrlKey) {
			pick(options[chosen]);
			return true;
		}
		if (event.key !== "Escape") return false;
		setAsking(null);
		return true;
	};
	const heard = useRef({ onLoaded, onTop, onMoved });
	heard.current = { onLoaded, onTop, onMoved };

	useEffect(() => {
		if (open) document.getElementById(`${listId}-${chosen}`)?.scrollIntoView?.({ block: "nearest" });
	}, [open, chosen, listId]);

	const below = asking && asking.bottom + 260 < window.innerHeight;
	return (
		<>
			<TextEditor
				ariaLabel={label}
				autoFocus
				className="omp-home-editor h-full"
				extend={({ views, states }) => [
					states.Prec.highest(
						views.EditorView.domEventHandlers({
							keydown: (event, view) => {
								heard.current.onMoved?.();
								return keys.current(event, view);
							},
							pointerdown: () => {
								heard.current.onMoved?.();
								return false;
							},
							wheel: () => {
								heard.current.onMoved?.();
								return false;
							},
							touchmove: () => {
								heard.current.onMoved?.();
								return false;
							},
							blur: () => {
								setAsking(null);
								return false;
							},
							scroll: () => {
								setAsking(null);
								return false;
							},
						}),
					),
					views.ViewPlugin.define(view => {
						viewRef.current = view;
						// After the editor has set its handle.
						queueMicrotask(() => heard.current.onLoaded());
						let frame = 0;
						const scrolled = () => {
							cancelAnimationFrame(frame);
							frame = requestAnimationFrame(() => {
								const { scrollTop, scrollHeight, clientHeight } = view.scrollDOM;
								// A line half off the top still counts as the first one.
								const { from } = view.lineBlockAtHeight(scrollTop - view.documentPadding.top + 4);
								// CodeMirror counts every line end as one.
								const extra = lineBreak === "\r\n" ? view.state.doc.lineAt(from).number - 1 : 0;
								const end = scrollTop > 0 && scrollTop + clientHeight >= scrollHeight - 1;
								heard.current.onTop?.(scrollTop > 0 ? from + extra : 0, end);
							});
						};
						view.scrollDOM.addEventListener("scroll", scrolled, { passive: true });
						scrolled();
						return {
							destroy: () => {
								cancelAnimationFrame(frame);
								view.scrollDOM.removeEventListener("scroll", scrolled);
								viewRef.current = null;
							},
						};
					}),
					views.EditorView.updateListener.of(update => {
						if (!update.docChanged && !update.selectionSet) return;
						// A caret moved by hand closes the list; typing opens and narrows it.
						if (!update.docChanged) return setAsking(null);
						const { view } = update;
						// The place of the caret is known once this update is drawn.
						requestAnimationFrame(() => {
							if (viewRef.current !== view) return;
							setAsking(suggestingAt(view));
							setActive(0);
						});
					}),
				]}
				handle={handle}
				language="markdown"
				lineBreak={lineBreak}
				onChange={onChange}
				onSave={onSave}
				value={value}
			/>
			{open &&
				createPortal(
					<div
						className="omp-pop-in no-drag fixed z-(--sc-z-popover)"
						data-wiki-suggestions=""
						style={{
							left: Math.max(8, Math.min(asking.left, window.innerWidth - 300)),
							...(below ? { top: asking.bottom + 4 } : { bottom: window.innerHeight - asking.top + 4 }),
						}}
					>
						<PopoverSurface className="w-80 p-1! [--sc-floating-mix:100%]">
							<div aria-label={words.suggestions} id={listId} role="listbox">
								{options.map((option, at) => (
									<OptionRow
										active={at === chosen}
										id={`${listId}-${at}`}
										key={option.id}
										onClick={() => {
											const view = viewRef.current;
											// A syllable still being composed is committed first.
											if (view?.composing) {
												view.contentDOM.blur();
												view.focus();
											}
											pick(option);
										}}
										onMouseMove={() => setActive(at)}
										onPointerDown={event => event.preventDefault()}
										pointerMoves
										selected={at === chosen}
										size="xs"
									>
										{option.level !== undefined ? (
											<span aria-hidden className="w-5 shrink-0 text-sc-2xs text-(--sc-text-muted)">
												H{option.level}
											</span>
										) : option.tag ? (
											<Hash aria-hidden className="size-(--sc-icon-sm) shrink-0" />
										) : (
											<FileText aria-hidden className="size-(--sc-icon-sm) shrink-0" />
										)}
										<span className="min-w-0 flex-1 truncate text-sc-sm">{option.label}</span>
										{option.detail && (
											<span className="max-w-[50%] shrink-0 truncate text-sc-xs text-(--sc-text-muted)">
												{option.detail}
											</span>
										)}
									</OptionRow>
								))}
							</div>
						</PopoverSurface>
					</div>,
					document.body,
				)}
		</>
	);
}
