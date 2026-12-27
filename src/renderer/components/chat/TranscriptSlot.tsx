import { type ReactNode, Suspense, useEffect, useMemo, useRef } from "react";
import type { AgentMessage } from "../../../shared/rpc-types";
import { hydrateTabSession } from "../../hooks/session-hydration";
import { useBotHomeName } from "../../hooks/use-bot-home-name";
import { lazyChunk } from "../../lib/chunk-load";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { messageDisplayText } from "../../lib/messages";
import { pointerFocusMark } from "../../lib/pointer-focus";
import { transcriptRows, useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { useAwaitingConnection, useCutOff, useResuming } from "../../stores/tabs";
import { useBotChat } from "./bots/bot-card-kind";
import { withoutNoReply } from "./bots/quiet-turns";
import { ChatMarkdown } from "./ChatMarkdown";
import { installPaneKeys } from "./pane-keys";
import { StreamingReply, showsReplyText, TurnStatusRow, WORK_TURN_CLASS } from "./TranscriptLive";
import {
	shouldSuppressTranscriptContextMenu,
	TranscriptHistoryStatus,
	TranscriptSkeleton,
	TranscriptStart,
	useEmptyTranscriptProbe,
} from "./TranscriptStart";
import { TurnEndAnnouncer } from "./TurnEndAnnouncer";
import { hasMessages, transcript } from "./transcript-chunks";
import { useViewChunk } from "./view-chunk";
import { TranscriptFind } from "./viewport/TranscriptFind";
import { WorkCardPending, WorkFrame } from "./WorkPending";
import { ChildrenAtWork, useShowsChildrenAtWork } from "./work/ChildrenAtWork";
import { presentNarrationAsAnswer } from "./work/work-turn";

const SlackThreadBar = lazyChunk(() => import("../bots/SlackThreadBar"));

/** A bot can have a mirror switch before its first message. Keep tab metadata updates local to the bar. */
function ThreadBar() {
	const tabId = useRuntimeTabId();
	const botChat = useBotChat(tabId);
	if (!botChat || !tabId) return null;
	return (
		<Suspense fallback={null}>
			<SlackThreadBar tabId={tabId} />
		</Suspense>
	);
}

/** Only primitives cross the slot. No token, clock or live tool updates reach a mounted virtual window. */
export function TranscriptSlot() {
	const hasRows = useMessagesStore(s => hasMessages(s) || !!s.pageError);
	const working = useSessionStore(s => s.isStreaming || !!s.switchPending);
	const wanted = hasRows || working;
	const module = useViewChunk(transcript, wanted);
	const view = wanted ? module : undefined;
	// Keep the frame and its live region mounted even when a reply finishes in the same commit as the import.
	return useMemo(
		() => (
			<div className="omp-transcript-editorial relative min-h-0 flex-1 bg-transparent">
				<TurnEndAnnouncer />
				<ThreadBar />
				{view ? <view.ChatStream /> : <FirstRows />}
			</div>
		),
		[view],
	);
}

// The first echo or even message_end can beat the request on a paired link. Never print tool payloads, hidden
// prompts or raw Markdown as HTML. Use the same prompt projection and quiet-reply rules as a mounted bubble.
function visibleTail(rows: AgentMessage[]) {
	const tail = [];
	for (let i = rows.length - 1; i >= 0 && tail.length < 2; i--) {
		const row = rows[i];
		if (!row || (row.role !== "user" && row.role !== "assistant")) continue;
		const shown = withoutNoReply(row);
		if (!shown) continue;
		const user = row.role === "user";
		const content = messageDisplayText(user ? shown : presentNarrationAsAnswer(shown));
		if (content) tail.unshift({ key: i, content, user });
		if (user) break;
	}
	return tail;
}

export function FirstTranscriptRows({ messages, fallback = null }: { messages: AgentMessage[]; fallback?: ReactNode }) {
	const tail = useMemo(() => visibleTail(messages), [messages]);
	if (!tail.length) return fallback;
	return tail.map(({ key, content, user }) =>
		user ? (
			<div key={key} className="omp-user-turn group flex justify-end px-6 py-2.5">
				<div className="omp-user-bubble relative min-w-0 rounded-(--sc-radius-xl) px-3.5 py-2.5 text-sc-lg text-(--sc-text)">
					<ChatMarkdown content={content} userText />
				</div>
			</div>
		) : (
			<div key={key} className="omp-assistant-turn group flex px-6">
				<div className="omp-transcript-content min-w-0">
					<ChatMarkdown content={content} />
				</div>
			</div>
		),
	);
}

function FirstRows() {
	const t = useT();
	const tabId = useRuntimeTabId();
	const homeName = useBotHomeName();
	const scroll = useRef<HTMLDivElement>(null);
	const messages = useMessagesStore(s => s.messages);
	const live = useMessagesStore(s => s.liveMessages);
	const handoff = useMessagesStore(s => s.handoff);
	const rows = useMemo(() => transcriptRows(messages, live, handoff), [messages, live, handoff]);
	const hasRows = rows.length > 0;
	useEmptyTranscriptProbe(tabId, !hasRows);
	const error = useMessagesStore(s => s.pageError);
	const loading = useMessagesStore(s => s.isLoadingPage);
	const restored = useMessagesStore(s => s.restoredAt !== null);
	const switching = useSessionStore(s => !!s.switchPending);
	const streaming = useSessionStore(s => s.isStreaming);
	const hasText = useMessagesStore(showsReplyText);
	const awaitingModel = useSessionStore(s => s.awaitingModelSince !== null);
	const retrying = useSessionStore(s => !!s.retryInfo || !!s.compactionInfo);
	const awaiting = useAwaitingConnection();
	const resuming = useResuming();
	const cutOff = useCutOff();
	const children = useShowsChildrenAtWork();
	const status =
		retrying ||
		awaiting !== null ||
		resuming !== null ||
		(!streaming && !!cutOff) ||
		(streaming && awaitingModel && !hasText);
	const showTurn = hasRows || hasText || streaming || status || children;
	useEffect(() => {
		const scroller = scroll.current;
		const pane = scroller?.closest<HTMLElement>(".omp-session-pane");
		if (!scroller || !pane) return;
		return installPaneKeys(pane, (direction, event) => {
			event.preventDefault();
			scroller.scrollBy({ top: (direction === "up" ? -1 : 1) * scroller.clientHeight * 0.9 });
		});
	}, []);
	return (
		<>
			<div
				ref={scroll}
				aria-label={t("chat.transcript.label")}
				onContextMenu={event => {
					if (shouldSuppressTranscriptContextMenu(event)) event.preventDefault();
				}}
				{...pointerFocusMark}
				tabIndex={0}
				className={cx(
					"omp-transcript-scroll h-full overflow-y-auto overscroll-contain",
					showTurn && "flex flex-col-reverse",
				)}
			>
				<TranscriptHistoryStatus
					error={error}
					loading={loading}
					onRetry={() => {
						if (tabId) void hydrateTabSession(tabId);
					}}
					updating={restored || switching}
				/>
				{showTurn ? (
					// A single bottom-anchored child keeps a long incoming reply at the live edge without
					// importing the virtualizer. Its contents stay in reading order, starting at the top.
					<div className="min-h-full shrink-0">
						<FirstTranscriptRows
							messages={rows}
							fallback={hasRows && !streaming && !status ? <TranscriptSkeleton /> : null}
						/>
						{hasText ? (
							<StreamingReply />
						) : streaming && !status ? (
							<div className={WORK_TURN_CLASS}>
								<WorkFrame data-state="running">
									<WorkCardPending />
								</WorkFrame>
							</div>
						) : null}
						{status && <TurnStatusRow />}
						{children && !streaming && (
							<ChildrenAtWork className="ps-(--sc-editorial-inset) pe-(--sc-editorial-edge)" />
						)}
					</div>
				) : (
					<TranscriptStart homeName={homeName} />
				)}
			</div>
			<TranscriptFind
				firstRowInView={() => 0}
				mountedKey=""
				rows={[]}
				rowKeys={[]}
				scrollBy={() => {}}
				scrollerRef={scroll}
				showRow={() => {}}
				tabId={tabId}
			/>
		</>
	);
}
