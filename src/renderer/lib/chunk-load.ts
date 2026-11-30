/**
 * A chunk of this build that will not load. On a paired web page this is an old page after the host updated: the
 * page asks for a hashed `/assets/` file the new host build does not have (v0.38.1: "Importing a module script
 * failed." at `Lazy`, which crashed the page to the error screen). The host keeps the previous builds' assets for a
 * while (main/web/asset-archive.ts) and the service worker keeps what it fetched (sw-core.ts), so this is rare; when
 * it still happens nothing asks the user anything (updates are automatic, with no banner or button): the build is
 * marked stale (`useChunkFailureStore`) and web-boot.ts treats the page as outdated, so the existing update gate
 * reloads it at the next moment nobody uses it (sw-update.ts: at launch or back after ≥ 30 s away, and safe).
 *
 * - `loadChunk` retries a failed load once; the lazy views (`lazyChunk`) render nothing after a second failure
 *   instead of throwing to the error boundary.
 * - `watchChunkFailures` counts every other dynamic import that fails (Vite's `vite:preloadError`); one that a retry
 *   recovered within `RECOVERY_GRACE_MS` marks nothing.
 * - `RootErrorBoundary` marks the app itself gone (`appGone`) for a chunk error at the root.
 */
import { type ComponentType, createElement, type LazyExoticComponent, lazy, type ReactNode, Suspense } from "react";
import { create } from "zustand";
import { whenIdle } from "./idle";

/** The messages a failed module or chunk-style load carries in WebKit, Chromium, Firefox and Vite's preload. */
const CHUNK_ERROR =
	/Importing a module script failed|Failed to fetch dynamically imported module|error loading dynamically imported module|Unable to preload CSS|Failed to load module script/i;

/** How long a failure waits for a retry of it to recover before the build counts as stale. */
export const RECOVERY_GRACE_MS = 3000;

export function isChunkLoadError(error: unknown): boolean {
	const message = error instanceof Error ? error.message : typeof error === "string" ? error : "";
	return CHUNK_ERROR.test(message);
}

/**
 * `failed`: a chunk of this build failed to load for good, so the page waits for the update gate to reload it.
 * `appGone`: that failure took the whole app down (the root error boundary), so nothing on screen can be lost.
 */
export const useChunkFailureStore = create<{ failed: boolean; appGone: boolean; cause?: string }>(() => ({
	failed: false,
	appGone: false,
}));

let recoveredAt = 0;

/** Load a chunk, once more when the first try failed as a chunk load. */
export async function loadChunk<T>(load: () => Promise<T>, now: () => number = Date.now): Promise<T> {
	try {
		return await load();
	} catch (first) {
		if (!isChunkLoadError(first)) throw first;
		try {
			const value = await load();
			recoveredAt = now();
			return value;
		} catch (second) {
			if (isChunkLoadError(second)) useChunkFailureStore.setState({ failed: true, cause: `loadChunk: ${second}` });
			throw second;
		}
	}
}

/** `React.lazy` through `loadChunk`; a view whose chunk will not load renders nothing until the page reloads. */
// biome-ignore lint/suspicious/noExplicitAny: React.lazy's own constraint; a component of any props is lazy-loadable.
export function lazyChunk<T extends ComponentType<any>>(load: () => Promise<{ default: T }>): LazyExoticComponent<T> {
	const nothing = (() => null) as unknown as T;
	return lazy(() =>
		loadChunk(load).catch((error: unknown) => {
			if (!isChunkLoadError(error)) throw error;
			return { default: nothing };
		}),
	);
}

/** Once, at start (main.tsx): a dynamic import that failed and was not recovered marks the build stale. */
export function watchChunkFailures(
	target: Pick<Window, "addEventListener"> = window,
	now: () => number = Date.now,
	setTimer: (callback: () => void, ms: number) => unknown = (callback, ms) => setTimeout(callback, ms),
): void {
	target.addEventListener("vite:preloadError", event => {
		const payload = "payload" in event ? event.payload : undefined;
		if (!isChunkLoadError(payload)) return;
		const failedAt = now();
		setTimer(() => {
			if (recoveredAt < failedAt) useChunkFailureStore.setState({ failed: true, cause: `preload: ${payload}` });
		}, RECOVERY_GRACE_MS);
	});
}

/**
 * A view in its own chunk, off the first screen, that the first idle moment loads; once loaded it draws at once (no
 * Suspense pass), and before that `fallback` holds its place with the view's own shape. `preload` loads it now (a
 * test, a caller that knows it is about to need it).
 */
export function idleChunk<P extends object>(
	load: () => Promise<ComponentType<P>>,
	fallback: (props: P) => ReactNode,
): { Component: (props: P) => ReactNode; preload: () => Promise<unknown> } {
	let loaded: ComponentType<P> | undefined;
	const preload = () =>
		load().then(component => {
			loaded = component;
		});
	const Lazy = lazyChunk(() => preload().then(() => ({ default: loaded as ComponentType<P> })));
	// Called once at module level per chunk (as `lazyChunk` is), so the view keeps one identity for every render.
	const render = (props: P) =>
		loaded
			? createElement(loaded, props)
			: createElement(Suspense, { fallback: fallback(props) }, createElement(Lazy as ComponentType<P>, props));
	if (typeof window !== "undefined") whenIdle(() => void preload().catch(() => {}), 2000);
	return { Component: render, preload };
}
