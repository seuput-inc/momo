/**
 * A collapsed monospace body for the raw text behind a failure, adapted from Orca's `NativeChatDetailsDisclosure`
 * (`messages/diagnostics/NativeChatProviderDetails.tsx`, MIT, see THIRD_PARTY_NOTICES.txt): a native `<details>` whose
 * summary is a quiet mono line led by a turning `›`, opening to a bounded, scrollable block. Momo's change: an optional
 * trailing control beside the body (the copy button).
 */
import type { ReactNode } from "react";
import { cx } from "../../../lib/format";

export function DetailsDisclosure({
	summary,
	lead,
	trail,
	aside,
	className,
	children,
}: {
	summary: string;
	lead?: ReactNode;
	trail?: ReactNode;
	/** Beside the body, e.g. a copy button. */
	aside?: ReactNode;
	className?: string;
	children: ReactNode;
}) {
	return (
		<details className={cx("group/details text-sc-xs text-(--sc-text-subtle)", className)} data-details-disclosure="">
			<summary className="flex w-fit max-w-full cursor-pointer list-none items-center gap-2 rounded-(--sc-radius-md) px-2 py-1 font-mono hover:bg-(--sc-hover) focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-(--sc-focus-ring) [&::-webkit-details-marker]:hidden">
				<span
					aria-hidden
					className="transition-transform group-open/details:rotate-90 motion-reduce:transition-none"
				>
					›
				</span>
				{lead}
				<span className="min-w-0 truncate">{summary}</span>
				{trail}
			</summary>
			<div className="mt-1 flex items-start gap-1">
				<pre className="max-h-64 min-w-0 flex-1 overflow-auto rounded-(--sc-radius-md) border border-(--sc-border-subtle) bg-(--sc-surface-2) p-2 font-mono text-sc-xs break-words whitespace-pre-wrap text-(--sc-text) select-text">
					{children}
				</pre>
				{aside}
			</div>
		</details>
	);
}
