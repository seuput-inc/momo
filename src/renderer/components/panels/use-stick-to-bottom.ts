/**
 * Live-edge scroll behavior for non-virtualized transcripts: tracks ResizeObserver growth
 * while pinned, yields to any upward user gesture, and matches ChatStream's edge threshold.
 */

import {
	type KeyboardEvent,
	type PointerEvent,
	type RefObject,
	useCallback,
	useEffect,
	useRef,
	useState,
	type WheelEvent,
} from "react";
import { isTranscriptAtLiveEdge } from "../chat/viewport/scroll";

export interface StickToBottom {
	scrollerRef: RefObject<HTMLDivElement | null>;
	contentRef: RefObject<HTMLDivElement | null>;
	pinned: boolean;
	jumpToLatest: () => void;
	scrollerProps: {
		onScroll: () => void;
		onWheel: (event: WheelEvent<HTMLDivElement>) => void;
		onTouchMove: () => void;
		onPointerDown: (event: PointerEvent<HTMLDivElement>) => void;
		onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => void;
	};
}

export function useStickToBottom(): StickToBottom {
	const scrollerRef = useRef<HTMLDivElement>(null);
	const contentRef = useRef<HTMLDivElement>(null);
	const [pinned, setPinned] = useState(true);
	const pinnedRef = useRef(true);
	const writtenTop = useRef<number | null>(null);

	const pin = useCallback((next: boolean) => {
		pinnedRef.current = next;
		setPinned(current => (current === next ? current : next));
	}, []);

	const follow = useCallback(() => {
		const el = scrollerRef.current;
		if (!el) return;
		const top = Math.max(0, el.scrollHeight - el.clientHeight);
		if (Math.abs(el.scrollTop - top) < 1) return;
		writtenTop.current = top;
		el.scrollTop = top;
	}, []);

	useEffect(() => {
		const el = scrollerRef.current;
		const content = contentRef.current;
		if (!el || !content || typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(() => {
			if (pinnedRef.current) follow();
		});
		observer.observe(content);
		observer.observe(el);
		return () => observer.disconnect();
	}, [follow]);

	const onScroll = useCallback(() => {
		const el = scrollerRef.current;
		if (!el) return;
		const expected = writtenTop.current;
		writtenTop.current = null;
		if (expected !== null && Math.abs(el.scrollTop - expected) < 1) return;
		pin(isTranscriptAtLiveEdge(el));
	}, [pin]);

	const jumpToLatest = useCallback(() => {
		pin(true);
		follow();
	}, [pin, follow]);

	return {
		scrollerRef,
		contentRef,
		pinned,
		jumpToLatest,
		scrollerProps: {
			onScroll,
			onWheel: event => {
				if (event.deltaY < 0) pin(false);
			},
			onTouchMove: () => {
				if (scrollerRef.current && !isTranscriptAtLiveEdge(scrollerRef.current)) pin(false);
			},
			onPointerDown: event => {
				if (event.clientX >= event.currentTarget.getBoundingClientRect().right - 20) pin(false);
			},
			onKeyDown: event => {
				if (["ArrowUp", "PageUp", "Home"].includes(event.key)) pin(false);
			},
		},
	};
}
