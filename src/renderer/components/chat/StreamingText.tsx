import { memo, useEffect, useMemo, useRef, useState } from "react";
import { STREAM_FORMAT_FLUSH_MS, useThrottledText } from "../../hooks/use-throttled-text";
import { loadWordFade } from "../../lib/markdown";
import { motionAllowed } from "../../lib/motion";
import { renderableTail, segmentStreamingMarkdown } from "../../lib/streaming-markdown";
import { useMessagesStore } from "../../stores/messages";
import { streamingReplyText } from "./bots/quiet-turns";
import { ChatMarkdown } from "./ChatMarkdown";
import { withoutPendingVisualDirectiveTail } from "./inline-visual-directive";
import { useKeptSelection } from "./kept-selection";

/**
 * Live tail of the assistant's in-flight reply. The store accumulates
 * text_delta events into `streamingText`. Presentation is aligned to browser
 * frames, then split into immutable Markdown blocks that parse once, plus the
 * unfinished tail, which re-renders as Markdown every frame through the same
 * sanitized pipeline in its streaming form: fences stay plain code until they
 * close, and a last line holding only a marker waits for its content. Only an
 * open display-math block shows as source, since TeX typesets once closed.
 */
/** How long a new word fades in (components.css `[data-word-fade] [data-word]`, `--sc-duration-slow`). */
const WORD_FADE_MS = 320;
/** A step that shows a long stretch at once fades only its last words (Orca's `FADE_MAX_CHARS`): one element per word
 *  across thousands of words would make each step slower. */
const FADE_MAX_CHARS = 1500;

/**
 * Where the words that are still fading start: the length the text had when it was shown a fade ago (Orca's fade
 * window, `use-native-chat-paced-text.ts`), never more than 1,500 characters back. Words before it have finished and
 * render plain; a fade after the last delta draws again once it is over, so its words turn back into plain text.
 */
function useFadeFrom(text: string): number {
	const shown = useRef<{ at: number; length: number }[]>([]);
	const [settledAt, settle] = useState(0);
	const from = useMemo(() => {
		void settledAt;
		const now = performance.now();
		const samples = shown.current;
		// A new or replaced reply starts over: none of the old one is on screen.
		if (samples.length > 0 && (samples.at(-1)?.length ?? 0) > text.length) samples.length = 0;
		// A remount (FirstRows handing off to the virtual row) already has visible words. Starting them at
		// transparent would blank a frame. Draw the initial text at once and fade only subsequent deltas.
		if (text && samples.at(-1)?.length !== text.length) {
			samples.push({ at: samples.length ? now : now - WORD_FADE_MS, length: text.length });
		}
		let settled = 0;
		while (settled + 1 < samples.length && (samples[settled + 1]?.at ?? now) <= now - WORD_FADE_MS) settled++;
		samples.splice(0, settled);
		const first = samples[0];
		const windowFrom = first && first.at <= now - WORD_FADE_MS ? first.length : 0;
		const last = samples.at(-1);
		const over = last !== undefined && last.at <= now - WORD_FADE_MS;
		return Math.max(over ? text.length : windowFrom, text.length - FADE_MAX_CHARS);
	}, [text, settledAt]);
	useEffect(() => {
		if (from >= text.length) return;
		const timer = setTimeout(() => settle(performance.now()), WORD_FADE_MS + 20);
		return () => clearTimeout(timer);
	}, [from, text]);
	return from;
}

// The segmenter emits new objects on each frame. Only their text matters, including a same-length correction.
const CompletedBlock = memo(function CompletedBlock({ content }: { content: string }) {
	return (
		<div className="omp-streaming-block">
			<ChatMarkdown content={content} />
		</div>
	);
});

export function StreamingText() {
	const streamingText = useMessagesStore(streamingReplyText);
	const text = useThrottledText(streamingText, STREAM_FORMAT_FLUSH_MS);
	const fadeFrom = useFadeFrom(text);
	// Reduced motion and software compositing draw the words as plain text: nothing would fade.
	const fades = motionAllowed();
	const rootRef = useRef<HTMLDivElement>(null);
	const tailRef = useRef<HTMLDivElement>(null);
	// The fade's chunk loads with the first streaming reply; until then the words come plain.
	const [fadeModule, setFadeModule] = useState<typeof import("../../lib/markdown-word-fade") | null>(null);
	useEffect(() => {
		let live = true;
		loadWordFade().then(
			module => live && setFadeModule(module),
			() => {},
		);
		return () => {
			live = false;
		};
	}, []);
	useEffect(() => fadeModule?.watchDocumentRange(), [fadeModule]);
	// Words a selection reaches keep their elements, so the selection keeps its nodes as the window moves on.
	const fadeHold = fades && fadeModule ? fadeModule.selectedFadingWords(tailRef.current) : undefined;
	useKeptSelection(rootRef, Boolean(streamingText));
	const segments = useMemo(() => segmentStreamingMarkdown(text), [text]);
	const tail = segments.mathOpen ? segments.tail : withoutPendingVisualDirectiveTail(renderableTail(segments.tail));
	// A bare NO_REPLY (or its first letters) is the turn ending quietly: no words to draw.
	if (!streamingText || !text) return null;

	return (
		<div className="omp-streaming" ref={rootRef}>
			{segments.blocks.map(block => (
				<CompletedBlock content={block.content} key={block.end} />
			))}
			{segments.mathOpen ? (
				<div className="omp-streaming-tail">
					{tail}
					<span aria-hidden className="omp-caret" />
				</div>
			) : (
				<div className="omp-streaming-tail omp-streaming-tail--markdown" ref={tailRef}>
					{tail.trim() ? (
						<ChatMarkdown
							content={tail}
							fadeFrom={fades && fadeModule ? Math.max(0, fadeFrom - segments.tailStart) : undefined}
							fadeHold={fadeHold}
							streaming
						/>
					) : null}
					<span aria-hidden className="omp-caret" />
				</div>
			)}
		</div>
	);
}
