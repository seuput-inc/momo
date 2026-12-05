/**
 * The Files editor's Rich view of a Markdown file (#77 unit 11, F04; its own chunk, loaded when a Markdown file is
 * edited). It edits `FileEditor`'s one document: every change goes out through `onChange` as the whole new source,
 * which `rich-markdown.ts` builds by replacing only the edited run. Opening the view, or leaving it without typing,
 * changes nothing.
 *
 * Each run is a `contentEditable` field whose children this file builds itself (never from HTML); React renders only
 * the empty host. Pasted and dropped content goes in as plain text, so nothing a clipboard holds (an `<img onerror>`,
 * a link) reaches the page. Links are text with their destination as a tooltip; nothing here navigates.
 */
import { Bold, Code, Italic, Strikethrough } from "lucide-react";
import {
	type ClipboardEvent,
	type DragEvent,
	type KeyboardEvent,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
} from "react";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { Checkbox, IconButton } from "../../common";
import {
	type Block,
	type Item,
	type Run,
	readDocument,
	renderRun,
	replaceRun,
	serializeRun,
	toggleTask,
} from "./rich-markdown";

/** How long typing waits before the source follows it (the field itself shows every key at once). */
const FOLLOW_MS = 150;

interface Edits {
	/** A run's new source text. */
	edit: (path: string, text: string) => void;
	toggle: (itemKey: string) => void;
	save?: () => void;
	readOnlyLabel: string;
}

/** `document.execCommand` is the only way to change a field's text that keeps its own undo history. */
function command(name: string, value?: string): void {
	// biome-ignore lint/suspicious/noExplicitAny: execCommand is deprecated in the DOM types but supported by every engine Momo runs in.
	(document as any).execCommand(name, false, value);
}

function RunField({ run, edits, className }: { run: Run; edits: Edits; className?: string }) {
	const ref = useRef<HTMLDivElement>(null);
	/** The text this field last sent; the same text coming back as `run.source` is its own echo, not a new document. */
	const sent = useRef<string | null>(null);
	const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
	const runRef = useRef(run);
	runRef.current = run;
	const editsRef = useRef(edits);
	editsRef.current = edits;

	const flush = () => {
		if (timer.current) clearTimeout(timer.current);
		timer.current = null;
		const host = ref.current;
		if (!host || !runRef.current.editable) return;
		const text = serializeRun(host, runRef.current);
		if (text === runRef.current.source && sent.current === null) return;
		if (text === sent.current) return;
		sent.current = text;
		editsRef.current.edit(runRef.current.path, text);
	};
	const flushRef = useRef(flush);
	flushRef.current = flush;

	/** The source the field's children were built from: another field's edit re-reads the document, not this field. */
	const built = useRef<string | null>(null);
	useLayoutEffect(() => {
		const host = ref.current;
		if (!host) return;
		if (sent.current !== null && run.source === sent.current) {
			built.current = run.source;
			return;
		}
		sent.current = null;
		if (built.current === run.source) return;
		renderRun(host, run);
		built.current = run.source;
	}, [run]);

	// A field that goes away (the view switched, the tab closed) sends what was typed last.
	useEffect(() => () => flushRef.current(), []);

	const onInput = () => {
		if (timer.current) clearTimeout(timer.current);
		timer.current = setTimeout(flush, FOLLOW_MS);
	};
	const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
			event.preventDefault();
			flush();
			editsRef.current.save?.();
			return;
		}
		if (event.key !== "Enter" || isImeKeyEvent(event)) return;
		event.preventDefault();
		// A cell's line is `<br>`, a heading's none; a paragraph keeps one line break (a blank line would split it).
		if (run.kind === "heading") return;
		if (run.kind === "cell") command("insertLineBreak");
		else command("insertText", "\n");
	};
	const plain = (text: string) => {
		const clean = run.kind === "heading" ? text.replace(/\s*\r?\n\s*/g, " ") : text.replace(/\r\n?/g, "\n");
		command("insertText", clean);
	};
	const onPaste = (event: ClipboardEvent<HTMLDivElement>) => {
		event.preventDefault();
		plain(event.clipboardData.getData("text/plain"));
	};
	const onDrop = (event: DragEvent<HTMLDivElement>) => {
		event.preventDefault();
		const text = event.dataTransfer.getData("text/plain");
		if (text) plain(text);
	};

	return (
		<div
			aria-label={run.editable ? undefined : edits.readOnlyLabel}
			aria-multiline={run.kind === "code" || run.kind === "text"}
			aria-readonly={!run.editable}
			className={cx(
				"min-w-[1ch] rounded-(--sc-radius-sm) outline-none focus:shadow-[0_0_0_2px_var(--sc-focus-glow)]",
				run.kind === "code" ? "whitespace-pre" : "whitespace-pre-wrap break-words",
				!run.editable && "cursor-default opacity-80",
				className,
			)}
			contentEditable={run.editable ? (run.kind === "code" ? "plaintext-only" : true) : false}
			data-rich-run={run.path}
			onBlur={flush}
			onDrop={onDrop}
			onInput={onInput}
			onKeyDown={onKeyDown}
			onPaste={onPaste}
			ref={ref}
			role="textbox"
			spellCheck={run.kind !== "code"}
			suppressContentEditableWarning
			tabIndex={run.editable ? 0 : -1}
		/>
	);
}

const HEADING = [
	"text-xl font-bold",
	"text-lg font-bold",
	"text-base font-semibold",
	"font-semibold",
	"font-semibold",
	"font-semibold",
];

function Blocks({ blocks, edits }: { blocks: readonly Block[]; edits: Edits }) {
	return (
		<>
			{blocks.map(block => (
				<BlockView block={block} edits={edits} key={block.key} />
			))}
		</>
	);
}

function ItemView({ item, edits }: { item: Item; edits: Edits }) {
	const t = useT();
	return (
		<li className="ml-5 [&::marker]:text-[var(--sc-md-list-bullet)]" data-rich-item={item.key}>
			{item.task ? (
				<div className="flex items-start gap-2">
					<Checkbox
						aria-label={t("richMarkdown.task")}
						checked={item.task.checked}
						className="mt-1"
						onChange={() => edits.toggle(item.key)}
					/>
					<div className="min-w-0 flex-1">
						<Blocks blocks={item.children} edits={edits} />
					</div>
				</div>
			) : (
				<Blocks blocks={item.children} edits={edits} />
			)}
		</li>
	);
}

function BlockView({ block, edits }: { block: Block; edits: Edits }) {
	switch (block.type) {
		case "heading":
			return (
				<div
					className={cx("mt-3 mb-1 text-[var(--sc-md-heading)]", HEADING[block.depth - 1])}
					data-rich-block="heading"
				>
					<RunField edits={edits} run={block.run} />
				</div>
			);
		case "paragraph":
			return (
				<div className="my-1.5" data-rich-block="paragraph">
					<RunField edits={edits} run={block.run} />
				</div>
			);
		case "quote":
			return (
				<blockquote className="my-1.5 border-l-2 border-[var(--sc-md-quote-border)] pl-3 text-[var(--sc-md-quote)]">
					<Blocks blocks={block.children} edits={edits} />
				</blockquote>
			);
		case "list": {
			const items = block.items.map(item => <ItemView edits={edits} item={item} key={item.key} />);
			return block.ordered ? (
				<ol className="my-1.5 list-decimal" start={block.start ?? undefined}>
					{items}
				</ol>
			) : (
				<ul className={cx("my-1.5", block.items.every(item => item.task) ? "list-none" : "list-disc")}>{items}</ul>
			);
		}
		case "code":
			return (
				<div
					className="my-2 overflow-x-auto rounded-(--sc-radius-md) bg-[var(--sc-surface-elevated)] p-2 font-mono text-sc-sm"
					data-rich-block="code"
				>
					{block.lang && <div className="mb-1 text-sc-xs text-(--sc-text-muted)">{block.lang}</div>}
					<RunField edits={edits} run={block.run} />
				</div>
			);
		case "table":
			return (
				<div className="my-2 overflow-x-auto">
					<table className="w-full border-collapse text-sm" data-rich-block="table">
						<tbody>
							{block.rows.map((row, r) => (
								<tr className={r === 0 ? "font-semibold" : undefined} key={row[0]?.path ?? r}>
									{row.map((cell, c) => (
										<td
											className="border border-(--sc-line) px-2 py-1 align-top"
											key={cell.path}
											style={{ textAlign: block.align[c] ?? undefined }}
										>
											<RunField edits={edits} run={cell} />
										</td>
									))}
								</tr>
							))}
						</tbody>
					</table>
				</div>
			);
		case "rule":
			return <hr className="my-4 border-[var(--sc-md-hr)]" />;
		case "raw":
			return (
				<pre
					aria-label={edits.readOnlyLabel}
					className="my-2 overflow-x-auto rounded-(--sc-radius-md) border border-dashed border-(--sc-line) p-2 font-mono text-sc-xs text-(--sc-text-muted) whitespace-pre-wrap"
					data-rich-block="raw"
				>
					{block.text}
				</pre>
			);
	}
}

export default function RichMarkdownEditor({
	value,
	onChange,
	onSave,
	ariaLabel,
}: {
	value: string;
	onChange: (value: string) => void;
	onSave?: () => void;
	ariaLabel: string;
}) {
	const t = useT();
	const doc = useMemo(() => readDocument(value), [value]);
	const valueRef = useRef(value);
	valueRef.current = value;
	const onChangeRef = useRef(onChange);
	onChangeRef.current = onChange;
	const edits = useMemo<Edits>(
		() => ({
			edit: (path, text) => {
				const next = replaceRun(valueRef.current, path, text);
				if (next !== null && next !== valueRef.current) {
					valueRef.current = next;
					onChangeRef.current(next);
				}
			},
			toggle: itemKey => {
				const next = toggleTask(valueRef.current, itemKey);
				if (next !== null) {
					valueRef.current = next;
					onChangeRef.current(next);
				}
			},
			save: onSave,
			readOnlyLabel: t("richMarkdown.sourceOnly"),
		}),
		[onSave, t],
	);
	const toolbar: Array<[string, typeof Bold, string]> = [
		[t("richMarkdown.bold"), Bold, "bold"],
		[t("richMarkdown.italic"), Italic, "italic"],
		[t("richMarkdown.strike"), Strikethrough, "strikeThrough"],
	];
	return (
		<div className="flex h-full min-h-0 flex-col" data-rich-markdown>
			<div aria-label={t("richMarkdown.toolbar")} className="flex shrink-0 items-center gap-0.5 pb-1" role="toolbar">
				{toolbar.map(([label, Icon, name]) => (
					<IconButton
						icon={<Icon />}
						key={name}
						label={label}
						onClick={() => command(name)}
						// Keep the selection in the field the command applies to.
						onMouseDown={event => event.preventDefault()}
						size="sm"
					/>
				))}
				<IconButton
					icon={<Code />}
					label={t("richMarkdown.code")}
					onClick={() => {
						const text = window.getSelection()?.toString() ?? "";
						if (text)
							command("insertHTML", `<code>${text.replace(/[&<>"']/g, ch => `&#${ch.charCodeAt(0)};`)}</code>`);
					}}
					onMouseDown={event => event.preventDefault()}
					size="sm"
				/>
			</div>
			<div
				aria-label={ariaLabel}
				className="min-h-0 flex-1 overflow-auto rounded-(--sc-radius-md) border border-(--sc-line-strong) bg-(--sc-surface-input) px-4 py-2 text-sc-sm leading-(--sc-leading-normal) text-(--sc-text)"
				role="group"
			>
				<Blocks blocks={doc.blocks} edits={edits} />
			</div>
		</div>
	);
}
