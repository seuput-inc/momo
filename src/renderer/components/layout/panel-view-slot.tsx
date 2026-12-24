/**
 * The side panel's views as one slot (the panel, and a view laid out as a split pane, `split-panes.tsx`): the views'
 * chunk (PanelViews.tsx) loads lazily, at once on the desktop and in an idle moment on a paired web page.
 */
import { Suspense, useState } from "react";
import { lazyChunk } from "../../lib/chunk-load";
import type { PanelStripProps } from "./PanelStrip";
import type { PanelViewProps } from "./PanelViews";

/** The views' chunk: one import site, so the bundle names its files once. */
const loadPanelViews = () => import("./PanelViews");
type PanelViews = Awaited<ReturnType<typeof loadPanelViews>>;
const LazyPanelView = lazyChunk(() => loadPanelViews().then(module => ({ default: module.PanelView })));
const LazyPanelStrip = lazyChunk(() => loadPanelViews().then(module => ({ default: module.PanelStrip })));
/** The views once their chunk has loaded: rendered directly, never through lazy()'s suspend and its ~300 ms throttle. */
let loaded: PanelViews | undefined;

/** Load the views' chunk (PanelViews.tsx); the same specifier as the lazy() above, so one module record. */
export function preloadPanelViews(): Promise<void> {
	return loadPanelViews().then(module => {
		loaded = module;
	});
}

// The desktop reads its chunks from disk: load the views at once, so a panel open at launch never suspends.
// A paired web page loads them in an idle moment after its first screen (AppShell).
if (typeof document === "undefined" || document.documentElement.dataset.platform !== "web") void preloadPanelViews();

/** A panel view: the loaded module when there is one, picked once per mount. */
export function PanelViewSlot(props: PanelViewProps) {
	const [View] = useState(() => loaded?.PanelView ?? LazyPanelView);
	return (
		<Suspense fallback={null}>
			<View {...props} />
		</Suspense>
	);
}

/** The strip of a bot's or a group's docked panel (PanelStrip.tsx), which comes with the views. */
export function PanelStripSlot(props: PanelStripProps) {
	const [Strip] = useState(() => loaded?.PanelStrip ?? LazyPanelStrip);
	return (
		<Suspense fallback={null}>
			<Strip {...props} />
		</Suspense>
	);
}
