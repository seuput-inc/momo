/**
 * A2uiSurface — lazy-loaded declarative A2UI v1.0 system surface built on Momo's design kit
 * (docs/design/a2ui.md §2). Import `components/common/A2uiSurface` directly (not from the
 * `components/common` barrel, like `QrCode`) so `@a2ui/web_core` and its views stay strictly
 * inside their lazy chunk and never enter the phone's first-screen bundle.
 *
 * Pass a declarative A2UI v1.0 `messages` array to draw display-only UI (panels, cards, bot
 * surfaces, extension views), and add `onAction` to handle Button `action.event` interactions
 * with resolved `context` and optional `dataModel`. While the chunk loads, renders a `Skeleton`
 * (or custom `fallback`), never a spinner.
 */

import { type ReactNode, Suspense } from "react";
import type { A2uiSurfaceBodyProps } from "../../lib/a2ui/A2uiSurfaceBody";
import { lazyChunk } from "../../lib/chunk-load";
import { Skeleton } from "./Skeleton";

export type { A2uiAction } from "../../../../resources/gui-bridge/modes/a2ui-contracts";

export interface A2uiSurfaceProps extends A2uiSurfaceBodyProps {
	/** Placeholder shown while the lazy A2UI engine chunk loads (default: a `Skeleton`). */
	fallback?: ReactNode;
}

const LazyA2uiSurfaceBody = lazyChunk(() =>
	import("../../lib/a2ui/A2uiSurfaceBody").then(module => ({ default: module.A2uiSurfaceBody })),
);

export function A2uiSurface({ fallback, ...props }: A2uiSurfaceProps) {
	return (
		<Suspense fallback={fallback ?? <Skeleton className="h-24 w-full" />}>
			<LazyA2uiSurfaceBody {...props} />
		</Suspense>
	);
}
