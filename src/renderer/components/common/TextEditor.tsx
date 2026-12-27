/**
 * A CodeMirror text field: long-form prompts (the agent editor's
 * instructions, Markdown) and the Files viewer's Edit (any text file, with line
 * numbers and ⌘S/Ctrl+S). CodeMirror is imported when the first editor mounts,
 * not at app startup. Uncontrolled after mount: `value` seeds the document and
 * `onChange` reports edits; remount (change `key`) to load another document.
 */

import type * as States from "@codemirror/state";
import type * as Views from "@codemirror/view";
import type { EditorView } from "@codemirror/view";
import { type RefObject, useEffect, useRef, useState } from "react";
import { cx } from "../../lib/format";
import { Spinner } from "./Spinner";

export type TextEditorLanguage = "markdown" | "json" | "text";

/** What a caller may do to the loaded document from outside it. */
export interface TextEditorHandle {
	/**
	 * Replace the whole text as one edit the editor's undo (⌘Z / Ctrl+Z) takes back; only the changed middle moves.
	 * Answers the document as `onChange` reports it (in `lineBreak`).
	 */
	replace(text: string): string;
	/** Puts the caret at a UTF-16 offset in the text as `onChange` reports it, its line at the top of the view, and focuses the text. */
	reveal(offset: number): void;
}

export interface TextEditorProps {
	value: string;
	onChange: (value: string) => void;
	/** Accessible name of the editing surface. */
	ariaLabel: string;
	language: TextEditorLanguage;
	/** Id of the element describing the field (hint or error). */
	describedBy?: string;
	invalid?: boolean;
	/** A gutter with line numbers, and no soft wrap (source files). */
	lineNumbers?: boolean;
	/** ⌘S / Ctrl+S inside the editor. */
	onSave?: () => void;
	/** Focus the text once CodeMirror has loaded. */
	autoFocus?: boolean;
	/** Takes no typing while true (the Files editor's Reload reading the disk). */
	readOnly?: boolean;
	/** The line break `onChange` joins lines with (a CRLF file's edits keep CRLF); LF by default. */
	lineBreak?: "\n" | "\r\n";
	className?: string;
	/** Set while the editor is loaded (a formatter's result goes in through it). */
	handle?: RefObject<TextEditorHandle | null>;
	/** A caller's own extensions, ahead of the editor's keys. Read once, when CodeMirror has loaded. */
	extend?: (modules: { views: typeof Views; states: typeof States }) => States.Extension;
}

export function TextEditor({
	value,
	onChange,
	ariaLabel,
	language,
	describedBy,
	invalid,
	lineNumbers,
	onSave,
	autoFocus,
	readOnly = false,
	lineBreak = "\n",
	className,
	handle,
	extend,
}: TextEditorProps) {
	const hostRef = useRef<HTMLDivElement>(null);
	const initialRef = useRef(value);
	const onChangeRef = useRef(onChange);
	onChangeRef.current = onChange;
	const onSaveRef = useRef(onSave);
	onSaveRef.current = onSave;
	const readOnlyRef = useRef(readOnly);
	readOnlyRef.current = readOnly;
	const lineBreakRef = useRef(lineBreak);
	lineBreakRef.current = lineBreak;
	const extendRef = useRef(extend);
	const [ready, setReady] = useState(false);

	useEffect(() => {
		const host = hostRef.current;
		if (!host) return;
		let view: EditorView | null = null;
		let disposed = false;
		void Promise.all([
			import("@codemirror/view"),
			import("@codemirror/commands"),
			import("@codemirror/state"),
			language === "markdown" ? import("@codemirror/lang-markdown").then(module => module.markdown()) : null,
			language === "json" ? import("@codemirror/lang-json").then(module => module.json()) : null,
		]).then(([views, commands, state, markdown, json]) => {
			if (disposed) return;
			const { EditorView, keymap } = views;
			const { defaultKeymap, history, historyKeymap, indentWithTab } = commands;
			view = new EditorView({
				doc: initialRef.current,
				extensions: [
					extendRef.current?.({ views, states: state }) ?? [],
					history(),
					// Every edit is refused while read-only (the document is set once per mount, never by a transaction).
					state.EditorState.transactionFilter.of(transaction =>
						readOnlyRef.current && transaction.docChanged ? [] : transaction,
					),
					keymap.of([
						{
							key: "Mod-s",
							preventDefault: true,
							run: () => {
								onSaveRef.current?.();
								return onSaveRef.current !== undefined;
							},
						},
						...defaultKeymap,
						...historyKeymap,
						indentWithTab,
					]),
					...(markdown ? [markdown] : []),
					...(json ? [json] : []),
					...(lineNumbers ? [views.lineNumbers(), views.highlightActiveLineGutter()] : [EditorView.lineWrapping]),
					EditorView.contentAttributes.of({
						"aria-label": ariaLabel,
						"aria-multiline": "true",
						...(describedBy ? { "aria-describedby": describedBy } : {}),
					}),
					EditorView.theme({
						"&": {
							backgroundColor: "var(--sc-surface-input)",
							color: "var(--sc-text)",
							fontSize: "var(--sc-font-sm)",
							height: "100%",
						},
						"&.cm-focused": { outline: "none" },
						".cm-scroller": { fontFamily: "var(--sc-font-mono)", lineHeight: "1.55" },
						".cm-content": { padding: "8px 0", caretColor: "var(--sc-accent)" },
						".cm-line": { padding: "0 12px" },
						".cm-cursor": { borderLeftColor: "var(--sc-accent)" },
						".cm-gutters": {
							backgroundColor: "var(--sc-surface-input)",
							color: "var(--sc-text-subtle)",
							borderRight: "1px solid var(--sc-line)",
						},
						".cm-activeLineGutter": { backgroundColor: "transparent", color: "var(--sc-text)" },
						".cm-selectionBackground, &.cm-focused .cm-selectionBackground": {
							backgroundColor: "var(--sc-selection) !important",
						},
					}),
					EditorView.updateListener.of(update => {
						// CodeMirror splits on any break and joins with LF; the text is given back with the document's own.
						if (update.docChanged)
							onChangeRef.current(update.state.doc.sliceString(0, undefined, lineBreakRef.current));
					}),
				],
				parent: host,
			});
			if (autoFocus) view.focus();
			if (handle) {
				const loaded = view;
				handle.current = {
					replace: next => {
						const current = loaded.state.doc.toString();
						const text = next.replace(/\r\n?/g, "\n");
						if (current === text) return loaded.state.doc.sliceString(0, undefined, lineBreakRef.current);
						let from = 0;
						while (from < current.length && from < text.length && current[from] === text[from]) from++;
						let tail = 0;
						while (
							tail < current.length - from &&
							tail < text.length - from &&
							current[current.length - 1 - tail] === text[text.length - 1 - tail]
						)
							tail++;
						loaded.dispatch({
							changes: { from, to: current.length - tail, insert: text.slice(from, text.length - tail) },
							userEvent: "input.format",
						});
						return loaded.state.doc.sliceString(0, undefined, lineBreakRef.current);
					},
					reveal: offset => {
						const lineEnd = lineBreakRef.current;
						const text = loaded.state.doc.sliceString(0, undefined, lineEnd);
						// CodeMirror counts every line end as one.
						const at = text.slice(0, Math.max(0, offset)).split(lineEnd).join("\n").length;
						loaded.dispatch({
							selection: { anchor: at },
							effects: EditorView.scrollIntoView(at, { y: "start" }),
						});
						loaded.focus();
					},
				};
			}
			setReady(true);
		});
		return () => {
			disposed = true;
			if (handle) handle.current = null;
			view?.destroy();
		};
	}, [ariaLabel, describedBy, language, lineNumbers, autoFocus, handle]);

	return (
		<div
			className={cx(
				"relative overflow-hidden rounded-(--sc-radius-md) border bg-(--sc-surface-input) focus-within:border-(--sc-accent) focus-within:shadow-[0_0_0_3px_var(--sc-focus-glow)]",
				invalid ? "border-(--sc-danger)" : "border-(--sc-line-strong)",
				className,
			)}
		>
			<div className="h-full" ref={hostRef} />
			{!ready && (
				<div className="absolute inset-0 flex items-center justify-center">
					<Spinner size="sm" />
				</div>
			)}
		</div>
	);
}
