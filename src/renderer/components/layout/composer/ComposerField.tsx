/**
 * The composer's text field and what is drawn on it: the inline ghost continuation, the dictation overlay and the
 * Tab/→ hint of a suggestion shown as the placeholder; below it, the one-line hint row (Esc again, the command's
 * argument hint, or why suggestions are unavailable). Typing writes the draft store; the composer's own writes
 * (use-composer-field.ts `placeDraft`) are only mirrored.
 */
import type { ClipboardEvent, KeyboardEvent, RefObject } from "react";
import { useId, useLayoutEffect } from "react";
import type { InlineCompletion } from "../../../hooks/use-inline-completion";
import type { NextPromptView } from "../../../hooks/use-next-prompt";
import { tryEmojiInlineReplace } from "../../../lib/emoji";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useInputHistoryStore } from "../../../stores/input-history";
import { Kbd } from "../../common";
import { FIELD_SIZING_SUPPORTED } from "./field-height";
import { NextPromptSend } from "./NextPromptChips";

/** Past this many characters the field sets its text in the system face (see components.css `data-long`). */
const LONG_DRAFT_CHARS = 8000;

export function ComposerField({
	textareaRef,
	ownEdit,
	text,
	setText,
	placeDraft,
	emojiAutocomplete,
	listboxId,
	activeOption,
	onFieldClick,
	inline,
	onKeyDown,
	onPaste,
	placeholder,
	suggestionHint,
	onSendSuggestion,
	expanded,
	monospace,
	enterKeyHint,
}: {
	textareaRef: RefObject<HTMLTextAreaElement | null>;
	/** True while the composer writes its own draft into the field. */
	ownEdit: RefObject<boolean>;
	text: string;
	setText: (next: string) => void;
	placeDraft: (next: string, caret: number) => void;
	emojiAutocomplete: boolean;
	/** The completion listbox's id and its highlighted row, while it is open. */
	listboxId: string;
	activeOption: number | undefined;
	/** A click in the field (the caret moved): the completion menu closes. */
	onFieldClick: () => void;
	inline: InlineCompletion;
	onKeyDown: (e: KeyboardEvent<HTMLTextAreaElement>) => void;
	onPaste: (e: ClipboardEvent<HTMLTextAreaElement>) => void;
	placeholder: string;
	/** The placeholder is a suggestion Tab / → take: their hint shows at the field's end. */
	suggestionHint: boolean;
	/** Only an idle composer can send a suggestion directly. */
	onSendSuggestion?: (text: string) => void;
	expanded: boolean;
	/** A `!` / `$` draft: the field types in monospace. */
	monospace: boolean;
	/** The return key's label on a soft keyboard: "enter" where Enter adds a line, undefined where it sends. */
	enterKeyHint?: "enter";
}) {
	const t = useT();
	const suggestionHintId = useId();
	const menuOpen = activeOption !== undefined;
	const sized = FIELD_SIZING_SUPPORTED && !expanded;
	// The field is uncontrolled: React 19 re-syncs a controlled textarea's `defaultValue` (its text node) on every
	// keystroke, which cut the browser's undo into one character per Cmd/Ctrl+Z (DI-1). The draft store is the
	// source of truth; the field takes the draft only when it differs (a tab switch, a restored or sent draft).
	// Typing and the composer's own native edits (placeDraft) already left the field equal to the draft.
	useLayoutEffect(() => {
		const el = textareaRef.current;
		if (el && el.value !== text) el.value = text;
	}, [text, textareaRef]);
	return (
		<div
			data-composer-field-row
			className={cx("relative px-3 pt-2.5 pb-1", expanded && "flex min-h-0 flex-1 flex-col")}
		>
			<textarea
				ref={textareaRef}
				data-composer-input
				aria-activedescendant={menuOpen ? `${listboxId}-${activeOption}` : undefined}
				aria-autocomplete={menuOpen ? "list" : undefined}
				aria-controls={menuOpen ? listboxId : undefined}
				aria-describedby={suggestionHint ? suggestionHintId : undefined}
				aria-label={t("input.ariaLabel")}
				autoCapitalize={monospace ? "off" : "sentences"}
				autoCorrect={monospace ? "off" : "on"}
				spellCheck={!monospace}
				enterKeyHint={enterKeyHint}
				role={menuOpen ? "combobox" : undefined}
				aria-expanded={menuOpen ? true : undefined}
				aria-haspopup={menuOpen ? "listbox" : undefined}
				onChange={event => {
					const value = event.target.value;
					// The composer's own write (placeDraft): only mirror it.
					if (ownEdit.current) {
						setText(value);
						return;
					}
					useInputHistoryStore.getState().resetNav();
					setText(value);
					// TUI parity (custom-editor.ts:1001-1007): the moment typing makes the buffer
					// exactly the queue prefix, a newline starts the list body. Only typing does:
					// Backspace or an undo back to `->` must leave it, or the prefix never goes.
					const inputType = (event.nativeEvent as InputEvent | undefined)?.inputType ?? "";
					if (
						(value === "->" || value === "=>") &&
						value.length > text.length &&
						!inputType.startsWith("history")
					) {
						// After this input event: the newline is the composer's own edit, its own undo step.
						queueMicrotask(() => {
							if (textareaRef.current?.value === value) placeDraft(`${value}\n`, value.length + 1);
						});
						return;
					}
					// Emoji inline replace (TUI parity): `:name:` fires on the closing
					// colon, emoticons fire on a trailing space/tab/newline.
					if (emojiAutocomplete) {
						const caret = event.target.selectionStart ?? value.length;
						const before = value.slice(0, caret);
						void tryEmojiInlineReplace(before).then(hit => {
							if (!hit) return;
							const el = textareaRef.current;
							if (!el) return;
							// Stale-check: the user typed on meanwhile.
							const currentBefore = el.value.slice(0, el.selectionStart ?? el.value.length);
							if (currentBefore !== before) return;
							const nextText =
								before.slice(0, before.length - hit.replaceLen) + hit.insert + el.value.slice(before.length);
							placeDraft(nextText, before.length - hit.replaceLen + hit.insert.length);
						});
					}
				}}
				onKeyDown={onKeyDown}
				onClick={() => {
					onFieldClick();
					inline.syncCaret();
				}}
				onFocus={inline.onFocus}
				onBlur={inline.onBlur}
				onCompositionStart={inline.onCompositionStart}
				onCompositionEnd={inline.onCompositionEnd}
				onKeyUp={inline.syncCaret}
				onSelect={inline.syncCaret}
				onPaste={onPaste}
				rows={expanded ? undefined : 2}
				data-sizing={sized ? "content" : undefined}
				data-long={text.length > LONG_DRAFT_CHARS || undefined}
				placeholder={placeholder}
				className={cx(
					"omp-composer-input w-full resize-none bg-transparent text-sc-lg break-keep text-(--sc-text) outline-none placeholder:text-(--sc-text-subtle) focus-visible:outline-none",
					expanded ? "min-h-0 flex-1" : sized ? "min-h-6" : "max-h-[40vh] min-h-6",
					monospace && "font-mono",
					suggestionHint && (onSendSuggestion ? "pr-32" : "pr-24"),
				)}
			/>
			{inline.ghost !== null && (
				<div aria-hidden className="omp-inline-ghost text-sc-lg break-keep" data-inline-ghost>
					<span>{text}</span>
					<span className="omp-inline-ghost-text">{inline.ghost}</span>
					<Kbd shortcut="Tab" />
				</div>
			)}
			{suggestionHint && (
				<div className="pointer-events-none absolute top-2.5 right-3 flex h-6 items-center gap-1.5">
					<span className="flex items-center gap-1.5 text-sc-xs text-(--sc-text-subtle)" id={suggestionHintId}>
						<Kbd shortcut="Tab" />
						<Kbd shortcut="→" />
						{t("input.suggestion.accept")}
					</span>
					{onSendSuggestion && <NextPromptSend text={placeholder} onSend={onSendSuggestion} />}
				</div>
			)}
		</div>
	);
}

const HINT_CLASS = "truncate px-3 pb-1 text-sc-xs text-(--sc-text-muted)";

/**
 * The one-line hint under the field, first match wins: "Esc again to clear", "Esc again to stop the turn" (the first Esc of
 * a stop with a draft), the command's argument hint, why suggestions are off (never the self-retrying offline pause).
 */
export function ComposerFieldHint({
	escHint,
	stopArmed,
	argHint,
	unavailable,
}: {
	escHint: boolean;
	/** The first Esc of "Esc again to stop" waits for its second (`composer.stopArmedAt`). */
	stopArmed: boolean;
	/** Shown only while no completion menu is open (empty: none). */
	argHint: string;
	/** Prompt suggestions are on but cannot run (only while the session is ready). */
	unavailable: NextPromptView["unavailable"];
}) {
	const t = useT();
	if (escHint)
		return (
			<div className={HINT_CLASS} data-esc-hint role="status">
				{t("input.escAgainToClear")}
			</div>
		);
	if (stopArmed)
		return (
			<div className={HINT_CLASS} data-stop-hint role="status">
				{t("input.escAgainToStop")}
			</div>
		);
	if (argHint) return <div className={cx(HINT_CLASS, "font-mono")}>{argHint}</div>;
	// A transient "offline" pause retries on its own backoff, so it stays silent.
	if (!unavailable || unavailable.reason === "offline") return null;
	return (
		<div className={HINT_CLASS} data-next-prompt-unavailable role="status" title={unavailable.detail}>
			{t(`input.suggestion.unavailable.${unavailable.reason}`)}
		</div>
	);
}
