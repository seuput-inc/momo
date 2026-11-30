import { useMemo, useRef } from "react";
import { STREAM_FORMAT_FLUSH_MS, useThrottledText } from "../../hooks/use-throttled-text";
import { renderableTail, segmentStreamingMarkdown } from "../../lib/streaming-markdown";
import { useMessagesStore } from "../../stores/messages";
import { ChatMarkdown } from "./ChatMarkdown";
import { withoutPendingVisualDirectiveTail } from "./inline-visual-directive";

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

/**
 * Where the words that are still fading start: the length the text had when it was shown a fade ago (Orca's fade
 * window, `use-native-chat-paced-text.ts`). Words before it have finished and render plain.
 */
function useFadeFrom(text: string): number {
	const shown = useRef<{ at: number; length: number }[]>([]);
	return useMemo(() => {
		const now = performance.now();
		const samples = shown.current;
		// A new or replaced reply starts over: none of the old one is on screen.
		if (samples.length > 0 && (samples.at(-1)?.length ?? 0) > text.length) samples.length = 0;
		samples.push({ at: now, length: text.length });
		let settled = 0;
		while (settled + 1 < samples.length && (samples[settled + 1]?.at ?? now) <= now - WORD_FADE_MS) settled++;
		samples.splice(0, settled);
		const first = samples[0];
		return first && first.at <= now - WORD_FADE_MS ? first.length : 0;
	}, [text]);
}

export function StreamingText() {
	const streamingText = useMessagesStore(s => s.streamingText);
	const text = useThrottledText(streamingText, STREAM_FORMAT_FLUSH_MS);
	const fadeFrom = useFadeFrom(text);
	const segments = useMemo(() => segmentStreamingMarkdown(text), [text]);
	const tail = segments.mathOpen ? segments.tail : withoutPendingVisualDirectiveTail(renderableTail(segments.tail));
	if (!streamingText) return null;

	return (
		<div className="omp-streaming">
			{segments.blocks.map(block => (
				<div className="omp-streaming-block" key={block.end}>
					<ChatMarkdown content={block.content} />
				</div>
			))}
			{segments.mathOpen ? (
				<div className="omp-streaming-tail">
					{tail}
					<span aria-hidden className="omp-caret" />
				</div>
			) : (
				<div className="omp-streaming-tail omp-streaming-tail--markdown">
					{tail.trim() ? (
						<ChatMarkdown content={tail} fadeFrom={Math.max(0, fadeFrom - segments.tailStart)} streaming />
					) : null}
					<span aria-hidden className="omp-caret" />
				</div>
			)}
		</div>
	);
}
