/**
 * A collapsed monospace body for the raw text behind a failure, adapted from Orca's `NativeChatDetailsDisclosure`
 * (`messages/diagnostics/NativeChatProviderDetails.tsx`, MIT, see THIRD_PARTY_NOTICES.txt): a native `<details>` whose
 * summary is a quiet mono line led by a turning `›`, opening to a bounded, scrollable block. Momo's change: an optional
 * corner control overlaid at the top-right of the body (the copy button), so the raw text keeps the card's full width.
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
	/** Overlaid at the top-right of the body block, e.g. a copy button. */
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
			<div className="omp-details-body mt-1" data-details-body="">
				<pre
					className={cx(
						"omp-details-pre max-h-64 min-w-0 w-full overflow-auto rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-elevated) p-2 font-mono text-sc-xs break-words whitespace-pre-wrap text-(--sc-text) select-text",
						Boolean(aside) && "omp-details-pre--with-aside",
					)}
				>
					{children}
				</pre>
				{aside ? (
					<div className="omp-details-aside" data-details-aside="">
						{aside}
					</div>
				) : null}
			</div>
		</details>
	);
}
