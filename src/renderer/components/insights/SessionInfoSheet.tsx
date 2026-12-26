/**
 * Session info: the focused session's own figures and context window (`/session info`, `/context`, the context usage
 * popover's details, the native menu). Insights counts every session, so one session's detail lives here instead of in
 * a scope of that page. Inspect closes this sheet for the context inspector (one sheet at a time) and closing the
 * inspector returns to it.
 */

import { Suspense, useState } from "react";
import { lazyChunk } from "../../lib/chunk-load";
import { useT } from "../../lib/i18n";
import { useUiStore } from "../../stores/ui";
import { Sheet, SkeletonRows } from "../common";

const SessionInsights = lazyChunk(() => import("./SessionInsights"));
const ContextInspector = lazyChunk(() => import("./ContextInspector").then(m => ({ default: m.ContextInspector })));

export function SessionInfoSheet() {
	const t = useT();
	const open = useUiStore(s => s.sessionInfoOpen);
	const close = useUiStore(s => s.closeSessionInfo);
	const [inspecting, setInspecting] = useState(false);
	// The inspector mounts from its first open and then stays, so it can leave with its own exit.
	const [inspected, setInspected] = useState(false);
	return (
		<>
			<Sheet onClose={close} open={open && !inspecting} size="lg" title={t("insights.session.title")}>
				<Suspense fallback={<SkeletonRows label={t("sessionInfo.loading")} widths={[60, 44, 70, 52]} />}>
					<SessionInsights
						onInspect={() => {
							setInspected(true);
							setInspecting(true);
						}}
					/>
				</Suspense>
			</Sheet>
			{inspected && (
				<Suspense fallback={null}>
					<ContextInspector onClose={() => setInspecting(false)} open={open && inspecting} />
				</Suspense>
			)}
		</>
	);
}
