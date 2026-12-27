import type { AgentMessage } from "../../../shared/rpc-types";
import type { MessagesStore } from "../../stores/messages";
import { sessionRuntimeStore } from "../../stores/session-runtime-context";
import { useTabsStore, visibleTabIds } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { webRuntime } from "../../web/runtime";
import { preloadToolRegistry } from "../tools/tool-loader";
import { needsCustomMessageCard } from "./custom-message-meta";
import { viewChunk } from "./view-chunk";

export const transcript = viewChunk(() => import("./ChatStream"));

export const customMessageCard = viewChunk(() =>
	import("./CustomMessageCard").then(module => module.CustomMessageCard),
);

export function preloadTranscript(): void {
	if (!transcript.current()) void transcript.preload().catch(() => {});
}

export function hasMessages(state: MessagesStore): boolean {
	return !!(state.messages.length || state.liveMessages.length || state.handoff.length || state.streamingMessage);
}

/** Like the Markdown pipeline, join the locale only for a snapshot the person can actually see. A worker with
 * a missing asset can hold a fetch for 30s offline. Let the synchronous text take over if the cache is slow. */
export async function preloadRestoredTranscript(): Promise<void> {
	if (useUiStore.getState().destination !== "session") return;
	const visible = visibleTabIds(useTabsStore.getState());
	const saved = visible.flatMap(id => {
		const state = sessionRuntimeStore<MessagesStore>(id, "messages")?.getState();
		return state && hasMessages(state) ? [state] : [];
	});
	if (!saved.length) return;
	const needs = (test: (row: AgentMessage) => boolean) =>
		saved.some(
			state =>
				state.messages.some(test) ||
				state.liveMessages.some(test) ||
				state.handoff.some(test) ||
				(state.streamingMessage && test(state.streamingMessage)),
		);
	const ready = Promise.allSettled([
		transcript.preload(),
		needs(
			row =>
				(row.role === "custom" || row.role === "hookMessage") &&
				row.display !== false &&
				needsCustomMessageCard(row.customType),
		)
			? customMessageCard.preload()
			: null,
		needs(
			row =>
				row.role === "assistant" &&
				Array.isArray(row.content) &&
				row.content.some(block => block.type === "toolCall"),
		)
			? preloadToolRegistry()
			: null,
	]);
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
