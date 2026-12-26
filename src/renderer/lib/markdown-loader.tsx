import { memo, useSyncExternalStore } from "react";
import type { MessagesStore } from "../stores/messages";
import { sessionRuntimeStore } from "../stores/session-runtime-context";
import { useTabsStore, visibleTabIds } from "../stores/tabs";
import { useUiStore } from "../stores/ui";
import { webRuntime } from "../web/runtime";
import { loadChunk } from "./chunk-load";
import type * as Pipeline from "./markdown-pipeline";
import type * as WordFade from "./markdown-word-fade";

// A single import for every visible message. Keep the content mounted through a reconnect and never suspend the
// transcript (React's Suspense throttle also delays the first streaming words). Only cold rows need a listener.
let pipeline: typeof Pipeline | undefined;
let pending: Promise<typeof Pipeline> | undefined;
const listeners = new Set<() => void>();
let disconnect: (() => void) | undefined;
const current = () => pipeline;

function loadMarkdown(): Promise<typeof Pipeline> {
	pending ??= loadChunk(() => import("./markdown-pipeline")).then(
		module => {
			pipeline = module;
			disconnect?.();
			disconnect = undefined;
			for (const listener of listeners) listener();
			listeners.clear();
			return module;
		},
		(error: unknown) => {
			pending = undefined;
			throw error;
		},
	);
	return pending;
}

function subscribe(listener: () => void): () => void {
	if (pipeline) return () => {};
	listeners.add(listener);
	if (listeners.size === 1) {
		disconnect = webRuntime()?.onConnectionState(state => {
			if (state === "open") void loadMarkdown().catch(() => {});
		});
	}
	if (!pending) void loadMarkdown().catch(() => {});
	return () => {
		listeners.delete(listener);
		if (!listeners.size) {
			disconnect?.();
			disconnect = undefined;
		}
	};
}

/** A saved transcript joins the locale before the first paint. Only a page served by the worker expects a cache hit:
 * if the file is missing while offline, the worker can hold a fetch for 30 seconds. Keep the text visible then. */
export async function preloadRestoredMarkdown(): Promise<void> {
	if (useUiStore.getState().destination !== "session") return;
	const shown = visibleTabIds(useTabsStore.getState());
	if (!shown.some(id => sessionRuntimeStore<MessagesStore>(id, "messages")?.getState().messages.length)) return;
	const ready = loadMarkdown();
	if (!webRuntime() || !navigator.serviceWorker?.controller) {
		await ready;
		return;
	}
	let timer: ReturnType<typeof setTimeout> | undefined;
	try {
		await Promise.race([
			ready,
			new Promise<void>(resolve => {
				timer = setTimeout(resolve, 100);
			}),
		]);
	} finally {
		clearTimeout(timer);
	}
}

/** Find and synchronous renderers need the optional HTML and math steps too. */
export async function preloadMarkdownPipeline(): Promise<unknown> {
	return (await loadMarkdown()).preloadMarkdownPipeline();
}

// A full-detail streaming row can start with tools alone. Its fade must not start the parser, or wait on it when
// the first words do arrive. StreamingText re-renders with a fade offset once this independent import has resolved.
let wordFade: typeof WordFade | undefined;
let wordFadeLoad: Promise<typeof WordFade> | undefined;
export const currentWordFade = () => wordFade;

export function loadWordFade(): Promise<typeof WordFade> {
	wordFadeLoad ??= loadChunk(() => import("./markdown-word-fade")).then(
		module => {
			wordFade = module;
			return module;
		},
		(error: unknown) => {
			wordFadeLoad = undefined;
			throw error;
		},
	);
	return wordFadeLoad;
}

/** Older-page work usually hits the loaded pipeline and populates its cache in this very idle task. */
export function prewarmMarkdown(content: string): void {
	if (pipeline) pipeline.prewarmMarkdown(content);
	else
		void loadMarkdown()
			.then(module => module.prewarmMarkdown(content))
			.catch(() => {});
}

/** A parent reading the rendered DOM (the file outline) needs the same commit as the first formatted text. */
export function useMarkdownReady(): boolean {
	return useSyncExternalStore(subscribe, current, current) !== undefined;
}

export const MarkdownRenderer = memo(function MarkdownRenderer(props: Pipeline.MarkdownRendererProps) {
	const module = useSyncExternalStore(subscribe, current, current);
	const fade = props.streaming && props.fadeFrom !== undefined;
	return (
		<div className="markdown-body text-[1em] leading-[1.5]" data-word-fade={fade ? "" : undefined}>
			{module ? <module.MarkdownContent {...props} /> : <p className="whitespace-pre-wrap">{props.content}</p>}
		</div>
	);
});
