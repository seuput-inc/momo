/**
 * A work sheet's first line: the accounts as the sidebar's footer reads them (#242), one line whose tap opens the panel.
 * `children` is what else the sheet's session was charged.
 */
import type { ReactNode } from "react";
import { UsageStrip } from "../../usage/UsageStrip";

export function SheetMeters({ children }: { children?: ReactNode }) {
	return (
		<div className="omp-work-board-meters omp-work-sheet-meters" data-work-sheet-meters="">
			<div className="w-full min-w-0" data-work-sheet-usage="">
				<UsageStrip sidebar />
			</div>
			{children}
		</div>
	);
}
