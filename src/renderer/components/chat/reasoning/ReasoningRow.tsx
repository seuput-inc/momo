/**
 * A reasoning block as one quiet row that opens to its trace, adapted from Orca's `NativeChatReasoningRow.tsx` and
 * `NativeChatReasoningDisclosure.tsx` (MIT, see THIRD_PARTY_NOTICES.txt): a brain glyph, the headline ("Reasoning"
 * while it streams, "Thought for 12s" once it ended, "Thought" when no span is known), a chevron that shows on hover,
 * focus or when open, and a height-bounded body indented under the headline.
 *
 * Momo's behaviour stays (the content rules are TUI parity):
 * - `proseOnlyThinking` elides fenced code to `...` and drops empty `<!-- -->` sentinels (`formatThinkingForDisplay`).
 * - `hideThinkingBlock` hides the row; while reasoning still streams and no reply text has started, an eased
 *   starburst pulse (✻✼❉…) shows in its place.
 * - While live, the host's token-rate snapshot shows beside the headline.
 * - The open state follows the `thinkingExpanded` preference until the reader toggles a row.
 */

import { Brain, ChevronRight } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { reasoningHeadline } from "../../../../shared/chat/reasoning-headline";
import { STREAM_FORMAT_FLUSH_MS, useThrottledText } from "../../../hooks/use-throttled-text";
import { useDisplayPreference } from "../../../lib/display-preferences";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { MarkdownRenderer } from "../../../lib/markdown";
import { motionAllowed } from "../../../lib/motion";
import {
	formatThinkingForDisplay,
	hasDisplayableThinking,
	THINKING_GLYPH_FRAMES,
	thinkingGlyphFrameDelay,
} from "../../../lib/thinking";
import { useMessagesStore } from "../../../stores/messages";
import { useUiStore } from "../../../stores/ui";
import { Collapse, LiveText } from "../../common";
import { useDisclosure } from "../disclosure-store";
import { formatTokenRate } from "../TurnOutputMeter";

/**
 * The disclosure key of a message's `ordinal`-th reasoning block. The live row is its streaming message's first block,
 * so it and the saved row share a key and an opened row stays open when the message ends (Orca keys both by block).
 */
export function reasoningDisclosureKey(timestamp: number | string | undefined, ordinal: number): string {
	return `reasoning:${timestamp}:${ordinal}`;
}

export interface ReasoningRowProps {
	/** Finalized reasoning text (from a completed message). */
	text?: string;
	/** Render the live streaming buffer instead of `text`. */
	live?: boolean;
	/** The timeline names its active step alongside completed steps. */
	liveLabel?: string;
	/** Names the block in its tab (its message and place), so its open state outlives a remount. */
	disclosureKey?: string;
	/** Start and end (epoch ms or ISO) of the block, for "Thought for …". */
	startTime?: number | string;
	endTime?: number | string;
}

export function ReasoningRow({ text, live = false, liveLabel, disclosureKey, startTime, endTime }: ReasoningRowProps) {
	const t = useT();
	// Finalized rows must not subscribe to the live buffer: every delta would re-render every history row.
	const streamingThinking = useMessagesStore(s => (live ? s.streamingThinking : ""));
	const streamingTextStarted = useMessagesStore(s => s.streamingText.length > 0);
	const tokensPerSecond = useMessagesStore(s => (live ? s.turnMeter.rate : null));
	const hideThinkingBlock = useDisplayPreference("hideThinkingBlock");
	const proseOnly = useDisplayPreference("proseOnlyThinking");
	const thinkingExpanded = useUiStore(s => s.thinkingExpanded);
	const thinkingExpandedSeq = useUiStore(s => s.thinkingExpandedSeq);
	const streamingTimestamp = useMessagesStore(s => (live ? s.streamingMessage?.timestamp : undefined));
	// Kept by the block's key (chat/disclosure-store.ts), so a row the virtual list remounts keeps the reader's choice,
	// and the live row's choice carries to the saved row; each Settings change of the preference applies to rows already
	// drawn, and a click then overrides until the next one.
	const key =
		disclosureKey ??
		(live && streamingTimestamp !== undefined ? reasoningDisclosureKey(streamingTimestamp, 0) : undefined);
	const { open, setOpen } = useDisclosure(key, thinkingExpanded, thinkingExpandedSeq);

	const content = live ? streamingThinking : (text ?? "");
	const isLive = live && content.length > 0;
	// Formatting and the Markdown parse share the reply text's cadence, even while the row is closed.
	const displayContent = useThrottledText(content, live ? STREAM_FORMAT_FLUSH_MS : 0);
	const formatted = useMemo(() => formatThinkingForDisplay(displayContent, proseOnly), [displayContent, proseOnly]);

	// Hidden reasoning pulses only while this block streams and the model reasons right now.
	const showPulse = hideThinkingBlock && isLive && !streamingTextStarted;
	const rate = isLive ? (tokensPerSecond ?? 0) : 0;
	const gauge =
		isLive && rate >= 0.05 ? (
			<span className="omp-thinking-gauge shrink-0 tabular-nums text-(--sc-text-subtle)">
				{"· "}
				{t("chat.meter.rate", { rate: formatTokenRate(rate) })}
			</span>
		) : null;

	// A JS clock re-renders the pulse, so it never starts where motion is off; the glyph then rests on its first frame.
	const [glyphFrame, setGlyphFrame] = useState(0);
	useEffect(() => {
		if (!showPulse || !motionAllowed()) return;
		let frame = 0;
		let timer = setTimeout(function tick() {
			if (motionAllowed()) {
				frame += 1;
				setGlyphFrame(frame);
			}
			timer = setTimeout(tick, thinkingGlyphFrameDelay(frame));
		}, thinkingGlyphFrameDelay(0));
		return () => clearTimeout(timer);
	}, [showPulse]);

	if (!content) return null;

	if (hideThinkingBlock) {
		if (!showPulse) return null;
		const glyph = THINKING_GLYPH_FRAMES[glyphFrame % THINKING_GLYPH_FRAMES.length] ?? "…";
		return (
			<div className="omp-thinking-block omp-thinking-block--pulse flex min-h-6 items-center gap-1.5 text-sc-sm text-(--sc-text-subtle)">
				<span aria-hidden className="inline-block w-(--sc-icon-sm) text-center">
					{glyph}
				</span>
				<LiveText className="omp-thinking-state" state="turn" text={t("chat.thinking.live")} />
				{gauge}
			</div>
		);
	}

	if (!hasDisplayableThinking(content, formatted)) return null;

	const label = t("chat.thinking.reasoning");
	const headline = reasoningHeadline({ live: isLive, startTime, endTime });

	return (
		<div className="omp-thinking-block min-w-0 text-sc-sm text-(--sc-text-subtle)">
			{/* controls-ok: Orca's reasoning row, a full-width headline whose chevron sits after its words and shows on hover */}
			<button
				aria-expanded={open}
				className="omp-thinking-header group/reasoning flex min-h-6 w-full min-w-0 items-center gap-1.5 rounded-(--sc-radius-md) py-0.5 text-start focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-(--sc-focus-ring) focus-visible:ring-inset"
				onClick={() => setOpen(!open)}
				type="button"
			>
				{headline.kind === "reasoning" ? null : <span className="sr-only">{label}: </span>}
				<Brain aria-hidden className="omp-thinking-icon size-(--sc-icon-sm) shrink-0" />
				{isLive ? (
					<LiveText
						className="omp-thinking-state min-w-0 truncate leading-relaxed"
						state="turn"
						text={liveLabel ?? label}
					/>
				) : (
					<span className="omp-thinking-state min-w-0 truncate leading-relaxed transition-colors group-hover/reasoning:text-(--sc-text)">
						{headline.kind === "thoughtFor"
							? t("chat.thinking.thoughtFor", { duration: headline.duration })
							: headline.kind === "thought"
								? t("chat.thinking.done")
								: label}
					</span>
				)}
				{gauge}
				<ChevronRight
					aria-hidden
					className={cx(
						"size-(--sc-icon-sm) shrink-0 transition-[opacity,rotate] duration-(--sc-duration-fast) motion-reduce:transition-none",
						open
							? "rotate-90 opacity-100"
							: "opacity-0 group-hover/reasoning:opacity-100 group-focus-visible/reasoning:opacity-100 reasoning-toggle",
					)}
				/>
			</button>
			<Collapse className="flow-root" open={open}>
				<div className="omp-thinking-body">
					{isLive ? (
						<div className="omp-streaming-tail">
							{formatted}
							<span aria-hidden className="omp-caret" />
						</div>
					) : (
						<MarkdownRenderer content={formatted} />
					)}
				</div>
			</Collapse>
		</div>
	);
}
