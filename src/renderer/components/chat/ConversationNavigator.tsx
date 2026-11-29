import { type RefObject, Suspense, useCallback, useEffect, useRef } from "react";
import { lazyChunk, loadChunk } from "../../lib/chunk-load";
import type ConversationNavigatorRailComponent from "./ConversationNavigatorRail";
import type { ConversationAnchor } from "./chat-stream-utils";

/** Below this many user turns the transcript is short enough to scroll; a rail would be noise. */
const MIN_ANCHORS = 3;

/** The rail draws this many ticks at most: the newest turns, then a page of older ones per press of its top item. */
export const TURN_RAIL_LIMIT = 20;

const loadRail = () =>
	import("./ConversationNavigatorRail").then(module => {
		loadedRail = module.default;
		return module;
	});
const LazyRail = lazyChunk(loadRail);
/** The rail once its chunk loaded (AppShell's idle preload, or first 3-turn session): drawn directly, never suspended. */
let loadedRail: typeof ConversationNavigatorRailComponent | undefined;

/** Loads the turn rail and its prompt list before their first open (AppShell). */
export function preloadPromptList(): Promise<void> {
	return loadChunk(loadRail).then(
		module => {
			loadedRail = module.default;
			return module.preloadPromptListPanel();
		},
		() => {},
	);
}

const RAIL_WAKE_MS = 450;
const RAIL_SUSTAIN_MS = 1500;

/**
 * Imperatively wakes the turn rail while the reader scrolls the transcript (Orca's `use-native-chat-rail-wake.ts`):
 * sets `data-awake` on the rail stack node without React re-renders, then lets it fade back to its quiet resting
 * opacity once scrolling settles.
 */
export function useConversationRailWake(): {
	railRef: RefObject<HTMLDivElement | null>;
	wake: () => void;
	sustain: () => void;
} {
	const railRef = useRef<HTMLDivElement | null>(null);
	const awakeNodeRef = useRef<HTMLDivElement | null>(null);
	const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
	const sleepAtRef = useRef(0);
	const sustainUntilRef = useRef(0);

	const wake = useCallback(() => {
		const now = performance.now();
		sleepAtRef.current = now + RAIL_WAKE_MS;
		sustainUntilRef.current = now + RAIL_SUSTAIN_MS;
		const node = railRef.current;
		if (node && !("awake" in node.dataset)) node.dataset.awake = "";
		if (node) awakeNodeRef.current = node;
		if (timerRef.current !== null) return;
		const settle = () => {
			const remaining = sleepAtRef.current - performance.now();
			if (remaining > 0) {
				timerRef.current = setTimeout(settle, remaining);
				return;
			}
			timerRef.current = null;
			if (awakeNodeRef.current) {
				delete awakeNodeRef.current.dataset.awake;
				awakeNodeRef.current = null;
			}
		};
		timerRef.current = setTimeout(settle, RAIL_WAKE_MS);
	}, []);

	const sustain = useCallback(() => {
		if (timerRef.current === null) return;
		const now = performance.now();
		if (now < sustainUntilRef.current) sleepAtRef.current = now + RAIL_WAKE_MS;
	}, []);

	useEffect(
		() => () => {
			if (timerRef.current !== null) clearTimeout(timerRef.current);
			awakeNodeRef.current = null;
		},
		[],
	);

	return { railRef, wake, sustain };
}

export interface ConversationNavigatorProps {
	activeIndex: number;
	anchors: readonly ConversationAnchor[];
	onNavigate: (rowIndex: number) => void;
	/** Stack node ref for imperative scroll-wake (`useConversationRailWake`). */
	railRef?: RefObject<HTMLDivElement | null>;
	/** Transcript scroll element so wheel scrolling over the rail forwards smoothly into the transcript. */
	scrollRef?: RefObject<HTMLDivElement | null>;
	/** Notifies the transcript when the reader wheels through the rail. */
	onReaderScroll?: (deltaY: number) => void;
}

/**
 * Navigation rail in the transcript's left gutter (Orca's `NativeChatMessageRail` parity):
 * dimmed at rest so the transcript stays calm, awakening smoothly on hover, keyboard focus,
 * open prompt list, or active scrolling. The rail body (`ConversationNavigatorRail.tsx`) loads
 * off the first screen once a conversation reaches three turns (or on idle preload), keeping
 * the paired phone's first screen within its JS budget.
 */
export function ConversationNavigator(props: ConversationNavigatorProps) {
	if (props.anchors.length < MIN_ANCHORS) return null;
	const Rail = loadedRail ?? LazyRail;
	return (
		<Suspense fallback={null}>
			<Rail {...props} />
		</Suspense>
	);
}
