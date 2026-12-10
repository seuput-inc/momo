/**
 * omp's own symbol: the block π with the short left leg that oh-my-pi ships as its favicon and paints in its
 * terminal welcome (upstream `site/public/favicon.svg`, MIT). Drawn in the text color at the footprint of a
 * `ProviderMark`, so it sits in a list of CLI marks as one of them. Decorative: the name always sits beside it.
 */

import { cx } from "../../lib/format";
import { defaultMarkSize } from "../settings/providers/ProviderMark";

/** Upstream's path (45 × 42 in a 64 box), framed square on its own center so it fills the slot as the 24-box marks do. */
const OMP_VIEW_BOX = "8.5 11 48 48";
const OMP_PATH = "M10 14h45v9h-9v33h-9V23h-9v22h-9V23h-9z";

export function OmpMark({ className }: { className?: string }) {
	return (
		<span
			aria-hidden
			className={cx(
				"flex shrink-0 items-center justify-center text-(--sc-text-secondary)",
				defaultMarkSize(className),
				className,
			)}
			data-backend-mark="omp"
			data-omp-mark=""
		>
			<svg className="size-4 max-h-full max-w-full" fill="currentColor" viewBox={OMP_VIEW_BOX}>
				<path d={OMP_PATH} />
			</svg>
		</span>
	);
}
