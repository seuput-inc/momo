import { type RefObject, useLayoutEffect } from "react";

/** Use the system font for long drafts to avoid reshaping the whole field on each key (composer.css). */
export const LONG_DRAFT_CHARS = 8000;

/**
 * Leave native typing and IME edits alone. React 19 copies a controlled textarea's entire value to
 * defaultValue on each key, splitting undo into individual characters. Only an external edit (restore,
 * mention, send) needs to update the field from the store.
 */
export function useDraftValue(field: RefObject<HTMLTextAreaElement | null>, text: string): void {
	useLayoutEffect(() => {
		const el = field.current;
		if (el && el.value !== text) el.value = text;
	}, [field, text]);
}
