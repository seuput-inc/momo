import { AnsiText, hasAnsi } from "../../../lib/ansi";
import { cx } from "../../../lib/format";
import { PREVIEW_SCROLL_SM } from "../../../lib/preview";

/**
 * The bounded text frame tool renderers show their raw output or error in, Orca's tool output well
 * (`NativeChatToolOutput.tsx`, MIT, see THIRD_PARTY_NOTICES.txt): a framed code surface, the error's words in the
 * danger colour, ANSI colours kept when the text carries them.
 */
export function ToolTextPreview({
	text,
	isError = false,
	scrollClass = PREVIEW_SCROLL_SM,
}: {
	text: string;
	isError?: boolean;
	/** Height ceiling + overflow, a `lib/preview.ts` tier unless the card needs its own. */
	scrollClass?: string;
}) {
	return (
		<pre
			className={cx(
				"whitespace-pre-wrap break-words rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-elevated) p-2 font-mono text-sc-xs leading-[1.45]",
				scrollClass,
				isError ? "text-(--sc-danger)" : "text-(--sc-text)",
			)}
		>
			{hasAnsi(text) ? <AnsiText text={text} /> : text}
		</pre>
	);
}
