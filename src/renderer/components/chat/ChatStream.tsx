import { type Range, useVirtualizer, type Virtualizer } from "@tanstack/react-virtual";
import { History, ListTodo } from "lucide-react";
import {
	memo,
	type MouseEvent as ReactMouseEvent,
	type RefObject,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { shallow } from "zustand/vanilla/shallow";
import type { AgentMessage, MessagesPage } from "../../../shared/rpc-types";
import { hydrateTabSession, loadOlderTranscript } from "../../hooks/session-hydration";
import { useBotHomeName } from "../../hooks/use-bot-home-name";
import { currentShellMode } from "../../hooks/use-shell-mode";
import { useDisplayPreference } from "../../lib/display-preferences";
import { cx, formatClock } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { prewarmMarkdown } from "../../lib/markdown";
import { isRenderableMessageText } from "../../lib/messages";
import { pointerFocusMark } from "../../lib/pointer-focus";
import { collapsibleReadTarget, groupReadRows, type ReadGroupEntry } from "../../lib/read-group";
import { summarizeMessagesUsage } from "../../lib/turn-meter";
import { type MessagesStore, transcriptRows, useMessagesStore } from "../../stores/messages";
import { type TranscriptView, useSessionStore } from "../../stores/session";
import { useRuntimeTabId, useSessionRuntime } from "../../stores/session-runtime-context";
import { useAwaitingConnection, useCutOff, useResuming, useTabAwaitsAccount, useTabsStore } from "../../stores/tabs";
import { type TodoSnapshot, useTodoStore } from "../../stores/todo";
import { type ToolEntry, toolEntryKey, useToolsStore } from "../../stores/tools";
import { useUiStore } from "../../stores/ui";
import { Button, Collapse, DisclosureButton } from "../common";
import { createGalleryRows, GalleryRowsContext } from "../common/gallery-rows";
import { ReadGroupCard } from "../tools/renderers/ReadGroupCard";
import { ToolCard } from "../tools/ToolCard";
import { BotCardsInRun, RunBotCards, useBotChat } from "./bots/bot-card-kind";
import { compactBotHistory } from "./bots/compact-history";
import { hasStreamingReply, quietMarker, withoutBareNoReply } from "./bots/quiet-turns";
import { ChatFilePreview } from "./ChatFilePreview";
import {
	buildTranscriptHistory,
	claimRowEntrances,
	countThoughts,
	createRowEntranceState,
	endsOnSteer,
	type HistoryRow,
	indexTranscriptRowKeys,
	isVisibleLiveMessage,
	liveWorkTail,
	type MountedTranscriptRow,
	mergeTodoSnapshots,
	nextTranscriptIdentity,
	projectTranscriptRows,
	type Row,
	replyMarkdownTail,
	reuseTranscriptRows,
	type WorkTurn,
	type WorkTurnRow,
	workTurns,
} from "./chat-stream-utils";
import { TODO_STATUS_LABEL_KEY, TodoStatusIcon } from "./dock/TodoStatusIcon";
import { ExecutionGroup } from "./ExecutionGroup";
import { createStageCall, StageCallContext } from "./LiveStepPeek";
import { drawsMessageActions, MessageBubble } from "./MessageBubble";
import { type MailWork, MailWorkProvider, mailWorkFolds } from "./mail-work";
import { installPaneKeys } from "./pane-keys";
import { ReasoningRow } from "./reasoning/ReasoningRow";
import { StreamingText } from "./StreamingText";
import { FoldedReminders } from "./TodoReminderNote";
import { StreamingReply, showsReplyText, TurnStatusRow, WORK_TURN_CLASS } from "./TranscriptLive";
import {
	shouldSuppressTranscriptContextMenu,
	TranscriptHistoryStatus,
	TranscriptStart,
	useEmptyTranscriptProbe,
} from "./TranscriptStart";
import { type TurnUsage, turnUsageRows } from "./turn-usage";
import { ChatJumpPill } from "./viewport/ChatJumpPill";
import { ConversationNavigator, useConversationRailWake } from "./viewport/ConversationNavigator";
import { type ContentAnchor, contentAnchor } from "./viewport/content-anchor";
import { liveView, registerLiveView } from "./viewport/live-view";
import { countUnseenRowsSince, firstUnseenRowKey, lastFinalizedRowKey } from "./viewport/new-rows";
import {
	buildConversationAnchors,
	conversationReadingRowIndex,
	findConversationAnchorIndex,
} from "./viewport/rail-anchors";
import { gestureReachesTranscript, scrollKeyReachesTranscript } from "./viewport/reader-scroll-input";
import { FrozenEstimates, layoutSnapshot, restoredMeasurements } from "./viewport/row-measurements";
import {
	compensateRowsAbove,
	type GestureTowardTail,
	isTranscriptAtLiveEdge,
	progressiveRange,
	readerMoved,
	scrollTranscriptToTail,
	shouldRePinTranscript,
	transcriptScrollTo,
	viewMark,
} from "./viewport/scroll";
import { installSelectionDrag, selectionRowSpan } from "./viewport/selection-drag";
import { TranscriptFind } from "./viewport/TranscriptFind";
import { estimateRowSize, RowSizeLearner, rowSizeKey } from "./viewport/transcript-row-estimate";
import { ChildrenAtWork, useShowsChildrenAtWork } from "./work/ChildrenAtWork";
import { REVEAL_STEP_EVENT, type RevealStepRequest, revealStep, type StepReveal } from "./work/reveal-step";
import { type LiveCard, StepGroups } from "./work/StepGroups";
import { turnGoals } from "./work/work-run";

/** How close the latest output may sit below the view before "Jump to latest" is offered (Orca's 48 px). */
const LATEST_NEARBY_PX = 48;

// TanStack's end check needs one CSS pixel for fractional scrollTop rounding.
// User intent is enforced separately by switching away from end anchoring.
const LIVE_EDGE_THRESHOLD_PX = 1;

/** Overscan rows not mounted yet that one commit may mount; on-screen rows never wait. */
const OVERSCAN_MOUNTS_PER_FRAME = 4;

/**
 * Rendered ahead of a history page's commit, one reply per task: the replies at the
 * page's end are the rows that commit mounts on screen when the page refolds the
 * rows the reader was on into an earlier card, and their markdown was most of it.
 */
function prewarmPageTail(page: MessagesPage): (() => void)[] {
	return replyMarkdownTail(page.messages, 6).map(source => () => prewarmMarkdown(source));
}

/** The reader's place across a history page prepend. */
interface PrependAnchor {
	/** Mounted rows from the viewport top down, each with the viewport top's distance below its top. */
	rows: { key: string; offset: number }[];
	/** The first of `rows` still keyed in the rebuilt transcript. */
	held?: { key: string; offset: number };
	/** The scroll offset when the page was requested, where the element still sits. */
	from: number;
	/**
	 * Where the prepend render read its range: an offset the anchor effect still
	 * has to write to the element, or null when the element is already there.
	 */
	moveTo?: number | null;
	/** The scroll offset was moved to `held`. */
	positioned?: boolean;
}

/**
 * Virtual-scroll message list. Stays pinned to the bottom while streaming
 * unless the user scrolls up; a floating "jump to latest" button appears when
 * unpinned. The in-flight assistant turn renders as live rows (thinking,
 * tool cards, streaming text) that unmount once message_end finalizes.
 */
export function ChatStream() {
	const tabId = useRuntimeTabId();
	const stateId = useSessionStore(s => s.sessionId);
	// A CLI's get_state can beat the status naming the conversation it continued.
	// Read the new id and that evidence together, whichever arrives first.
	const cli = useTabsStore(s => s.tabs.find(tab => tab.id === tabId && tab.backend?.kind === "provider_cli"));
	const sessionId = cli?.sessionId ?? stateId;
	// One transcript per session (nextTranscriptIdentity); a new identity remounts it.
	const stores = useSessionRuntime();
	const [transcript, setTranscript] = useState({ sessionId, stores: stores as unknown, generation: 0 });
	const next = nextTranscriptIdentity(transcript, sessionId, stores, cli?.continuedFromId);
	if (next !== transcript) setTranscript(next);
	// These hooks also see tab titles, worker steps and panel changes. Only their results affect the transcript.
	const botChat = useBotChat(tabId);
	const homeName = useBotHomeName();
	const cutOff = useCutOff() !== null;
	const childrenAtWork = useShowsChildrenAtWork();
	const key = `${tabId ?? ""}:${next.generation}`;
	return useMemo(
		() => (
			<ChatFilePreview key={key}>
				<SessionTranscript botChat={botChat} homeName={homeName} cutOff={cutOff} childrenAtWork={childrenAtWork} />
			</ChatFilePreview>
		),
		[key, botChat, homeName, cutOff, childrenAtWork],
	);
}

// A whole-message update puts its text and thinking in separate buffers and hands us a new, empty content array.
// Keep an otherwise identical shell stable for the row keys, the live card and the virtual window.
function useStreamingMessage(live = true) {
	const select = useMemo(() => {
		if (!live) return () => null;
		let source: AgentMessage | null = null;
		let shell: AgentMessage | null = null;
		return ({ streamingMessage }: MessagesStore) => {
			if (streamingMessage === source) return shell; // Ordinary deltas keep the same object.
			source = streamingMessage;
			if (
				source &&
				shell &&
				!source.content?.length &&
				!shell.content?.length &&
				shallow({ ...source, content: shell.content }, shell)
			)
				return shell;
			shell = source;
			return shell;
		};
	}, [live]);
	return useMessagesStore(select);
}

function SessionTranscript({
	botChat,
	homeName,
	cutOff,
	childrenAtWork,
}: {
	botChat: boolean;
	homeName: string | undefined;
	cutOff: boolean;
	childrenAtWork: boolean;
}) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const handoff = useMessagesStore(s => s.handoff);
	const messages = useMessagesStore(s => s.messages);
	const liveMessages = useMessagesStore(s => s.liveMessages);
	const prevCursor = useMessagesStore(s => s.prevCursor);
	const isLoadingPage = useMessagesStore(s => s.isLoadingPage);
	const restoredAt = useMessagesStore(s => s.restoredAt);
	const pageError = useMessagesStore(s => s.pageError);
	const displayMessages = useMemo(
		() => transcriptRows(messages, liveMessages, handoff),
		[messages, liveMessages, handoff],
	);
	const streamingMessage = useStreamingMessage();
	const hasStreamingText = useMessagesStore(hasStreamingReply);
	const hasStreamingThinking = useMessagesStore(s => isRenderableMessageText(s.streamingThinking));
	const hasLiveToolsForStream = useToolsStore(s => !!streamingMessage && s.streamingTools.size > 0);
	const streaming = useSessionStore(s => s.isStreaming);
	// TurnStatusRow reads the actual retry, compaction and wait details itself.
	const awaitingModel = useSessionStore(s => s.awaitingModelSince != null);
	const retryingOrCompacting = useSessionStore(s => s.retryInfo != null || s.compactionInfo != null);
	const awaitingConnection = useAwaitingConnection();
	const resuming = useResuming();
	const status = useSessionStore(s => s.status);
	// A saved bot conversation can stay on screen indefinitely while sign-in waits for the owner.
	// Keep restoredAt for reconciliation when the live page can finally be requested.
	const needsAccount = useSessionStore(s => s.sidecarNeedsAccount);
	const tabNeedsAccount = useTabAwaitsAccount(tabId);
	const awaitingAccount = botChat && (needsAccount || tabNeedsAccount);
	const settling = useTabsStore(s => botChat && s.tabs.find(tab => tab.id === tabId)?.settling);
	const isStreaming =
		streaming &&
		(!botChat || (!awaitingAccount && !awaitingConnection && !cutOff && !settling && status === "ready"));
	const sessionId = useSessionStore(s => s.sessionId);
	// Shared agent compaction preference and GUI-local transcript detail.
	const collapseCompacted = useDisplayPreference("collapseCompacted");
	const transcriptDetail = useUiStore(s => s.transcriptDetail);
	const switchPending = useSessionStore(s => s.switchPending);
	const historyRead = useMessagesStore(s => s.historyRead);
	useEmptyTranscriptProbe(tabId, displayMessages.length === 0);
	const savedView = useSessionStore(s => s.transcriptView);
	const saveView = useSessionStore(s => s.saveTranscriptView);
	const cancelTranscriptPin = useSessionStore(s => s.cancelTranscriptPin);
	// A transcript of this tab still on screen (a split re-parents the pane) knows the view better than the save.
	const [restoreView] = useState(
		() => liveView(tabId, sessionId) ?? (savedView?.sessionId === sessionId ? savedView : null),
	);
	const [preCompactionOpen, setPreCompactionOpen] = useState(restoreView?.preCompactionOpen ?? false);
	const [expandedProcessKeys, setExpandedProcessKeys] = useState<Set<string>>(
		() => restoreView?.expandedProcessKeys ?? new Set(),
	);
	const [pinned, renderPinned] = useState(restoreView?.pinned ?? true);
	const [visibleRowIndex, setVisibleRowIndex] = useState(Number.MAX_SAFE_INTEGER);
	// The latest output is still within reach below the view: no "Jump to latest" yet (Orca's `shouldShowJumpToLatest`).
	const [latestNearby, setLatestNearby] = useState(true);
	// A queued frame, ResizeObserver or tab switch can run before React renders a gesture.
	// Keep the same intent for all three. Layout and scroll events alone never revoke it.
	const pinnedRef = useRef(pinned);
	const setPinned = useCallback((next: boolean) => {
		pinnedRef.current = next;
		renderPinned(next);
	}, []);
	// Where the reader was looking when they last moved the viewport themselves.
	const gestureAnchorRef = useRef<{ index: string; offset: number } | null>(null);
	// And which way they moved it: only a gesture toward the tail may re-engage
	// following, so a stray tail-follow write cannot masquerade as reader intent.
	const gestureTowardTailRef = useRef<GestureTowardTail>(null);

	const lastCompactionIndex = useMemo(
		() => displayMessages.findLastIndex(message => message.role === "compactionSummary"),
		[displayMessages],
	);
	const hiddenCount = collapseCompacted && !preCompactionOpen && lastCompactionIndex > 0 ? lastCompactionIndex : 0;
	const todoHistory = useTodoStore(s => s.history);
	const readTargets = useMessagesStore(s => (transcriptDetail === "full" ? s.readTargets : undefined));
	// The previous build's rows by key: rebuilt rows that did not change keep their
	// object so the memoized row components skip them (see reuseTranscriptRows).
	const builtRowsRef = useRef<ReadonlyMap<string, HistoryRow>>(new Map());
	const { historyRows, historyKeys, streamingWork } = useMemo(() => {
		const visible = hiddenCount > 0 ? displayMessages.slice(hiddenCount) : displayMessages;
		const { rows: built, routedSkills } = buildTranscriptHistory(
			// A bot chat folds routine quiet turns first; any remaining bare NO_REPLY answer draws nothing anywhere.
			withoutBareNoReply(botChat && transcriptDetail === "compact" ? compactBotHistory(visible) : visible),
			transcriptDetail,
			expandedProcessKeys,
		);
		// Read-tool grouping (TUI parity) folds consecutive collapsible reads into
		// one card — only in full mode; compact mode's ProcessGroup already folds
		// ALL consecutive tool work, so a second fold would nest redundantly.
		const grouped = transcriptDetail === "compact" ? built : (groupReadRows(built, readTargets) as HistoryRow[]);
		// Archived todo changes interleave by timestamp (transcript archive rows).
		const merged = mergeTodoSnapshots(grouped, todoHistory);
		const historyKeys = indexTranscriptRowKeys(merged);
		const { keys } = historyKeys;
		const reused = reuseTranscriptRows(builtRowsRef.current, merged, keys);
		builtRowsRef.current = new Map(reused.map((row, index) => [keys[index] ?? "", row]));
		return {
			historyRows: reused,
			historyKeys,
			streamingWork: routedSkills.length ? { ...STREAMING_WORK_ROW, routedSkills } : STREAMING_WORK_ROW,
		};
	}, [botChat, displayMessages, hiddenCount, transcriptDetail, todoHistory, expandedProcessKeys, readTargets]);
	// Each work card's turn: which of a card's failures the work ended on is its whole turn's to say (`TurnScope`).
	const workTurnsRef = useRef<ReadonlyMap<HistoryRow, WorkTurnRow>>(new Map());
	const turnOfRow = useMemo(() => {
		workTurnsRef.current = workTurns(historyRows, isStreaming, displayMessages, workTurnsRef.current);
		return workTurnsRef.current;
	}, [historyRows, isStreaming, displayMessages]);
	const repeatedClocks = useMemo(() => repeatedClockRows(historyRows), [historyRows]);
	const goalOfRow = useMemo(() => turnGoals(historyRows), [historyRows]);
	const latestResponse = useMemo(() => latestResponseRow(historyRows, isStreaming), [historyRows, isStreaming]);
	// Each finished turn's model and tokens, under its last reply.
	const turnUsageRef = useRef<ReadonlyMap<HistoryRow, TurnUsage>>(new Map());
	const turnUsage = useMemo(() => {
		turnUsageRef.current = turnUsageRows(displayMessages, historyRows, isStreaming, turnUsageRef.current);
		return turnUsageRef.current;
	}, [displayMessages, historyRows, isStreaming]);

	// The assistant message exists as an empty shell from message_start until
	// the first delta — only real content swaps the status row for the
	// streaming rows, so the shell window never reads as dead air.
	const hasStreamedContent =
		streamingMessage != null &&
		(hasStreamingText ||
			hasStreamingThinking ||
			// A live bare NO_REPLY is no content: only the calls or words beside it are.
			isVisibleLiveMessage(streamingMessage) ||
			hasLiveToolsForStream);

	// One status row for every "agent busy but nothing visible" window,
	// mirroring the TUI's loader line: auto-retry delay/attempt (warning),
	// auto-compaction maintenance, or waiting on the model's first event.
	// Priority matches the TUI, whose transient loaders replace the working
	// loader; tool-execution windows show running tool cards instead.
	const showTurnStatus =
		awaitingConnection !== null ||
		resuming !== null ||
		(cutOff && !isStreaming) ||
		retryingOrCompacting ||
		(isStreaming && awaitingModel && !hasStreamedContent);
	// An idle Home can show its workers without reviving a previous turn's model wait.
	const showStatusRow = showTurnStatus || (!isStreaming && childrenAtWork);
	// While a turn runs, its work stays ONE disclosure: the latest finalized
	// work row absorbs the streaming message's steps (and keeps the spinner
	// between steps) instead of a second live group mounting per step, so the
	// summary and its live log window never remount and flicker. Only the
	// reply text streams as its own row. History process rows exist in compact
	// detail only; full detail keeps per-message rows.
	const { liveTail, lastWorkRow } = liveWorkTail(historyRows, isStreaming, streamingMessage !== null);
	const answerFirst = useMemo(() => endsOnSteer(historyRows), [historyRows]);
	const tailRowIndex = liveTail ? (hiddenCount > 0 ? 1 : 0) + lastWorkRow : -1;
	const showStreamingRow = hasStreamedContent && (!liveTail || hasStreamingText);
	// Only changes to the live row's identity or visibility need a new projection.
	const { rows, rowKeys } = useMemo(
		() =>
			projectTranscriptRows(
				historyRows,
				historyKeys,
				hiddenCount,
				showStreamingRow ? streamingMessage : null,
				showStatusRow,
			),
		[historyRows, historyKeys, hiddenCount, showStreamingRow, streamingMessage, showStatusRow],
	);
	// One live card per session: only the newest work row (the live tail, else the
	// last process/streaming row) may still run; every earlier card is resolved.
	const currentWorkRow = useMemo(
		() => (liveTail ? tailRowIndex : rows.findLastIndex(row => row.kind === "process" || row.kind === "streaming")),
		[liveTail, tailRowIndex, rows],
	);
	// A session's mail and the run it woke share one row (#294): the work card right under a mail draws inside it.
	const mailFolds = useMemo(
		() => mailWorkFolds(rows, transcriptDetail === "compact", !liveTail),
		[rows, transcriptDetail, liveTail],
	);
	const foldedWork = useMemo(
		() => new Set([...mailFolds.values()].filter(index => rows[index]?.kind === "process")),
		[mailFolds, rows],
	);

	const parentRef = useRef<HTMLDivElement>(null);
	const canvasRef = useRef<HTMLDivElement>(null);
	const rowsRef = useRef<HTMLDivElement>(null);
	// The rows a picture viewer opened over the transcript checks its pictures against (common/gallery-rows.ts).
	const [galleryRows] = useState(createGalleryRows);
	useLayoutEffect(() => galleryRows.set(rowKeys), [galleryRows, rowKeys]);
	const conversationAnchors = useMemo(() => buildConversationAnchors(rows, rowKeys), [rows, rowKeys]);
	const tailRowKey = rowKeys.at(-1);
	const activeConversationIndex = useMemo(
		() => findConversationAnchorIndex(conversationAnchors, visibleRowIndex),
		[conversationAnchors, visibleRowIndex],
	);
	const viewRef = useRef({ preCompactionOpen, expandedProcessKeys });
	viewRef.current = { preCompactionOpen, expandedProcessKeys };
	// The "New" line: rows that arrived while the person was in another session. It holds until they send.
	const [seenKey, setSeenKey] = useState(restoreView?.seenKey);
	const newRowKey = useMemo(() => firstUnseenRowKey(rows, rowKeys, seenKey), [rows, rowKeys, seenKey]);
	const lastSeenRef = useRef<string | undefined>(undefined);
	lastSeenRef.current = lastFinalizedRowKey(rows, rowKeys);
	// Track finalized rows arriving while unpinned so the floating jump pill surfaces an unread count badge.
	const [unpinnedFromKey, setUnpinnedFromKey] = useState<string | undefined>(undefined);
	const prevPinnedRef = useRef(pinned);
	if (prevPinnedRef.current !== pinned) {
		prevPinnedRef.current = pinned;
		if (pinned) setUnpinnedFromKey(undefined);
		else setUnpinnedFromKey(lastSeenRef.current);
	}
	const unreadWhileUnpinned = useMemo(
		() => (pinned ? 0 : countUnseenRowsSince(rows, rowKeys, unpinnedFromKey)),
		[pinned, rows, rowKeys, unpinnedFromKey],
	);
	const railWake = useConversationRailWake();
	const emptyRef = useRef(true);
	emptyRef.current = rows.length === 0;

	const followedSizeRef = useRef(0);
	// A web page's transcript column on a phone or tablet (its width, kept by the resize observer below; null in a
	// desktop window) and what its rows measured by kind: the row estimates' inputs (transcript-row-estimate.ts).
	const columnWidthRef = useRef<number | null>(null);
	const shellMode = currentShellMode();
	const columnRef = useRef<{ width: number; phone: boolean } | null>(null);
	columnRef.current =
		shellMode === null ? null : { width: columnWidthRef.current ?? window.innerWidth, phone: shellMode === "phone" };
	const rowSizesRef = useRef(new RowSizeLearner());
	const placeRowsPendingRef = useRef(false);
	const followTailRef = useRef(false);
	const canvasHeightRef = useRef(0);
	// The row a reader who scrolled up keeps in place while a commit's changed rows are measured (content-anchor.ts),
	// and the rows and keys the last commit showed, to tell which rows the next one changed.
	const contentAnchorRef = useRef<ContentAnchor | null>(null);
	const shownRowsRef = useRef<{ rows: readonly Row[]; keys: readonly string[] }>({ rows: [], keys: [] });
	const contentHoldFrameRef = useRef(0);
	const handleVirtualizerChange = useCallback((instance: Virtualizer<HTMLDivElement, Element>) => {
		// Measurements land in the virtualizer's ResizeObserver callback, after layout
		// and before paint, and one above the viewport moves the scroll offset right
		// there, while React places the rows a render later: the frame between painted
		// rows at their old positions (overlapping, or over the moved offset, so the
		// reader's rows jumped for a frame). Place the mounted rows before that paint,
		// once per batch of measurements (each one reads layout, so writing between
		// them made every read a layout). Only their transforms, which need no layout;
		// the canvas height waits for React.
		if (!placeRowsPendingRef.current) {
			placeRowsPendingRef.current = true;
			queueMicrotask(() => {
				placeRowsPendingRef.current = false;
				for (const item of instance.getVirtualItems()) {
					const row = instance.elementsCache.get(item.key);
					const transform = `translateY(${item.start}px)`;
					if (row instanceof HTMLElement && row.style.transform !== transform) row.style.transform = transform;
				}
				// A commit changed rows under a reader who scrolled up: the row they read stays put through
				// the measurements that follow, in the frame they land in (content-anchor.ts).
				const anchor = contentAnchorRef.current;
				const held = anchor ? instance.measurementsCache[anchor.index] : undefined;
				if (anchor && held?.key === anchor.key) {
					const target = held.start - anchor.offset;
					if (Math.abs(target - (instance.scrollOffset ?? 0)) >= 0.5) instance.scrollToOffset(target);
				}
				// After the rows sit at their measured places: the live edge read before that was the estimates', and a
				// long newest reply showed its beginning for two frames before the view went on to its end (#1009).
				const view = parentRef.current;
				const canvas = canvasRef.current;
				if (followTailRef.current && view && canvas && pinnedRef.current) {
					// The canvas still has its last render's height, and the view cannot scroll past it. Padding gives the
					// growth its room without resizing the canvas's content box: the observer below watches that one, and
					// a resize it cannot be told of within the frame is reported as an error of the page.
					const room = instance.getTotalSize() - canvasHeightRef.current;
					canvas.style.paddingBottom = room > 0 ? `${room}px` : "";
					// A shorter reply would leave an empty strip at the bottom of the old canvas
					// for one paint. Offset the rows by the scroll distance the next commit removes.
					// A transcript that fits in the viewport stays aligned to the top.
					const shift = room < 0 ? Math.min(-room, canvasHeightRef.current - view.clientHeight) : 0;
					const layer = rowsRef.current;
					if (layer) layer.style.transform = shift > 0 ? `translateY(${shift}px)` : "";
					scrollTranscriptToTail(instance, view);
				}
				followTailRef.current = false;
			});
		}
		const range = instance.range;
		const size = instance.getTotalSize();
		if (range) {
			// The virtualizer's own geometry, not the element's: this runs on every
			// measurement and scroll event, and reading the element there forced a
			// layout whenever a commit had just changed the rows.
			const next = conversationReadingRowIndex(range, {
				scrollHeight: size,
				scrollTop: instance.scrollOffset ?? 0,
				clientHeight: instance.scrollRect?.height ?? 0,
			});
			setVisibleRowIndex(current => (current === next ? current : next));
			const nearby = size - (instance.scrollOffset ?? 0) - (instance.scrollRect?.height ?? 0) <= LATEST_NEARBY_PX;
			setLatestNearby(current => (current === nearby ? current : nearby));
		}
		// A row measured taller (streamed text): pin in this same frame. The
		// canvas observer below only sees the growth once React re-renders the
		// sizer — a frame later, longer on a slow renderer — and meanwhile the
		// new text is painted below the fold.
		if (size === followedSizeRef.current) return;
		followedSizeRef.current = size;
		// The microtask above is still ahead of this batch of measurements.
		followTailRef.current = true;
	}, []);

	// A history page about to be prepended (see `capturePrependAnchor`): until the
	// effect below has positioned it, the row the reader is on stays where it is.
	const prependAnchorRef = useRef<PrependAnchor | null>(null);
	// Overscan fills in over frames (see progressiveRange): the rows the last commit
	// mounted, whether the range held rows back, and a round that asks for the next.
	const mountedRowKeysRef = useRef<ReadonlySet<string>>(new Set());
	const overscanDeferredRef = useRef(false);
	const [overscanRound, setOverscanRound] = useState(0);
	// Rows a text selection covers stay mounted while it lasts (A105, selection-drag.ts):
	// unmounting one would take the selection's end, or the text it spans, out of the page.
	const [selectionPin, setSelectionPin] = useState<readonly string[]>([]);
	// The rows the running turn grows (its live work card, the streaming reply) stay mounted
	// wherever the reader scrolled: unmounted, a row's growth is never measured, so the scroll
	// extent below a reader who scrolled up stops following the output.
	const streamingRowIndex = showStreamingRow && streamingMessage ? (hiddenCount > 0 ? 1 : 0) + historyRows.length : -1;
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new round re-runs the range against the rows mounted since.
	const rangeExtractor = useCallback(
		(range: Range) => {
			// The commit that prepends a page mounts no new overscan rows: its task already
			// receives and lays out the page; they follow from the next frame on.
			const prepending = prependAnchorRef.current !== null && !prependAnchorRef.current.positioned;
			const { indexes, deferred } = progressiveRange(
				range,
				index => String(rowKeys[index] ?? index),
				mountedRowKeysRef.current,
				prepending ? 0 : OVERSCAN_MOUNTS_PER_FRAME,
			);
			overscanDeferredRef.current = deferred;
			const liveOutside =
				(tailRowIndex >= 0 && !indexes.includes(tailRowIndex)) ||
				(streamingRowIndex >= 0 && !indexes.includes(streamingRowIndex));
			if (selectionPin.length === 0 && !liveOutside) return indexes;
			const pinned = new Set(indexes);
			if (tailRowIndex >= 0) pinned.add(tailRowIndex);
			if (streamingRowIndex >= 0) pinned.add(streamingRowIndex);
			for (const key of selectionPin) {
				const index = rowKeys.indexOf(key);
				if (index >= 0) pinned.add(index);
			}
			return [...pinned].sort((a, b) => a - b);
		},
		[rowKeys, overscanRound, selectionPin, tailRowIndex, streamingRowIndex],
	);
	// A row's estimate holds until it is measured, and a remount starts from every row's last size laid end to end
	// (viewport/row-measurements.ts): neither a re-layout nor a tab switch moves the reader's row.
	const estimatesRef = useRef<FrozenEstimates | null>(null);
	estimatesRef.current ??= new FrozenEstimates();
	const estimate = (index: number) => {
		const row = rows[index];
		// A work card drawn inside the mail above it takes no room of its own.
		if (foldedWork.has(index)) return 0;
		const guess = () => estimateRowSize(row, columnRef.current, key => rowSizesRef.current.mean(key));
		const key = rowKeys[index];
		return key === undefined ? guess() : (estimatesRef.current?.get(key, guess) ?? guess());
	};
	const [restoredLayout] = useState(() => {
		if (!restoreView?.measurements.length) return undefined;
		const layout = restoredMeasurements(restoreView.measurements, rowKeys, estimate);
		estimatesRef.current?.seed(layout);
		return layout;
	});
	// A different getItemKey invalidates TanStack's layout from row zero, even on a scroll with unchanged rows.
	const getItemKey = useCallback((index: number) => rowKeys[index] ?? index, [rowKeys]);
	const shownKeys = shownRowsRef.current.keys;
	const prefixChanged = shownKeys.length > 0 && shownKeys[0] !== rowKeys[0];
	const virtualizer = useVirtualizer({
		count: rows.length,
		// Before the scroller attaches a zero-height range skips rangeExtractor entirely, dropping a live reply for
		// one commit when the virtual window replaces FirstRows. Seed a nonempty range so it pins the live row.
		initialRect: { width: 0, height: 1 },
		paddingEnd: 8, // --sc-space-2; include the composer gap in tail-following and restored measurements.
		initialOffset: restoreView?.pinned ? 0 : (restoreView?.scrollOffset ?? 0),
		initialMeasurementsCache: restoredLayout,
		getItemKey,
		// A reconnect may replace the front of the transcript without requesting an older
		// page. Keep the reader's keyed row in range before the shorter canvas clamps the view.
		// Leave appends, gestures at the tail and explicit page prepends to their own handlers.
		anchorTo: prefixChanged && !pinnedRef.current && !prependAnchorRef.current ? "end" : "start",
		// Appends are followed by the explicit `pinned` effect below. Keeping the
		// virtualizer's independent append follower enabled made a small manual
		// scroll-up lose to streaming growth before React could unpin the view.
		followOnAppend: false,
		scrollEndThreshold: LIVE_EDGE_THRESHOLD_PX,
		// Row measurements can arrive while React is committing hydrated history.
		// Async rerenders avoid react-dom flushSync re-entry and the stale compositor
		// layers it produced on large transcripts.
		useFlushSync: false,
		getScrollElement: () => parentRef.current,
		scrollToFn: transcriptScrollTo,
		// TanStack rounds border-box heights down below .5px; that leaves the
		// final absolute row outside its canvas and creates phantom scroll overflow.
		// A row mounting in a commit keeps the size the virtualizer already has: its
		// ResizeObserver reports the laid-out size before the frame paints, while
		// reading it here laid out every row the commit mounted inside the commit,
		// adding the frame's layout to the task that rendered them.
		measureElement: (element, entry, instance) => {
			if (entry) {
				const size = Math.ceil(entry.borderBoxSize[0]?.blockSize ?? element.getBoundingClientRect().height);
				const index = instance.indexFromElement(element);
				const row = rows[index];
				if (row && columnRef.current !== null && !foldedWork.has(index))
					rowSizesRef.current.add(rowSizeKey(row), size);
				return size;
			}
			const size = instance.measurementsCache[instance.indexFromElement(element)]?.size;
			return size !== undefined && typeof ResizeObserver !== "undefined"
				? size
				: Math.ceil(element.getBoundingClientRect().height);
		},
		// Estimates sit just under what rows usually measure (a finished work card is rarely under 136px, an assistant
		// reply under 145px, a user turn is about 63px): a row's range is read at estimates first, and an estimate a
		// quarter of the size mounted four times the rows a screen needs. That is the page commit's own cost when an
		// older page refolds the rows on screen into an earlier card. A phone or tablet page guesses from the text and
		// what the transcript measured (transcript-row-estimate.ts): the desktop's guesses missed there by 164 px a turn.
		estimateSize: estimate,
		overscan: 8,
		rangeExtractor,
		onChange: handleVirtualizerChange,
	});
	virtualizer.shouldAdjustScrollPositionOnItemSizeChange = compensateRowsAbove;
	// The render that prepends a history page moves the scroll offset with the page
	// before the range is read, so it lays out the rows the reader is looking at:
	// against the stale offset it mounted the new page's first screenful and dropped
	// the reader's rows, to mount them again once the offset caught up. It holds the
	// first row on screen that kept its key: the older page can fold the reader's top
	// rows into an earlier one (an agent's note joins the work row of the run it
	// arrived in). Holding none would leave the view at the page's top, where a
	// wheel scrolls nothing and so never asks for the next page. The element itself
	// is moved by the anchor effect below.
	const pendingAnchor = prependAnchorRef.current;
	if (pendingAnchor && !pendingAnchor.positioned && pendingAnchor.moveTo === undefined && !isLoadingPage) {
		pendingAnchor.held ??= pendingAnchor.rows.find(row => rowKeys.includes(row.key));
		const held = pendingAnchor.held;
		// getTotalSize lays the rows out for this render's options first.
		const start =
			held && virtualizer.getTotalSize() > 0
				? virtualizer.measurementsCache[rowKeys.indexOf(held.key)]?.start
				: undefined;
		if (held && start !== undefined) {
			const target = Math.max(0, start + held.offset);
			pendingAnchor.moveTo = Math.abs(target - pendingAnchor.from) >= 0.5 ? target : null;
			virtualizer.scrollOffset = target;
		}
	}
	// A pinned view, including a returning tab with a now stale offset,
	// reads the first rows it gets from the tail. Ranged at offset 0, that commit
	// mounted and laid out the top of the page only for the tail follow a frame
	// later to replace them with the rows the reader sees. The layout effect
	// below moves the element there in the same commit.
	// So does one whose rows were replaced by more of them (a seed by the transcript it was the end of, a re-read after
	// the agent restarted): ranged at the old offset, that commit swapped every row on screen for ones far above the
	// tail and back again two frames later (#1009).
	const tailStartPendingRef = useRef(pinned);
	const tailRangedRef = useRef(false);
	if ((tailStartPendingRef.current || prefixChanged) && rows.length > 0) {
		tailStartPendingRef.current = false;
		if (pinnedRef.current) {
			virtualizer.scrollOffset = Math.max(0, virtualizer.getTotalSize() - (virtualizer.scrollRect?.height ?? 0));
			tailRangedRef.current = true;
		}
	}
	const totalSize = virtualizer.getTotalSize();
	const virtualItems = virtualizer.getVirtualItems();
	// The rendered height takes over from the temporary padding or row shift.
	useLayoutEffect(() => {
		canvasHeightRef.current = totalSize;
		const canvas = canvasRef.current;
		if (canvas?.style.paddingBottom) canvas.style.paddingBottom = "";
		const layer = rowsRef.current;
		if (layer?.style.transform) layer.style.transform = "";
		// The view goes to the rows it was ranged for in the same commit: the follow below runs in a passive effect,
		// and a frame painted before that showed an empty pane at the old offset.
		const view = parentRef.current;
		if (tailRangedRef.current && view && pinnedRef.current) scrollTranscriptToTail(virtualizer, view);
		tailRangedRef.current = false;
	});
	useLayoutEffect(() => {
		mountedRowKeysRef.current = new Set(virtualItems.map(item => String(item.key)));
	}, [virtualItems]);
	// Held-back overscan rows mount on the next frame, a few at a time.
	useEffect(() => {
		if (!overscanDeferredRef.current) return;
		const frame = requestAnimationFrame(() => setOverscanRound(round => round + 1));
		return () => cancelAnimationFrame(frame);
	});
	const capturePrependAnchor = useCallback(() => {
		// Capture immediately before applying the page, after pending scroll and
		// measurement work has settled while its request was in flight. Rows sit at
		// the virtualizer's measured starts, so read those: a DOM read here forced a
		// layout inside the page's task.
		const scrollOffset = virtualizer.scrollOffset ?? 0;
		const rows = virtualizer
			.getVirtualItems()
			.flatMap(item =>
				item.end > scrollOffset + 4 ? [{ key: String(item.key), offset: scrollOffset - item.start }] : [],
			);
		prependAnchorRef.current = rows.length > 0 ? { rows, from: scrollOffset } : null;
	}, [virtualizer]);
	const requestOlder = useCallback(async () => {
		if (!prevCursor || isLoadingPage) return;
		await loadOlderTranscript(tabId ?? undefined, capturePrependAnchor, prewarmPageTail);
	}, [prevCursor, isLoadingPage, tabId, capturePrependAnchor]);
	/**
	 * Without a read under the rows, or with rows waiting for a newer one (an empty page a restarted agent answered with),
	 * the failed page was the transcript's end: it is read again, not an older one.
	 */
	const owesTail = !historyRead || restoredAt !== null || rows.length === 0;
	const retryPage = useCallback(
		() => (tabId && owesTail ? hydrateTabSession(tabId) : requestOlder()),
		[tabId, owesTail, requestOlder],
	);
	// A page that failed while the session's process was away (a paired host restarting for an update closed the link
	// mid-request, 4 Nov 2026) is read again by itself once the session is ready again, instead of leaving the failure
	// over the transcript until the person presses Retry.
	const readyRetryRef = useRef(status);
	useEffect(() => {
		const wasReady = readyRetryRef.current === "ready";
		readyRetryRef.current = status;
		if (status !== "ready" || wasReady || !pageError) return;
		void retryPage();
	}, [status, pageError, retryPage]);
	useLayoutEffect(() => {
		const anchor = prependAnchorRef.current;
		if (!anchor || isLoadingPage || totalSize === 0) return;
		const element = parentRef.current;
		if (!element) return;
		// No row kept its key (see the render above): nothing to hold.
		const held = anchor.held;
		const index = held ? rowKeys.indexOf(held.key) : -1;
		if (!held || index < 0) {
			prependAnchorRef.current = null;
			return;
		}
		if (!anchor.positioned && anchor.moveTo !== undefined) {
			// Write the offset the render read its range at (see the render above) on
			// the next frame, before it paints: a scroll write lays the page out, and in
			// this commit that added the whole page's layout to the task that rendered
			// it. Not cancelled with this effect, since until it lands the element holds
			// the new rows at the old offset; a wheel turned meanwhile already moved the
			// element, and that movement is kept.
			const { moveTo, from } = anchor;
			if (moveTo !== null)
				requestAnimationFrame(() => {
					if (element.isConnected) virtualizer.scrollToOffset(moveTo + element.scrollTop - from);
				});
			anchor.positioned = true;
		}
		gestureAnchorRef.current = null;
		let frame = 0;
		let settledFrames = 0;
		// From here the held row only follows the layout: once the reader scrolls on (a fling goes on after the finger
		// lifts), it is theirs.
		let mark = viewMark(virtualizer);
		const restore = () => {
			if (prependAnchorRef.current !== anchor) return;
			if (readerMoved(virtualizer, mark)) {
				prependAnchorRef.current = null;
				return;
			}
			let delta: number | undefined;
			for (const row of element.querySelectorAll<HTMLElement>("[data-row-key]")) {
				if (row.dataset.rowKey === held.key) {
					delta = row.getBoundingClientRect().top - element.getBoundingClientRect().top + held.offset;
					break;
				}
			}
			if (delta !== undefined && Math.abs(delta) < 0.5) settledFrames++;
			else {
				settledFrames = 0;
				if (delta !== undefined) virtualizer.scrollToOffset(element.scrollTop + delta);
			}
			mark = viewMark(virtualizer);
			if (settledFrames >= 2) prependAnchorRef.current = null;
			else frame = requestAnimationFrame(restore);
		};
		// The prepend render already placed the held row; corrections for rows
		// measured above it start next frame, after the offset write above.
		frame = requestAnimationFrame(restore);
		return () => cancelAnimationFrame(frame);
	}, [rowKeys, isLoadingPage, virtualizer, totalSize]);
	// A commit that changed rows on screen while the reader is away from the live edge holds the row they read
	// (content-anchor.ts) until its rows are measured: the measurement microtask above keeps it in place within the
	// frame, and this loop lets go once two frames pass with it where it was. A gesture lets go at once, and so does
	// any scrolling of the reader's the loop sees (a fling after the finger lifted, a wheel turned toward the tail).
	useLayoutEffect(() => {
		const shown = shownRowsRef.current;
		shownRowsRef.current = { rows, keys: rowKeys };
		const element = parentRef.current;
		if (!element || pinnedRef.current || prependAnchorRef.current || shown.rows.length === 0) return;
		// By content: a rebuild hands the rows of a split reply (its steps, its text) new objects even when nothing in
		// them changed, and those are no reason to hold. Only rows the reader can see are compared.
		const changed = (index: number) => {
			const key = rowKeys[index];
			const before = shown.rows[shown.keys[index] === key ? index : shown.keys.indexOf(key ?? "")];
			const row = rows[index];
			return before !== row && JSON.stringify(before) !== JSON.stringify(row);
		};
		const scrollOffset = virtualizer.scrollOffset ?? element.scrollTop;
		const anchor = contentAnchor(virtualizer.getVirtualItems(), scrollOffset, element.clientHeight, changed);
		if (!anchor) return;
		// The loop outlives this commit: a streamed delta right after a re-read commits again before the re-read's rows
		// are measured, and must not let go of the reader's row.
		contentAnchorRef.current = anchor;
		cancelAnimationFrame(contentHoldFrameRef.current);
		let settled = 0;
		let mark = viewMark(virtualizer);
		const hold = () => {
			if (contentAnchorRef.current !== anchor) return;
			const held = virtualizer.measurementsCache[anchor.index];
			const target = held?.key === anchor.key ? held.start - anchor.offset : undefined;
			if (target === undefined || readerMoved(virtualizer, mark)) {
				contentAnchorRef.current = null;
				return;
			}
			if (Math.abs(target - (virtualizer.scrollOffset ?? 0)) < 0.5) settled++;
			else {
				settled = 0;
				virtualizer.scrollToOffset(target);
			}
			mark = viewMark(virtualizer);
			if (settled >= 2) contentAnchorRef.current = null;
			else contentHoldFrameRef.current = requestAnimationFrame(hold);
		};
		contentHoldFrameRef.current = requestAnimationFrame(hold);
	}, [rows, rowKeys, virtualizer]);
	useEffect(() => () => cancelAnimationFrame(contentHoldFrameRef.current), []);
	useLayoutEffect(() => {
		const takeView = (): TranscriptView => {
			const pinned = pinnedRef.current;
			const scrollOffset = pinned ? 0 : (virtualizer.scrollOffset ?? 0);
			const anchor = pinned ? undefined : virtualizer.getVirtualItemForOffset(scrollOffset);
			return {
				sessionId,
				...viewRef.current,
				pinned,
				scrollOffset,
				anchorKey: typeof anchor?.key === "string" ? anchor.key : undefined,
				anchorOffset: anchor ? scrollOffset - anchor.start : 0,
				measurements: layoutSnapshot(virtualizer.measurementsCache),
				seenKey: lastSeenRef.current,
			};
		};
		const release = registerLiveView(tabId, sessionId, takeView);
		return () => {
			cancelTranscriptPin();
			saveView(takeView());
			release();
		};
	}, [tabId, sessionId, saveView, virtualizer, cancelTranscriptPin]);
	const restoredAnchor = useRef(false);
	useLayoutEffect(() => {
		if (restoredAnchor.current || !restoreView || restoreView.pinned) return;
		const index = rowKeys.indexOf(restoreView.anchorKey ?? "");
		if (index < 0) return;
		const offset = virtualizer.getOffsetForIndex(index, "start")?.[0];
		if (offset === undefined) return;
		virtualizer.scrollToOffset(offset + restoreView.anchorOffset);
		restoredAnchor.current = true;
	}, [restoreView, rowKeys, virtualizer]);

	// Follow appended rows and same-count tail replacements (notably the
	// pending -> streaming transition) while the viewport sits at the live edge.
	useEffect(() => {
		if (rows.length === 0 || totalSize === 0) return;
		void sessionId;
		void tailRowKey;
		const frame = requestAnimationFrame(() => {
			const el = parentRef.current;
			if (!el || !pinnedRef.current) return;
			scrollTranscriptToTail(virtualizer, el);
		});
		return () => cancelAnimationFrame(frame);
	}, [virtualizer, rows.length, tailRowKey, sessionId, totalSize]);

	// Row measurements, fonts and images move the live edge after React has
	// committed the new rows. Observe the canvas sizer — the scroll container's
	// own box is `h-full` and never changes when content is appended. The
	// container itself resizes when the layout around it does — workspace dock
	// cards appearing, expanding or collapsing, the composer growing — and that
	// moves the live edge too: a shrink keeps scrollTop, so without a re-pin the
	// tail sits hidden under the new height until more text happens to arrive.
	useEffect(() => {
		const el = parentRef.current;
		const canvas = canvasRef.current;
		if (!el || !canvas || typeof ResizeObserver === "undefined") return;
		columnWidthRef.current = el.clientWidth;
		const observer = new ResizeObserver(() => {
			columnWidthRef.current = el.clientWidth;
			if (pinnedRef.current && !emptyRef.current) scrollTranscriptToTail(virtualizer, el);
		});
		observer.observe(canvas);
		observer.observe(el);
		return () => observer.disconnect();
	}, [virtualizer]);

	// Entrance motion for content that genuinely arrives. Marking is imperative and
	// one-shot per row key so it never replays when the virtualizer recycles a row
	// back into the viewport, and never resets a fade that is still running.
	const lastAppended = useMessagesStore(s => s.lastAppended);
	const liveAppendRef = useRef(lastAppended);
	const [entrance] = useState(() => createRowEntranceState(sessionId, rowKeys));
	useLayoutEffect(() => {
		const canvas = canvasRef.current;
		if (!canvas) return;
		const slots = new Map<string, HTMLElement>();
		const mounted: MountedTranscriptRow[] = [];
		for (const slot of canvas.querySelectorAll<HTMLElement>("[data-transcript-kind][data-row-key]")) {
			const key = slot.dataset.rowKey;
			const index = Number(slot.dataset.index);
			if (key === undefined || !Number.isFinite(index)) continue;
			slots.set(key, slot);
			mounted.push({ index, key });
		}
		const claims = claimRowEntrances(entrance, {
			sessionId,
			// `lastAppended` is untouched by hydration and pagination, so a change
			// here is a message this window has not shown before.
			live: isStreaming || lastAppended !== liveAppendRef.current,
			rowKeys,
			mounted,
		});
		liveAppendRef.current = lastAppended;
		for (const key of claims) slots.get(key)?.classList.add("omp-row-arrive");
	});

	// The row the reader is looking at, plus how far it sits from the top of the
	// viewport. Row indices are stable while a transcript streams, so this survives
	// the virtualizer swapping height estimates for measurements.
	const readingAnchor = useCallback((el: HTMLElement) => {
		const top = el.getBoundingClientRect().top;
		for (const row of el.querySelectorAll<HTMLElement>("[data-index]")) {
			const box = row.getBoundingClientRect();
			if (box.bottom > top + 4) return { index: row.dataset.index ?? "", offset: box.top - top };
		}
		return null;
	}, []);

	const handleScroll = useCallback(() => {
		railWake.sustain();
		const el = parentRef.current;
		if (!el) return;
		// Asked on every scroll of a view the reader took off the tail, not only while their gesture lasts: a touch
		// fling scrolls on after the finger lifted (`endScrollGesture`), and a phone reaches the top on those events.
		if (!pinnedRef.current && el.scrollTop < 240 && prevCursor && !isLoadingPage && !pageError) {
			void requestOlder();
		}
		if (pinnedRef.current) return;
		const anchor = readingAnchor(el);
		if (anchor) {
			const looked = gestureAnchorRef.current;
			gestureAnchorRef.current = anchor;
			// Same row, same place in it: the document moved under the reader, which
			// happens when measurements replace estimates above the viewport. Reading
			// that as "the reader came back" re-pins a view they just took.
			if (looked && looked.index === anchor.index && Math.abs(looked.offset - anchor.offset) < 2) return;
		}
		if (shouldRePinTranscript(gestureTowardTailRef.current, isTranscriptAtLiveEdge(el))) setPinned(true);
	}, [railWake, readingAnchor, prevCursor, isLoadingPage, pageError, requestOlder, setPinned]);

	// Every reader gesture takes the viewport: block the follower, forget the previous
	// reading anchor, and record which way they moved so only a trip back to the tail
	// can hand it over again.
	const beginGesture = useCallback(
		(towardTail: GestureTowardTail) => {
			cancelTranscriptPin();
			prependAnchorRef.current = null;
			contentAnchorRef.current = null;
			restoredAnchor.current = true;
			setPinned(false);
			gestureAnchorRef.current = null;
			gestureTowardTailRef.current = towardTail;
		},
		[cancelTranscriptPin, setPinned],
	);

	// The divider marks what arrived while away. It never owns the scroll position.
	const checkedNewRows = useRef(false);
	useLayoutEffect(() => {
		if (checkedNewRows.current || rows.length === 0) return;
		checkedNewRows.current = true;
		if (!newRowKey) setSeenKey(undefined);
	}, [newRowKey, rows.length]);

	// A drag can finish without a scroll event. Only rejoin at the actual end:
	// even a short upward drag inside the live-edge slack belongs to the reader.
	const touchOriginRef = useRef<number | null>(null);
	const endScrollGesture = useCallback(() => {
		const origin = touchOriginRef.current;
		touchOriginRef.current = null;
		const el = parentRef.current;
		if (!el || pinnedRef.current || gestureTowardTailRef.current !== null) return;
		gestureAnchorRef.current = null;
		if (el.scrollHeight - el.clientHeight - el.scrollTop <= LIVE_EDGE_THRESHOLD_PX) setPinned(true);
		// A downward fling can reach the end later, after the finger lifts.
		else if (origin !== null && el.scrollTop > origin) gestureTowardTailRef.current = true;
	}, [setPinned]);

	// Text drag-selection: scroll at the edges, and hold the view still for the drag
	// (streamed output would otherwise pull the page, and the selection, along).
	useEffect(() => {
		const el = parentRef.current;
		if (!el) return;
		return installSelectionDrag(el, {
			onStart: () => beginGesture(null),
			onEnd: endScrollGesture,
		});
	}, [beginGesture, endScrollGesture]);

	// The rows the selection covers, kept mounted until it collapses or leaves the transcript.
	// New rows re-read a pinned selection's span; without a pin there is nothing to re-read
	// (`selectionchange` sets one), and reading the selection forces a layout on every row
	// change, a session open included.
	const hasSelectionPin = selectionPin.length > 0;
	useEffect(() => {
		const el = parentRef.current;
		if (!el) return;
		const document = el.ownerDocument;
		const update = () => {
			const span = selectionRowSpan(document.getSelection(), el, rowKeys);
			if (span === null) return;
			setSelectionPin(current =>
				current.length === span.length && current.every((key, index) => key === span[index]) ? current : span,
			);
		};
		if (hasSelectionPin) update();
		document.addEventListener("selectionchange", update);
		return () => document.removeEventListener("selectionchange", update);
	}, [rowKeys, hasSelectionPin]);

	const releaseTailPin = useCallback(
		(event: React.TouchEvent<HTMLDivElement>) => {
			// A finger in a nested scroll area that can still move scrolls that area, not the transcript.
			if (!gestureReachesTranscript(event.target, event.currentTarget, 0)) return;
			touchOriginRef.current ??= event.currentTarget.scrollTop;
			beginGesture(null);
		},
		[beginGesture],
	);

	const handleWheel = useCallback(
		(event: React.WheelEvent<HTMLDivElement>) => {
			// A horizontal wheel and a zoom (ctrl+wheel, a pinch on a trackpad) claim nothing.
			if (event.deltaY === 0 || event.ctrlKey) return;
			railWake.wake();
			// A nested scroll area that can still move this way takes the wheel itself.
			const scroller = event.currentTarget;
			if (!gestureReachesTranscript(event.target, scroller, event.deltaY < 0 ? -1 : 1)) return;
			if (event.deltaY > 0) {
				// Toward the tail needs no veto: an unpinned follower never moves the view,
				// and `handleScroll` re-pins once the movement lands. Latching here could
				// strand the transcript for good — a wheel that stops a few pixels short of
				// the edge emits no further scroll event to release the latch, so a pinned
				// view would stop following with nothing for the reader to act on.
				gestureTowardTailRef.current = true;
				return;
			}
			beginGesture(false);
		},
		[beginGesture, railWake],
	);

	const handleRailReaderScroll = useCallback(
		(deltaY: number) => {
			if (deltaY === 0) return;
			railWake.wake();
			if (deltaY > 0) {
				gestureTowardTailRef.current = true;
				return;
			}
			beginGesture(false);
		},
		[beginGesture, railWake],
	);

	const handleScrollPointerDown = useCallback(
		(event: React.PointerEvent<HTMLDivElement>) => {
			const right = event.currentTarget.getBoundingClientRect().right;
			if (event.clientX >= right - 20) {
				beginGesture(null);
			}
		},
		[beginGesture],
	);

	const handleScrollKeyDown = useCallback(
		(event: React.KeyboardEvent<HTMLDivElement>) => {
			if (!scrollKeyReachesTranscript(event)) return;
			// Space pages down and Shift+Space pages up, as the browser scrolls them.
			const up = ["ArrowUp", "PageUp", "Home"].includes(event.key) || (event.key === " " && event.shiftKey);
			const down = ["ArrowDown", "PageDown", "End"].includes(event.key) || (event.key === " " && !event.shiftKey);
			if (!up && !down) return;
			if (!gestureReachesTranscript(event.target, event.currentTarget, up ? -1 : 1)) return;
			if (down) {
				gestureTowardTailRef.current = true;
				return;
			}
			beginGesture(false);
		},
		[beginGesture],
	);

	// Printable keys typed on transcript chrome go to the composer; PageUp/PageDown in the composer page here.
	useEffect(() => {
		const pane = parentRef.current?.closest<HTMLElement>(".omp-session-pane");
		if (!pane) return;
		return installPaneKeys(pane, (direction, event) => {
			const scroller = parentRef.current;
			if (!scroller) return;
			event.preventDefault();
			if (direction === "up") {
				beginGesture(false);
			} else gestureTowardTailRef.current = true;
			scroller.scrollBy({ top: (direction === "up" ? -1 : 1) * scroller.clientHeight * 0.9 });
		});
	}, [beginGesture]);

	const jumpToLatest = useCallback(() => {
		prependAnchorRef.current = null;
		contentAnchorRef.current = null;
		restoredAnchor.current = true;
		gestureAnchorRef.current = null;
		gestureTowardTailRef.current = true;
		setPinned(true);
		const el = parentRef.current;
		if (el) scrollTranscriptToTail(virtualizer, el);
	}, [virtualizer, setPinned]);

	// A send reclaims the live edge even when the user had scrolled up. Mounted
	// keyed per tab+session, so seeding from the mount-time value keeps a
	// historical nonce from yanking a restored mid-transcript view to the bottom.
	const pinNonce = useSessionStore(s => s.transcriptPinNonce);
	const lastPinNonce = useRef(pinNonce);
	useLayoutEffect(() => {
		const previous = lastPinNonce.current;
		lastPinNonce.current = pinNonce;
		if (pinNonce <= previous) return;
		setSeenKey(undefined);
		jumpToLatest();
	}, [pinNonce, jumpToLatest]);

	const jumpToConversation = useCallback(
		(rowIndex: number) => {
			beginGesture(null);
			// One offset scroll, not scrollToIndex: its reconcile loop keeps re-aiming at
			// the row for ~5s while rows above it are measured, and would drag back a
			// reader who scrolls on in the meantime (same trap as scrollToEnd).
			const offset = virtualizer.getOffsetForIndex(rowIndex, "start")?.[0];
			if (offset !== undefined) virtualizer.scrollToOffset(offset);
		},
		[virtualizer, beginGesture],
	);
	// Find (⌘F): a step centres its row once; the bar then brings the match itself mid-view (TranscriptFind.tsx).
	const showFindRow = useCallback(
		(rowIndex: number) => {
			beginGesture(null);
			const offset = virtualizer.getOffsetForIndex(rowIndex, "center")?.[0];
			if (offset !== undefined) virtualizer.scrollToOffset(offset);
		},
		[virtualizer, beginGesture],
	);
	const scrollFindBy = useCallback(
		(delta: number) => virtualizer.scrollToOffset((virtualizer.scrollOffset ?? 0) + delta),
		[virtualizer],
	);
	const firstRowInView = useCallback(() => virtualizer.range?.startIndex ?? 0, [virtualizer]);
	const updateProcessExpanded = useCallback((key: string, expanded: boolean) => {
		setExpandedProcessKeys(current => {
			if (current.has(key) === expanded) return current;
			const next = new Set(current);
			if (expanded) next.add(key);
			else next.delete(key);
			return next;
		});
	}, []);

	// The work board's failed check (`requestRevealStep`): scroll to the work card holding the call, open it and show
	// the call. The card may be collapsed, or not mounted at all far up a long transcript; its row is found here.
	const [stepReveal, setStepReveal] = useState<{ rowKey: string; key: string } | null>(null);
	const revealRows = useRef({ rows, rowKeys });
	revealRows.current = { rows, rowKeys };
	useEffect(() => {
		const onReveal = (event: Event) => {
			const request = event instanceof CustomEvent ? (event.detail as RevealStepRequest | null) : null;
			if (!request || request.tabId !== tabId) return;
			const { rows: current, rowKeys: keys } = revealRows.current;
			const index = current.findIndex(row => row.kind === "process" && row.toolCallIds.includes(request.key));
			// An `a2ui` call is a chat row of its own (docs/design/a2ui.md §2): the dock's jump brings it into view.
			if (index < 0) {
				const own = current.findIndex(
					row =>
						row.kind === "message" &&
						Array.isArray(row.message.content) &&
						row.message.content.some(block => block.type === "toolCall" && toolEntryKey(block) === request.key),
				);
				if (own >= 0) {
					jumpToConversation(own);
					return;
				}
			}
			const rowKey = index < 0 ? undefined : keys[index];
			// Not inside a work card (full transcript detail lists tool cards as rows): show it where it is.
			if (rowKey === undefined) {
				revealStep(parentRef.current, request.key);
				return;
			}
			updateProcessExpanded(rowKey, true);
			jumpToConversation(index);
			setStepReveal({ rowKey, key: request.key });
		};
		window.addEventListener(REVEAL_STEP_EVENT, onReveal);
		return () => window.removeEventListener(REVEAL_STEP_EVENT, onReveal);
	}, [tabId, updateProcessExpanded, jumpToConversation]);

	// The work folded into the mail row at `index` (`mailFolds`): its card, drawn inside the opened mail, and its state.
	const mailWorkOf = (index: number): MailWork | null => {
		const workIndex = mailFolds.get(index);
		const work = workIndex === undefined ? undefined : rows[workIndex];
		const workKey = workIndex === undefined ? undefined : rowKeys[workIndex];
		if (workIndex === undefined || !work || workKey === undefined) return null;
		if (work.kind === "streaming")
			return {
				card: (
					<ProcessGroup
						embedded
						expanded={expandedProcessKeys.has(workKey)}
						live
						onExpandedChange={updateProcessExpanded}
						reveal={stepReveal?.rowKey === workKey ? stepReveal : null}
						row={streamingWork}
						rowKey={workKey}
					/>
				),
				live: true,
				tools: 0,
				failed: 0,
				reveal: stepReveal?.rowKey === workKey,
			};
		if (work.kind !== "process") return null;
		const live = workIndex === tailRowIndex;
		return {
			card: (
				<ProcessGroup
					embedded
					expanded={expandedProcessKeys.has(workKey)}
					live={live}
					onExpandedChange={updateProcessExpanded}
					reveal={stepReveal?.rowKey === workKey ? stepReveal : null}
					row={work}
					rowKey={workKey}
					superseded={workIndex < currentWorkRow}
					turn={turnOfRow.get(work)?.turn}
					endsTurn={turnOfRow.get(work)?.last ?? true}
					turnGoal={goalOfRow.get(work)}
				/>
			),
			live,
			tools: work.toolCallIds.length,
			failed: work.failedEvents,
			reveal: stepReveal?.rowKey === workKey,
		};
	};
	// A folded run's bot cards stay in the chat, under its mail row, as they do under a work card of its own.
	const mailBotCards = (index: number) => {
		const workIndex = mailFolds.get(index);
		const work = workIndex === undefined ? undefined : rows[workIndex];
		return work?.kind === "process" && work.messages.length > 0 ? <RunBotCards messages={work.messages} /> : null;
	};

	// Messages hydrate via hydrateSession (use-rpc-events) on sidecar ready —
	// no separate fetch here (that would double-download the transcript).

	return (
		<GalleryRowsContext.Provider value={galleryRows}>
			<div
				ref={parentRef}
				aria-label={t("chat.transcript.label")}
				onContextMenu={(event: ReactMouseEvent<HTMLDivElement>) => {
					if (shouldSuppressTranscriptContextMenu(event)) event.preventDefault();
				}}
				onScroll={handleScroll}
				onWheel={handleWheel}
				onTouchMove={releaseTailPin}
				onTouchEnd={endScrollGesture}
				onPointerDown={handleScrollPointerDown}
				onPointerUp={endScrollGesture}
				onPointerCancel={event => {
					// Native touch scrolling cancels the pointer before the finger lifts.
					if (event.pointerType !== "touch") endScrollGesture();
				}}
				onTouchCancel={endScrollGesture}
				onKeyDown={handleScrollKeyDown}
				{...pointerFocusMark}
				tabIndex={0}
				className="omp-transcript-scroll h-full overflow-y-auto overscroll-contain"
			>
				<TranscriptHistoryStatus
					error={pageError}
					loading={isLoadingPage}
					onRetry={() => void retryPage()}
					updating={(!awaitingAccount && restoredAt !== null) || switchPending !== null}
				/>
				{rows.length === 0 && <TranscriptStart homeName={homeName} />}
				<div
					ref={canvasRef}
					className="omp-transcript-canvas"
					style={{ boxSizing: "content-box", height: totalSize, position: "relative", width: "100%" }}
				>
					{/* The rows' containing block keeps one size: the canvas height changes with every
					    measurement and page, and as the rows' containing block it laid every mounted
					    row out again each time. */}
					<div
						ref={rowsRef}
						className="omp-transcript-rows"
						style={{ position: "absolute", top: 0, left: 0, width: "100%", height: 0 }}
					>
						{virtualItems.map(item => {
							const row = rows[item.index];
							if (!row) return null;
							const rowKey = rowKeys[item.index] ?? String(item.key);
							return (
								<div
									key={item.key}
									data-index={item.index}
									data-row-key={rowKey}
									data-transcript-kind={row.kind}
									ref={virtualizer.measureElement}
									style={{
										position: "absolute",
										top: 0,
										left: 0,
										width: "100%",
										transform: `translateY(${item.start}px)`,
									}}
								>
									<div className="omp-transcript-row w-full">
										{rowKey === newRowKey && (
											<div
												aria-label={t("chat.newSince")}
												className="omp-transcript-new"
												data-transcript-new
												role="separator"
											>
												<span aria-hidden className="omp-transcript-new-pill">
													<span className="omp-transcript-new-dot" />
													{t("chat.newSince")}
												</span>
											</div>
										)}
										{row.kind === "message" ? (
											<>
												<MailWorkProvider value={mailWorkOf(item.index)}>
													<MessageBubble
														clockRepeats={repeatedClocks.has(row)}
														actionsFollowed={item.index < rows.length - 1}
														latestResponse={row === latestResponse}
														message={row.message}
														reaction={row.reaction}
														runningIndicator="dot"
														turnUsage={turnUsage.get(row)}
													/>
												</MailWorkProvider>
												{mailBotCards(item.index)}
												{row.repeats && <FoldedReminders repeats={row.repeats} />}
											</>
										) : row.kind === "readGroup" ? (
											<ReadGroupCard entries={row.entries} runningIndicator="dot" usage={row.usage} />
										) : foldedWork.has(item.index) ? null : row.kind === "streaming" &&
											mailFolds.get(item.index - 1) === item.index ? (
											// The run's first step draws inside the mail above; only its words stream here.
											<StreamingRows />
										) : row.kind === "process" ? (
											<ProcessGroup
												expanded={expandedProcessKeys.has(rowKey)}
												live={item.index === tailRowIndex}
												onExpandedChange={updateProcessExpanded}
												reveal={stepReveal?.rowKey === rowKey ? stepReveal : null}
												row={row}
												rowKey={rowKey}
												superseded={item.index < currentWorkRow}
												turn={turnOfRow.get(row)?.turn}
												endsTurn={turnOfRow.get(row)?.last ?? true}
												turnGoal={goalOfRow.get(row)}
											/>
										) : row.kind === "streaming" && transcriptDetail === "compact" && !liveTail ? (
											// The in-flight reply's work renders through the same component and
											// frame, under the same row key, as the process row it finalizes into:
											// the card keeps its React identity across message_end.
											<ProcessGroup
												answerFirst={answerFirst}
												expanded={expandedProcessKeys.has(rowKey)}
												live
												onExpandedChange={updateProcessExpanded}
												reveal={stepReveal?.rowKey === rowKey ? stepReveal : null}
												row={streamingWork}
												rowKey={rowKey}
												streaming
											/>
										) : row.kind === "streaming" ? (
											<StreamingRows />
										) : row.kind === "todoSnapshot" ? (
											<TodoSnapshotCard entry={row.entry} />
										) : row.kind === "expander" ? (
											<HistoryExpander
												count={row.count}
												onOpen={() => setPreCompactionOpen(true)}
												scroller={parentRef}
											/>
										) : (
											<>
												{showTurnStatus && <TurnStatusRow attached={liveTail} />}
												{isStreaming ? null : (
													<ChildrenAtWork className="ps-(--sc-editorial-inset) pe-(--sc-editorial-edge)" />
												)}
											</>
										)}
									</div>
								</div>
							);
						})}
					</div>
				</div>
			</div>
			<div aria-live="polite" className="sr-only">
				{newRowKey ? t("chat.newSinceAnnouncement") : null}
			</div>
			<ChatJumpPill
				className="bottom-5"
				onClick={jumpToLatest}
				pinned={pinned || latestNearby}
				streaming={isStreaming}
				unreadCount={unreadWhileUnpinned}
			/>
			<TranscriptFind
				firstRowInView={firstRowInView}
				mountedKey={`${rows.length}:${virtualItems[0]?.index ?? -1}:${virtualItems.at(-1)?.index ?? -1}`}
				rows={rows}
				rowKeys={rowKeys}
				scrollBy={scrollFindBy}
				scrollerRef={parentRef}
				showRow={showFindRow}
				tabId={tabId}
			/>
			<ConversationNavigator
				activeIndex={activeConversationIndex}
				anchors={conversationAnchors}
				onNavigate={jumpToConversation}
				onReaderScroll={handleRailReaderScroll}
				railRef={railWake.railRef}
				scrollRef={parentRef}
			/>
		</GalleryRowsContext.Provider>
	);
}

/** Stable "nothing live" set for rows that don't watch the tools store. */
const NO_LIVE_TOOLS: ReadonlyMap<string, ToolEntry> = new Map();

/**
 * The streaming message's work so far. `streamingMessage.content` only fills
 * at message_end. The store keeps the calls of the open message, including
 * those already finished, until the finalized message takes them over.
 */
function liveProcessParts(streamingMessage: AgentMessage, liveTools: ReadonlyMap<string, ToolEntry>) {
	const content = Array.isArray(streamingMessage.content) ? streamingMessage.content : [];
	const toolCalls = content.filter(block => block.type === "toolCall");
	const contentIds = new Set(toolCalls.map(block => toolEntryKey(block)));
	const streamTools: Array<{ id: string; entry: ToolEntry }> = [];
	for (const [id, entry] of liveTools) {
		if (contentIds.has(id)) continue;
		streamTools.push({ id, entry });
	}
	const allCards: LiveCard[] = [
		...toolCalls.map(block => ({
			id: toolEntryKey(block),
			name: block.name,
			args: block.arguments as Record<string, unknown>,
		})),
		...streamTools.map(({ id, entry }) => ({
			id,
			name: entry.toolName,
			args: entry.args as Record<string, unknown>,
		})),
	];
	return { toolCalls, streamTools, allCards };
}

/** The in-flight reply's row before message_end: nothing finalized yet, its work is all live. */
export const STREAMING_WORK_ROW: Extract<HistoryRow, { kind: "process" }> = {
	kind: "process",
	messages: [],
	stepCount: 0,
	failedEvents: 0,
	toolCallIds: [],
	toolNames: [],
};

/**
 * Memoized: the transcript re-renders on every virtual range change while the
 * reader scrolls, and an unchanged work row (same row object, see
 * reuseTranscriptRows) has nothing new to show.
 *
 * The streaming row renders here too (`streaming`, with STREAMING_WORK_ROW), so a
 * work card that starts in the in-flight reply is the same element once that
 * reply finalizes into this row.
 */
export const ProcessGroup = memo(function ProcessGroup({
	answerFirst = false,
	embedded = false,
	expanded,
	live = false,
	onExpandedChange,
	row,
	rowKey,
	superseded = false,
	streaming = false,
	reveal = null,
	turn,
	endsTurn = true,
	turnGoal,
}: {
	/** The in-flight reply answers a steer (`endsOnSteer`): its text streams above its card, where it finalizes. */
	answerFirst?: boolean;
	/** Drawn inside the mail row that woke the run (`mail-work.ts`): no turn frame, its bot cards go under the mail. */
	embedded?: boolean;
	expanded: boolean;
	/**
	 * The running turn's latest work row: it keeps the spinner between steps
	 * and absorbs the streaming message's thinking and tool calls, so the turn
	 * shows one live group (and one live log) instead of a new one per step.
	 */
	live?: boolean;
	onExpandedChange: (rowKey: string, expanded: boolean) => void;
	row: Extract<HistoryRow, { kind: "process" }>;
	rowKey: string;
	superseded?: boolean;
	/** The in-flight reply's own row: its streamed text follows the card as the answer turn (leads it: `answerFirst`). */
	streaming?: boolean;
	/** A step asked for from outside the transcript (the work board): the card opens and shows it. */
	reveal?: StepReveal | null;
	/** The turn the row is part of (`workTurns`), and whether the row is its last card. */
	turn?: WorkTurn;
	endsTurn?: boolean;
	/** The goal the row's turn worked under, read back from the transcript (`turnGoals`). */
	turnGoal?: string;
}) {
	const changeExpanded = useCallback((next: boolean) => onExpandedChange(rowKey, next), [onExpandedChange, rowKey]);
	const stageCall = useMemo(createStageCall, []);
	const quietUsage = endsTurn && turn?.answer?.usage && quietMarker(turn.answer) ? turn.answer : undefined;
	const usage = useMemo(() => {
		if (live) return undefined;
		// A quiet answer split from its thinking retains the same usage object.
		const extra = quietUsage && !row.messages.some(message => message.usage === quietUsage.usage);
		return summarizeMessagesUsage(extra ? [...row.messages, quietUsage] : row.messages);
	}, [live, row.messages, quietUsage]);
	// Non-live rows select constants, so tool and token events never re-render them.
	const streamingMessage = useStreamingMessage(live);
	const hasThinking = useMessagesStore(s => live && isRenderableMessageText(s.streamingThinking));
	const hideThinking = useDisplayPreference("hideThinkingBlock");
	const savedThoughts = useMemo(() => (hideThinking ? 0 : countThoughts(row.messages)), [hideThinking, row.messages]);
	const hasText = useMessagesStore(s => live && showsReplyText(s));
	const liveTools = useToolsStore(s => (live && streamingMessage ? s.streamingTools : NO_LIVE_TOOLS));
	const liveCards = useMemo(() => {
		if (!streamingMessage) return [];
		const known = new Set(row.toolCallIds);
		return liveProcessParts(streamingMessage, liveTools).allCards.filter(card => !known.has(card.id));
	}, [streamingMessage, liveTools, row.toolCallIds]);
	const toolCallIds =
		liveCards.length === 0 ? row.toolCallIds : [...row.toolCallIds, ...liveCards.map(card => card.id)];
	const liveThinking = hasThinking && (!hideThinking || !hasText);
	const hasWork = row.messages.length > 0 || liveCards.length > 0 || liveThinking || !!row.routedSkills?.length;
	return (
		<>
			{streaming && answerFirst && hasText ? <StreamingReply /> : null}
			{hasWork ? (
				<div className={embedded ? "omp-process-turn omp-mail-work" : WORK_TURN_CLASS}>
					<StageCallContext.Provider value={stageCall}>
						<BotCardsInRun.Provider value>
							<ExecutionGroup
								expanded={expanded}
								failureCount={row.failedEvents}
								stoppedAt={row.stoppedAt}
								live={live}
								onExpandedChange={changeExpanded}
								usage={usage}
								notes={row.notes}
								leadingSkills={row.skills}
								routedSkills={row.routedSkills}
								superseded={superseded}
								stepCount={row.stepCount + liveCards.length + (hasThinking ? 1 : 0)}
								answering={hasText}
								thinkingLive={hasThinking && !hasText}
								thoughtCount={savedThoughts + Number(!hideThinking && hasThinking)}
								toolCallIds={toolCallIds}
								revealRequest={reveal}
								todoSnapshots={row.todoSnapshots}
								turn={turn}
								endsTurn={endsTurn}
								turnGoal={turnGoal}
							>
								<StepGroups
									preview={!expanded}
									timeline={!hideThinking}
									appendOnly={live}
									messages={row.messages}
									liveCards={liveCards}
									liveThinking={liveThinking}
									quietUsage={quietUsage}
									routedSkills={row.routedSkills}
								/>
							</ExecutionGroup>
						</BotCardsInRun.Provider>
					</StageCallContext.Provider>
				</div>
			) : null}
			{!embedded && row.messages.length > 0 ? <RunBotCards messages={row.messages} /> : null}
			{streaming && !answerFirst && hasText ? <StreamingReply /> : null}
		</>
	);
});

/**
 * The in-flight assistant turn outside a compact work card. Full detail shows
 * its thinking block, any tool calls already emitted and the live text tail;
 * compact detail streams only the text here, because the turn's work row
 * (ProcessGroup, the streaming row's own or the live tail) shows the work.
 * Replaces itself with a finalized MessageBubble on message_end.
 */
export const StreamingRows = memo(function StreamingRows() {
	const streamingMessage = useStreamingMessage();
	const transcriptDetail = useUiStore(s => s.transcriptDetail);
	const hasThinking = useMessagesStore(
		s => transcriptDetail === "full" && isRenderableMessageText(s.streamingThinking),
	);
	const hasText = useMessagesStore(transcriptDetail === "full" ? hasStreamingReply : showsReplyText);
	// This row renders every call of the open message. Individual ToolCards watch their own status.
	const liveTools = useToolsStore(s => (transcriptDetail === "full" ? s.streamingTools : NO_LIVE_TOOLS));
	if (!streamingMessage) return null;
	if (transcriptDetail !== "full") return hasText ? <StreamingReply /> : null;
	const { toolCalls, streamTools, allCards } = liveProcessParts(streamingMessage, liveTools);

	const turnClass = !hasText && !hasThinking ? "omp-assistant-turn--compact" : "omp-assistant-turn";

	// Live read grouping (same predicate as the finalized path): consecutive
	// collapsible reads fold into one ReadGroupCard even mid-turn.
	const groupedLiveCards = (() => {
		const segments: Array<
			{ type: "group"; entries: ReadGroupEntry[] } | { type: "card"; card: (typeof allCards)[number] }
		> = [];
		let run: ReadGroupEntry[] = [];
		const flush = () => {
			if (run.length > 0) {
				segments.push({ type: "group", entries: run });
				run = [];
			}
		};
		for (const card of allCards) {
			const read = card.name === "read" ? collapsibleReadTarget(card.args) : null;
			if (read) {
				run.push({ callId: card.id, toolKey: card.id, ...read, args: card.args });
				continue;
			}
			flush();
			segments.push({ type: "card", card });
		}
		flush();
		// Keep the live shape identical to finalized `groupReadRows`: even one
		// collapsible read uses ReadGroupCard, preventing a card-type swap at
		// message_end.
		if (!segments.some(segment => segment.type === "group")) return null;
		return segments.map((segment, index) =>
			segment.type === "group" ? (
				<ReadGroupCard
					inset
					key={`rg-${segment.entries[0]?.callId ?? index}`}
					entries={segment.entries}
					runningIndicator="dot"
				/>
			) : (
				<ToolCard
					key={segment.card.id}
					toolCallId={segment.card.id}
					toolName={segment.card.name}
					args={segment.card.args}
					runningIndicator="dot"
				/>
			),
		);
	})();

	const toolCards = groupedLiveCards ?? (
		<>
			{toolCalls.map(block => (
				<ToolCard
					key={toolEntryKey(block)}
					toolCallId={toolEntryKey(block)}
					toolName={block.name}
					args={block.arguments}
					runningIndicator="dot"
				/>
			))}
			{streamTools.map(({ id, entry }) => (
				<ToolCard key={id} toolCallId={id} toolName={entry.toolName} args={entry.args} runningIndicator="dot" />
			))}
		</>
	);

	return (
		<div className={cx("omp-streaming-turn group flex px-6", turnClass)}>
			<div className="omp-transcript-content min-w-0">
				{/* streamingMessage.content only fills at message_end; mid-stream the
				    thinking deltas accumulate in the streamingThinking buffer, which
				    ReasoningRow reads itself when live. */}
				{hasThinking ? <ReasoningRow live /> : null}
				{toolCards}
				<StreamingText />
			</div>
		</div>
	);
});

/**
 * The reply that keeps its controls in view (Orca's latest response); earlier replies show theirs on hover. While a turn
 * works there is none: Orca hides the working turn's controls, so a reply finished before more work (or the previous
 * turn's) never keeps them in view over the one being written.
 */
export function latestResponseRow(rows: readonly HistoryRow[], working: boolean): HistoryRow | undefined {
	if (working) return undefined;
	return rows.findLast(
		row => row.kind === "message" && row.message.role === "assistant" && drawsMessageActions(row.message),
	);
}

/**
 * The message rows whose clock reads the same as the last clock drawn above them: they keep it in their action row.
 * A row that draws no clock (a tool-only reply, a card) is skipped, so the clock a reader last saw is the one compared.
 * The clock text carries the date off today, so the same minute on another day still shows.
 */
export function repeatedClockRows(rows: readonly HistoryRow[]): ReadonlySet<HistoryRow> {
	const repeated = new Set<HistoryRow>();
	let previous = "";
	for (const row of rows) {
		if (row.kind !== "message" || !drawsMessageActions(row.message)) continue;
		const clock = formatClock(row.message.timestamp);
		if (!clock) continue;
		if (clock === previous) repeated.add(row);
		previous = clock;
	}
	return repeated;
}

/**
 * Archived todo state rendered inline in the transcript where the change
 * happened (todo store history). Collapses to a one-line summary; expanding
 * shows the phase/task state at that time, read-only — the live dock card
 * above the composer carries the editable current list.
 */
const TodoSnapshotCard = memo(function TodoSnapshotCard({ entry }: { entry: TodoSnapshot }) {
	const t = useT();
	const [expanded, setExpanded] = useState(false);
	const total = entry.phases.reduce((n, phase) => n + phase.tasks.length, 0);
	const done = entry.phases.reduce(
		(n, phase) => n + phase.tasks.filter(task => task.status === "completed").length,
		0,
	);
	const cleared = total === 0;

	return (
		<div className="ml-(--sc-editorial-inset) mr-(--sc-editorial-edge) my-0.5">
			<DisclosureButton
				chevron={cleared ? "none" : "end"}
				chevronClassName="size-(--sc-icon-sm) text-(--sc-text-subtle)"
				className="min-h-7 min-w-0 rounded-(--sc-radius-sm) px-1.5 text-sc-sm text-(--sc-text-subtle) transition-colors duration-(--sc-duration-instant) hover:bg-(--sc-hover) hover:text-(--sc-text-secondary) aria-expanded:text-(--sc-text-secondary) disabled:hover:bg-transparent disabled:hover:text-(--sc-text-subtle)"
				disabled={cleared}
				inline
				onToggle={() => setExpanded(value => !value)}
				open={expanded}
			>
				<ListTodo aria-hidden className="size-(--sc-icon-sm) shrink-0" />
				<span className="truncate">{cleared ? t("todoSnapshot.cleared") : t("todoSnapshot.title")}</span>
				{!cleared && <span className="shrink-0 tabular-nums">{t("todoSnapshot.progress", { done, total })}</span>}
			</DisclosureButton>
			<Collapse className="flow-root" open={expanded && !cleared}>
				<div className="mt-0.5 mb-1 ml-(--sc-step-rule-inset) space-y-0.5 border-l border-(--sc-line) pl-3">
					{entry.phases.map((phase, phaseIndex) => (
						<div key={`${phase.name}-${phaseIndex}`}>
							{entry.phases.length > 1 && (
								<div className="py-0.5 text-sc-xs font-medium text-(--sc-text-muted)">{phase.name}</div>
							)}
							{phase.tasks.map((task, taskIndex) => (
								<div key={`${task.content}-${taskIndex}`} className="flex items-center gap-2 py-0.5 text-sc-sm">
									<span className="flex size-(--sc-icon-sm) shrink-0 items-center justify-center [&>svg]:size-(--sc-icon-sm)">
										<TodoStatusIcon status={task.status} />
									</span>
									<span className="sr-only">{t(TODO_STATUS_LABEL_KEY[task.status])}</span>
									<span
										className={cx(
											"min-w-0 flex-1 truncate",
											task.status === "completed" || task.status === "abandoned"
												? "text-(--sc-text-subtle) line-through"
												: "text-(--sc-text-secondary)",
										)}
										title={task.content}
									>
										{task.content}
									</span>
								</div>
							))}
						</div>
					))}
				</div>
			</Collapse>
		</div>
	);
});

export type { HistoryRow, Row, TimelineMarkerSeed } from "./chat-stream-utils";
// Re-export transcript helpers for consumers/tests that import them from ChatStream.
export {
	buildHistoryRowKeys,
	buildHistoryRows,
	buildTimelineMarkers,
	buildTranscriptRowKeys,
	claimRowEntrances,
	createRowEntranceState,
	hasStreamingTranscriptContent,
	liveWorkTail,
	mergeTodoSnapshots,
	nextTranscriptIdentity,
	ROW_ENTRANCE_TAIL_ROWS,
} from "./chat-stream-utils";
export { TurnStatusRow } from "./TranscriptLive";
export { shouldSuppressTranscriptContextMenu, TranscriptHistoryStatus, TranscriptSkeleton } from "./TranscriptStart";
export {
	buildConversationAnchors,
	conversationReadingRowIndex,
	findConversationAnchorIndex,
} from "./viewport/rail-anchors";
export {
	isTranscriptAtLiveEdge,
	LIVE_EDGE_SLACK_PX,
	scrollTranscriptToTail,
	shouldRePinTranscript,
} from "./viewport/scroll";

/**
 * "Show N earlier messages": the button leaves the transcript once they show, so keyboard focus moves to the
 * transcript's scroller (arrows and Page keys read on from there) instead of falling to the page.
 */
export function HistoryExpander({
	count,
	onOpen,
	scroller,
}: {
	count: number;
	onOpen: () => void;
	scroller: RefObject<HTMLElement | null>;
}) {
	const t = useT();
	return (
		<div className="omp-history-expander-row ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-2">
			<span aria-hidden className="h-(--sc-hairline) min-w-3 flex-1 bg-(--sc-line)" />
			<Button
				className="omp-history-expander"
				icon={<History />}
				onClick={() => {
					onOpen();
					scroller.current?.focus({ preventScroll: true });
				}}
				size="sm"
				variant="secondary"
			>
				{t("chat.compaction.showEarlier", { count })}
			</Button>
			<span aria-hidden className="h-(--sc-hairline) min-w-3 flex-1 bg-(--sc-line)" />
		</div>
	);
}
