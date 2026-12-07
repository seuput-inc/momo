/**
 * The Files editor's Rich view of a Markdown file (#77 unit 11, F04; its own chunk).
 * Edits `FileEditor`'s single source document in place via `rich-markdown.ts`; pasted/dropped
 * content is inserted as plain text and links never navigate.
 */
import { Bold, Code, Italic, Strikethrough } from "lucide-react";
import { type KeyboardEvent, useEffect, useLayoutEffect, useMemo, useRef } from "react";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { Checkbox, IconButton } from "../../common";
import { useLatest } from "../panel-hooks";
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
	const sent = useRef<string | null>(null);
	const built = useRef<string | null>(null);
	const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
	const runRef = useLatest(run);
	const editsRef = useLatest(edits);

	const flush = () => {
		if (timer.current) clearTimeout(timer.current);
		timer.current = null;
		const host = ref.current;
		if (!host || !runRef.current.editable) return;
		const text = serializeRun(host, runRef.current);
		if ((text === runRef.current.source && sent.current === null) || text === sent.current) return;
		sent.current = text;
		editsRef.current.edit(runRef.current.path, text);
	};
	const flushRef = useLatest(flush);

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
	useEffect(() => () => flushRef.current(), [flushRef]);

	const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
			event.preventDefault();
			flush();
			editsRef.current.save?.();
			return;
		}
		if (event.key !== "Enter" || isImeKeyEvent(event)) return;
		event.preventDefault();
		if (run.kind === "heading") return;
		if (run.kind === "cell") command("insertLineBreak");
		else command("insertText", "\n");
	};
	const insertPlain = (text: string) => {
		if (text)
			command(
				"insertText",
				run.kind === "heading" ? text.replace(/\s*\r?\n\s*/g, " ") : text.replace(/\r\n?/g, "\n"),
			);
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
			onDrop={e => {
				e.preventDefault();
				insertPlain(e.dataTransfer.getData("text/plain"));
			}}
			onInput={() => {
				if (timer.current) clearTimeout(timer.current);
				timer.current = setTimeout(flush, FOLLOW_MS);
			}}
			onKeyDown={onKeyDown}
			onPaste={e => {
				e.preventDefault();
				insertPlain(e.clipboardData.getData("text/plain"));
			}}
			ref={ref}
			role="textbox"
			spellCheck={run.kind !== "code"}
			suppressContentEditableWarning
			tabIndex={run.editable ? 0 : -1}
		/>
	);
}

const HEADING = ["text-xl font-bold", "text-lg font-bold", "text-base font-semibold"];
const renderBlocks = (blocks: readonly Block[], edits: Edits) =>
	blocks.map(block => <BlockView block={block} edits={edits} key={block.key} />);

function ItemView({ item, edits }: { item: Item; edits: Edits }) {
	const t = useT();
	const body = renderBlocks(item.children, edits);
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
					<div className="min-w-0 flex-1">{body}</div>
				</div>
			) : (
				body
			)}
		</li>
	);
}

function BlockView({ block, edits }: { block: Block; edits: Edits }) {
	switch (block.type) {
		case "heading":
		case "paragraph":
			return (
				<div
					className={
						block.type === "heading"
							? cx("mt-3 mb-1 text-[var(--sc-md-heading)]", HEADING[block.depth - 1] ?? "font-semibold")
							: "my-1.5"
					}
					data-rich-block={block.type}
				>
					<RunField edits={edits} run={block.run} />
				</div>
			);
		case "quote":
			return (
				<blockquote className="my-1.5 border-l-2 border-[var(--sc-md-quote-border)] pl-3 text-[var(--sc-md-quote)]">
					{renderBlocks(block.children, edits)}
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

export default function RichMarkdownEditor(p: {
	value: string;
	onChange: (value: string) => void;
	onSave?: () => void;
	ariaLabel: string;
}) {
	const t = useT();
	const doc = useMemo(() => readDocument(p.value), [p.value]);
	const valueRef = useLatest(p.value);
	const onChangeRef = useLatest(p.onChange);
	const edits = useMemo<Edits>(() => {
		const commit = (next: string | null) => {
			if (next !== null && next !== valueRef.current) {
				valueRef.current = next;
				onChangeRef.current(next);
			}
		};
		return {
			edit: (path, text) => commit(replaceRun(valueRef.current, path, text)),
			toggle: itemKey => commit(toggleTask(valueRef.current, itemKey)),
			save: p.onSave,
			readOnlyLabel: t("richMarkdown.sourceOnly"),
		};
	}, [p.onSave, t, valueRef, onChangeRef]);

	const toolbar: Array<[string, typeof Bold, () => void]> = [
		[t("richMarkdown.bold"), Bold, () => command("bold")],
		[t("richMarkdown.italic"), Italic, () => command("italic")],
		[t("richMarkdown.strike"), Strikethrough, () => command("strikeThrough")],
		[
			t("richMarkdown.code"),
			Code,
			() => {
				const text = window.getSelection()?.toString() ?? "";
				if (text) command("insertHTML", `<code>${text.replace(/[&<>"']/g, ch => `&#${ch.charCodeAt(0)};`)}</code>`);
			},
		],
	];

	return (
		<div className="flex h-full min-h-0 flex-col" data-rich-markdown>
			<div aria-label={t("richMarkdown.toolbar")} className="flex shrink-0 items-center gap-0.5 pb-1" role="toolbar">
				{toolbar.map(([label, Icon, run]) => (
					<IconButton
						icon={<Icon />}
						key={label}
						label={label}
						onClick={run}
						// Keep the selection in the field the command applies to.
						onMouseDown={event => event.preventDefault()}
						size="sm"
					/>
				))}
			</div>
			<div
				aria-label={p.ariaLabel}
				className="min-h-0 flex-1 overflow-auto rounded-(--sc-radius-md) border border-(--sc-line-strong) bg-(--sc-surface-input) px-4 py-2 text-sc-sm leading-(--sc-leading-normal) text-(--sc-text)"
				role="group"
			>
				{renderBlocks(doc.blocks, edits)}
			</div>
		</div>
	);
}
