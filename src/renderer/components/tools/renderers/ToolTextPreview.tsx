import type { ComponentPropsWithRef } from "react";
import { AnsiText, hasAnsi } from "../../../lib/ansi";
import { cx } from "../../../lib/format";
import { PREVIEW_SCROLL_SM } from "../../../lib/preview";

/** Single elevated-surface fill token shared by tool output wells and mono panels. */
const ELEVATED_SURFACE = "bg-(--sc-surface-elevated)";

/**
 * The bounded text frame tool renderers show their raw output or error in, Orca's tool output well
 * (`NativeChatToolOutput.tsx`, MIT, see THIRD_PARTY_NOTICES.txt): a framed code surface, the error's words in the
 * danger colour, ANSI colours kept when the text carries them.
 */
export function ToolTextPreview({
	text,
	isError = false,
	scrollClass = PREVIEW_SCROLL_SM,
	className,
}: {
	text: string;
	isError?: boolean;
	/** Height ceiling + overflow, a `lib/preview.ts` tier unless the card needs its own. */
	scrollClass?: string;
	className?: string;
}) {
	return (
		<pre
			className={cx(
				"whitespace-pre-wrap break-words rounded-(--sc-radius-lg) border border-(--sc-line) p-2 font-mono text-sc-xs leading-[1.45]",
				ELEVATED_SURFACE,
				scrollClass,
				isError ? "text-(--sc-danger)" : "text-(--sc-text)",
				className,
			)}
		>
			{hasAnsi(text) ? <AnsiText text={text} /> : text}
		</pre>
	);
}

/** Elevated mono/list container shared across structured tool renderers. */
export function ToolSurface({ className, ...rest }: ComponentPropsWithRef<"div">) {
	return <div className={cx("rounded px-2 py-1 font-mono text-omp-sm", ELEVATED_SURFACE, className)} {...rest} />;
}

/** Compact elevated pre block (e.g. report/fallback/log text without the outer border). */
export function ToolPreBox({ text, className, ansi = false }: { text: string; className?: string; ansi?: boolean }) {
	return (
		<pre
			className={cx(
				"whitespace-pre-wrap rounded px-2 py-1.5 font-mono text-omp-sm leading-[1.45] text-(--sc-tool-output)",
				ELEVATED_SURFACE,
				className,
			)}
		>
			{ansi && hasAnsi(text) ? <AnsiText text={text} /> : text}
		</pre>
	);
}
