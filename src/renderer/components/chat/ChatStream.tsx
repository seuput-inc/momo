import { type Range, useVirtualizer, type Virtualizer } from "@tanstack/react-virtual";
import {
	BookOpen,
	Bug,
	CirclePause,
	Code2,
	History,
	Languages,
	Lightbulb,
	ListTodo,
	PenLine,
	SearchCode,
	Sparkles,
	WifiOff,
} from "lucide-react";
import {
	lazy,
	memo,
	type MouseEvent as ReactMouseEvent,
	type RefObject,
	Suspense,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { shallow } from "zustand/vanilla/shallow";
import type { AgentMessage, MessagesPage, SidecarStatus } from "../../../shared/rpc-types";
import { hydrateTabSession, loadOlderTranscript } from "../../hooks/session-hydration";
import { useBotHomeName } from "../../hooks/use-bot-home-name";
import { currentShellMode } from "../../hooks/use-shell-mode";
import { compactionRunningKey } from "../../lib/compaction-action";
import { useDisplayPreference } from "../../lib/display-preferences";
import { cx, formatClock, formatDuration, formatElapsed } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { prewarmMarkdown } from "../../lib/markdown";
import { abortActiveTurn, describeTurnError, isRenderableMessageText } from "../../lib/messages";
import { useNowTick } from "../../lib/now-tick";
import { pointerFocusMark } from "../../lib/pointer-focus";
import { collapsibleReadTarget, groupReadRows, type ReadGroupEntry } from "../../lib/read-group";
import { renderableTail } from "../../lib/streaming-markdown";
import { useTabRpc } from "../../lib/tab-rpc";
import { summarizeMessagesUsage } from "../../lib/turn-meter";
import { chromePlatform } from "../../lib/window-chrome";
import { useFirstRunStore } from "../../stores/first-run";
import { type MessagesStore, transcriptRows, useMessagesStore } from "../../stores/messages";
import { useHostView } from "../../stores/remote";
import { type TranscriptView, useSessionStore } from "../../stores/session";
import { useRuntimeTabId, useSessionRuntime } from "../../stores/session-runtime-context";
import { useActiveTabKind, useAwaitingConnection, useCutOff, useResuming, useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { type TodoSnapshot, useTodoStore } from "../../stores/todo";
import { type ToolEntry, toolEntryKey, useToolsStore } from "../../stores/tools";
import { useUiStore } from "../../stores/ui";
import { webRuntime } from "../../web/runtime";
import { Button, Card, Collapse, DisclosureButton, Kbd, SettingInfo, Skeleton, Spinner } from "../common";
import { createGalleryRows, GalleryRowsContext } from "../common/gallery-rows";
import { FirstRunSetupSlot, useFirstRunActive } from "../onboarding/FirstRunSlot";
import { ReadGroupCard } from "../tools/renderers/ReadGroupCard";
import { ToolCard } from "../tools/ToolCard";
import { BotCardsInRun, RunBotCards, useBotChat } from "./bots/bot-card-kind";
import {
	compactBotHistory,
	hasStreamingReply,
	quietMarker,
	streamingReplyText,
	withoutBareNoReply,
} from "./bots/quiet-turns";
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
import { ExecutionGroup, WorkFrame } from "./ExecutionGroup";
import { withoutPendingVisualDirectiveTail } from "./inline-visual-directive";
import { createStageCall, StageCallContext, WorkCardPending } from "./LiveStepPeek";
import { drawsMessageActions, MessageBubble } from "./MessageBubble";
import { type MailWork, MailWorkProvider, mailWorkFolds } from "./mail-work";
import { installPaneKeys } from "./pane-keys";
import { ReasoningRow } from "./reasoning/ReasoningRow";
import { StreamingText } from "./StreamingText";
import { FoldedReminders } from "./TodoReminderNote";
import { TurnEndAnnouncer } from "./TurnEndAnnouncer";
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
import { messageTimestampMs } from "./work/work-turn";

/** Selection-to-quote popover over the transcript (Wave A3, Orca parity), loaded off the first screen. */
const SelectionQuotePopover = lazy(() => import("./SelectionQuotePopover"));
/** A bot's Slack thread chat's mirror bar (`bots/SlackThreadBar.tsx`), loaded only in a bot's chat. */
const SlackThreadBar = lazy(() => import("../bots/SlackThreadBar"));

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

/** Statuses whose session reads its transcript by itself. One that ended or waits for the person has its own banner. */
const HISTORY_COMES: ReadonlySet<SidecarStatus> = new Set(["ready", "asleep", "restarting"]);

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
	// Primitive-valued selector over the small live set: only the boolean this
	// row set cares about may re-render the whole transcript window.
	const hasLiveToolsForStream = useToolsStore(s => {
		if (!streamingMessage) return false;
		const streamStart = messageTimestampMs(streamingMessage);
		for (const entry of s.liveTools.values()) {
			if (entry.startTime >= streamStart) return true;
		}
		return false;
	});
	const isStreaming = useSessionStore(s => s.isStreaming);
	// TurnStatusRow reads the actual retry, compaction and wait details itself.
	const awaitingModel = useSessionStore(s => s.awaitingModelSince != null);
	const retryingOrCompacting = useSessionStore(s => s.retryInfo != null || s.compactionInfo != null);
	const awaitingConnection = useAwaitingConnection();
	const resuming = useResuming();
	const status = useSessionStore(s => s.status);
	const sessionId = useSessionStore(s => s.sessionId);
	// Shared agent compaction preference and GUI-local transcript detail.
	const collapseCompacted = useDisplayPreference("collapseCompacted");
	const transcriptDetail = useUiStore(s => s.transcriptDetail);
	const switchPending = useSessionStore(s => s.switchPending);
	// A tab that opens a session file that exists has history coming: its empty start is not "a new chat".
	const knownSession = useTabsStore(state => {
		const tab = state.tabs.find(entry => entry.id === tabId);
		return Boolean(tab?.sessionPath ?? tab?.pendingSessionPath);
	});
	// Nor does it look like one while its transcript is still being read (#996). A new session has a file too as soon as
	// its omp is up; nobody wrote to it, so its start screen waits for nothing.
	const historyRead = useMessagesStore(s => s.historyRead);
	const historyPending =
		useTabsStore(state => {
			const tab = state.tabs.find(entry => entry.id === tabId);
			return Boolean(tab?.pendingSessionPath || (tab?.sessionPath && !tab.unstarted && !tab.placeholder));
		}) && !historyRead;
	const shownEmpty = knownSession && displayMessages.length === 0;
	useEffect(() => {
		if (!shownEmpty || !tabId) return;
		// A diagnostic line only: a chunk that fails to load loses the line, never the pane.
		import("../../hooks/empty-transcript-probe").then(
			probe => probe.reportEmptyTranscript(tabId),
			() => {},
		);
	}, [shownEmpty, tabId]);
	const savedView = useSessionStore(s => s.transcriptView);
	const saveView = useSessionStore(s => s.saveTranscriptView);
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
	const showStatusRow =
		awaitingConnection !== null ||
		resuming !== null ||
		(cutOff && !isStreaming) ||
		retryingOrCompacting ||
		(isStreaming && awaitingModel && !hasStreamedContent) ||
		// Between turns, the sessions this one opened still at work: what each is doing.
		(!isStreaming && childrenAtWork);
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
					if (room > 0) canvas.style.paddingBottom = `${room}px`;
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

	const STARTERS = [
		{ icon: Code2, title: t("chat.starter.understand.title"), prompt: t("chat.starter.understand.prompt") },
		{ icon: Bug, title: t("chat.starter.fix.title"), prompt: t("chat.starter.fix.prompt") },
		{ icon: Sparkles, title: t("chat.starter.build.title"), prompt: t("chat.starter.build.prompt") },
		{ icon: SearchCode, title: t("chat.starter.review.title"), prompt: t("chat.starter.review.prompt") },
	] as const;
	const CHAT_STARTERS = [
		{ icon: BookOpen, title: t("chat.starter.explain.title"), prompt: t("chat.starter.explain.prompt") },
		{ icon: PenLine, title: t("chat.starter.draft.title"), prompt: t("chat.starter.draft.prompt") },
		{ icon: Lightbulb, title: t("chat.starter.brainstorm.title"), prompt: t("chat.starter.brainstorm.prompt") },
		{ icon: Languages, title: t("chat.starter.translate.title"), prompt: t("chat.starter.translate.prompt") },
	] as const;
	/** Chat tabs get a conversation-oriented empty state (agent starters assume a project). */
	const isChat = useActiveTabKind() === "chat";
	const starters = isChat ? CHAT_STARTERS : STARTERS;
	// Provider setup is window-wide. It belongs to ordinary empty sessions, including when the
	// person switches to a bot on a different host with its own accounts.
	const firstRunActive = useFirstRunActive() && !homeName;
	const firstRunOpen = useFirstRunStore(state => state.phase) !== "idle" && !homeName;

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
	const virtualizer = useVirtualizer({
		count: rows.length,
		paddingEnd: 8, // --sc-space-2; include the composer gap in tail-following and restored measurements.
		initialOffset: restoreView?.pinned ? 0 : (restoreView?.scrollOffset ?? 0),
		initialMeasurementsCache: restoredLayout,
		getItemKey,
		// The reader's gesture is the only thing that may move the viewport away from
		// the tail, so the virtualizer never anchors on its own: an end anchor
		// reconciles on every measurement, and one of those reconciliations landing in
		// the same frame as a wheel-up drags the reader back to the live edge. Tail
		// following is the explicit, gesture-vetoed effect below instead, and the
		// render that prepends a history page anchors itself (below this hook).
		anchorTo: "start",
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
	const shownKeys = shownRowsRef.current.keys;
	const regrown = shownKeys.length > 0 && shownKeys !== rowKeys && shownKeys[0] !== rowKeys[0];
	if ((tailStartPendingRef.current || regrown) && rows.length > 0) {
		tailStartPendingRef.current = false;
		if (pinnedRef.current) {
			virtualizer.scrollOffset = Math.max(0, virtualizer.getTotalSize() - (virtualizer.scrollRect?.height ?? 0));
			tailRangedRef.current = true;
		}
	}
	const totalSize = virtualizer.getTotalSize();
	const virtualItems = virtualizer.getVirtualItems();
	// The rendered height takes over from the padding that stood in for it.
	useLayoutEffect(() => {
		canvasHeightRef.current = totalSize;
		const canvas = canvasRef.current;
		if (canvas?.style.paddingBottom) canvas.style.paddingBottom = "";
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
			saveView(takeView());
			release();
		};
	}, [tabId, sessionId, saveView, virtualizer]);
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
			prependAnchorRef.current = null;
			contentAnchorRef.current = null;
			restoredAnchor.current = true;
			setPinned(false);
			gestureAnchorRef.current = null;
			gestureTowardTailRef.current = towardTail;
		},
		[setPinned],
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
	useEffect(() => {
		if (lastPinNonce.current === pinNonce) return;
		lastPinNonce.current = pinNonce;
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
			<div className="omp-transcript-editorial relative min-h-0 flex-1 bg-transparent">
				<TurnEndAnnouncer />
				{botChat && tabId ? (
					<Suspense fallback={null}>
						<SlackThreadBar tabId={tabId} />
					</Suspense>
				) : null}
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
						updating={restoredAt !== null || switchPending !== null}
					/>
					{(status === "starting"
						? knownSession
						: historyPending && !pageError && !firstRunActive && !isStreaming && HISTORY_COMES.has(status)) &&
						!firstRunOpen &&
						rows.length === 0 &&
						!switchPending && <TranscriptSkeleton />}
					{/* An open first-run step stays up while omp starts (right after machine setup installed it): its
				    providers fill in when the session is ready. */}
					{(status !== "starting" || firstRunOpen) &&
						rows.length === 0 &&
						!isStreaming &&
						!switchPending &&
						firstRunActive && <FirstRunSetupSlot />}
					{(status !== "starting" || (!knownSession && !firstRunOpen)) &&
						rows.length === 0 &&
						!isStreaming &&
						!switchPending &&
						!(pageError && knownSession) &&
						!historyPending &&
						!firstRunActive && (
							// `safe`: taller than a short pane, plain centring spilled
							// the top over the scroller's edge, out of reach, and left a sliver of the logo under the strip.
							<div className="omp-empty-canvas flex min-h-full flex-col justify-center-safe py-6">
								<div className="omp-empty-head flex flex-col items-center gap-3 text-center">
									<h1 className="text-sc-md font-medium text-(--sc-text)">
										{homeName
											? t("bots.chats.homeOf", { name: homeName })
											: t(isChat ? "chat.empty.title.chat" : "chat.empty.title")}
									</h1>
								</div>
								{/* Cards in a row stretch to one height, and their content centres in it: pinned to the top, a
							    one-line card beside a two-line one (English) kept ~25 px of empty bottom. */}
								{!homeName && (
									<div className="omp-starter-grid mt-6 grid grid-cols-2 gap-2.5 max-sm:grid-cols-1">
										{starters.map(({ icon: Icon, title, prompt }) => (
											<Card
												as="button"
												key={title}
												onClick={() =>
													window.dispatchEvent(
														new CustomEvent("omp:fill-composer", { detail: { text: prompt, tabId } }),
													)
												}
												className="omp-starter-card group"
												padding="md"
												radius="lg"
											>
												<span className="omp-starter-icon">
													<Icon aria-hidden className="size-(--sc-icon-sm)" />
												</span>
												<span className="min-w-0">
													<span className="block text-sc-md font-medium text-(--sc-text)">{title}</span>
													<span className="omp-starter-description mt-0.5 line-clamp-2 text-sc-sm text-(--sc-text-muted)">
														{prompt}
													</span>
												</span>
											</Card>
										))}
									</div>
								)}
							</div>
						)}
					<div
						ref={canvasRef}
						className="omp-transcript-canvas"
						style={{ boxSizing: "content-box", height: totalSize, position: "relative", width: "100%" }}
					>
						{/* The rows' containing block keeps one size: the canvas height changes with every
					    measurement and page, and as the rows' containing block it laid every mounted
					    row out again each time. */}
						<div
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
													<TurnStatusRow attached={liveTail} />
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
				<Suspense fallback={null}>
					<SelectionQuotePopover rootRef={parentRef} tabId={tabId} />
				</Suspense>
				<ConversationNavigator
					activeIndex={activeConversationIndex}
					anchors={conversationAnchors}
					onNavigate={jumpToConversation}
					onReaderScroll={handleRailReaderScroll}
					railRef={railWake.railRef}
					scrollRef={parentRef}
				/>
			</div>
		</GalleryRowsContext.Provider>
	);
}

/** Stable "nothing live" set for rows that don't watch the tools store. */
const NO_LIVE_TOOLS: ReadonlyMap<string, ToolEntry> = new Map();

/**
 * The streaming message's work so far. `streamingMessage.content` only fills
 * at message_end; mid-stream the live tool calls accumulate in the tools
 * store's live set (toolcall_delta → pending while args stream,
 * tool_execution_start → running), so those entries count too. Entries from
 * before this stream started (hydrated history that never finished) are
 * excluded by start time.
 */
function liveProcessParts(streamingMessage: AgentMessage, liveTools: ReadonlyMap<string, ToolEntry>) {
	const content = Array.isArray(streamingMessage.content) ? streamingMessage.content : [];
	const toolCalls = content.filter(block => block.type === "toolCall");
	const streamStart = messageTimestampMs(streamingMessage);
	const contentIds = new Set(toolCalls.map(block => toolEntryKey(block)));
	const streamTools: Array<{ id: string; entry: ToolEntry }> = [];
	for (const [id, entry] of liveTools) {
		if (contentIds.has(id)) continue;
		if (entry.startTime < streamStart) continue;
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

/** A work row's turn frame; the pending card takes the same one so the run fills it in place. */
const WORK_TURN_CLASS =
	"omp-process-turn ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) pt-(--sc-prompt-gap) pb-0.5";

/** The in-flight reply's row before message_end: nothing finalized yet, its work is all live. */
export const STREAMING_WORK_ROW: Extract<HistoryRow, { kind: "process" }> = {
	kind: "process",
	messages: [],
	stepCount: 0,
	failedEvents: 0,
	toolCallIds: [],
	toolNames: [],
};

// The first visible reply mounts with its text. StreamingText holds back a bare numbered
// list marker or an unfinished visual directive, even though either can contain letters or digits.
function showsReplyText(state: MessagesStore): boolean {
	if (!state.streamingMessage) return false;
	if (!/^\s*(?:\d|::)/.test(state.streamingText)) return hasStreamingReply(state);
	const text = streamingReplyText(state);
	// Only the last line can be held back. Avoid rescanning a growing numbered list on each delta.
	const newline = text.indexOf("\n");
	if (newline >= 0 && isRenderableMessageText(text.slice(0, newline))) return true;
	return isRenderableMessageText(withoutPendingVisualDirectiveTail(renderableTail(text)));
}

/** The in-flight reply's text as its own answer turn, where its finalized answer row lands. */
function StreamingReply() {
	return (
		<div className="omp-streaming-turn omp-assistant-turn group flex px-6">
			<div className="omp-transcript-content min-w-0">
				<StreamingText />
			</div>
		</div>
	);
}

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
	const liveTools = useToolsStore(s => (live && streamingMessage ? s.liveTools : NO_LIVE_TOOLS));
	const liveCards = useMemo(
		() => (streamingMessage ? liveProcessParts(streamingMessage, liveTools).allCards : []),
		[streamingMessage, liveTools],
	);
	const known = new Set(row.toolCallIds);
	const toolCallIds =
		liveCards.length === 0
			? row.toolCallIds
			: [...row.toolCallIds, ...liveCards.map(card => card.id).filter(id => !known.has(id))];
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
	// Live-set subscription is intentional here: this ONE live row renders
	// every pending/running card. Per-row isolation lives in ToolCard.
	const liveTools = useToolsStore(s => (transcriptDetail === "full" ? s.liveTools : NO_LIVE_TOOLS));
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
 * Live status row for the windows where the agent is busy but the transcript
 * has nothing to show yet — the GUI counterpart of the TUI's loader line:
 *
 * - retry: `Retrying (a/b) in Ns…` for the auto-retry delay/attempt window,
 *   with the humanized reason ("Can't connect") and the raw failure detail.
 *   Enhancement over the TUI: N counts down live instead of freezing at the
 *   initial delay.
 * - compaction: what is happening to the conversation in plain words and
 *   how long it has run ("Summarizing the conversation so far · 42s"), with
 *   the why, what stays and how long the last one took behind its (i).
 * - waiting: between turn_start and the first streamed event, only a
 *   spinner — on the turn's last work row when there is one (`attached`, so
 *   this row renders nothing), else in place of the reply about to stream.
 *
 * Retry and compaction carry the Esc interrupt hint (App routes Esc →
 * rpc.abort), matching the TUI's `[esc]` / `(esc to cancel)` suffixes; retry
 * also offers recovery: change model, or stop the response.
 */
export function TurnStatusRow({ attached = false }: { attached?: boolean }) {
	const t = useT();
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const retryInfo = useSessionStore(s => s.retryInfo);
	const compactionInfo = useSessionStore(s => s.compactionInfo);
	const awaitingConnection = useAwaitingConnection();
	const resuming = useResuming();
	const cutOff = useCutOff();
	const waitHost = useHostView(useTabsStore(s => s.tabs.find(tab => tab.id === awaitingConnection)?.device));
	const awaitingModelSince = useSessionStore(s => s.awaitingModelSince);
	const now = Date.now();
	// The shared once-a-second clock, only while a compaction runs: its elapsed time.
	const compactingNow = useNowTick(compactionInfo != null);
	const compactionRuns = useSessionStore(s => s.compactionRuns);
	// Clock for the retry countdown only; it never runs for a model wait (the row
	// is mounted for the whole session).
	const [, setNowTick] = useState(0);
	useEffect(() => {
		if (!retryInfo) return;
		const timer = setTimeout(() => setNowTick(tick => tick + 1), 1000);
		return () => clearTimeout(timer);
	});

	let text: string;
	let reason: string | null = null;
	let detail: string | null = null;
	let elapsed = "";
	let about: string | null = null;
	let announcement: string;

	// A turn that ended on a network error while offline (or just after a wake) is not a failure:
	// main (or the paired host running the tab) continues it once the connection is back, and this
	// is the only thing to say meanwhile.
	if (awaitingConnection !== null) {
		// A paired host's tab waits for the host's connection, not this computer's (turn-resume.ts).
		const waitText = waitHost ? t("chat.connectionWaitHost", { device: waitHost.name }) : t("chat.connectionWait");
		return (
			<div
				className="omp-status-turn flex flex-col gap-1.5 ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-4 text-sc-md text-(--sc-text-muted)"
				data-connection-wait
			>
				<span aria-atomic="true" aria-live="polite" className="sr-only" role="status">
					{waitText}
				</span>
				<div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
					<WifiOff aria-hidden className="size-(--sc-icon-sm) shrink-0" />
					<span className="text-(--sc-text-secondary)">{waitText}</span>
				</div>
				<div className="flex flex-wrap items-center gap-2 ps-6">
					<Button
						onClick={() => {
							window.omp.resume
								.cancelWait(awaitingConnection)
								.catch((cause: unknown) =>
									toastError({ title: t("chat.connectionWaitCancelFailed"), error: cause }),
								);
						}}
						size="sm"
						variant="ghost"
					>
						{t("common.cancel")}
					</Button>
				</div>
			</div>
		);
	}
	// A relaunch continues this tab's interrupted work (main's turn-resume): one calm row, the only resume
	// indicator (no toast), with the Stop the old toast offered; the turn's own rows replace it once it starts.
	if (resuming) {
		const resumeText = t("chat.resuming");
		return (
			<div
				className="omp-status-turn flex flex-wrap items-center gap-x-2.5 gap-y-1 ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-4 text-sc-md text-(--sc-text-muted)"
				data-resuming
			>
				<span aria-atomic="true" aria-live="polite" className="sr-only" role="status">
					{resumeText}
				</span>
				<History aria-hidden className="size-(--sc-icon-sm) shrink-0" />
				<span className="text-(--sc-text-secondary)">{resumeText}</span>
				<Button
					onClick={() => {
						window.omp.resume
							.stop(resuming)
							.catch((cause: unknown) => toastError({ title: t("chat.resumingStopFailed"), error: cause }));
					}}
					size="sm"
					variant="ghost"
				>
					{t("input.abort")}
				</Button>
			</div>
		);
	}
	// A cut-off turn that did not go on by itself (automatic continuation off, an omp that kept dying, continuing
	// failed): the person decides. Continue runs the continuation main would have run; Dismiss leaves it cut.
	if (cutOff && !retryInfo && !compactionInfo) {
		const cutText = t(`chat.cutOff.${cutOff.cutOff}`);
		const failed = (cause: unknown) => toastError({ title: t("chat.cutOff.failedAction"), error: cause });
		return (
			<div
				className="omp-status-turn flex flex-wrap items-center gap-x-2.5 gap-y-1 ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-4 text-sc-md text-(--sc-text-muted)"
				data-cut-off={cutOff.cutOff}
			>
				<span aria-atomic="true" aria-live="polite" className="sr-only" role="status">
					{cutText}
				</span>
				<CirclePause aria-hidden className="size-(--sc-icon-sm) shrink-0" />
				<span className="text-(--sc-text-secondary)">{cutText}</span>
				<Button
					data-cut-off-continue
					onClick={() => {
						window.omp.resume.continueCut(cutOff.tabId).catch(failed);
					}}
					size="sm"
					variant="secondary"
				>
					{t("chat.cutOff.continue")}
				</Button>
				<Button
					onClick={() => {
						window.omp.resume.dismissCut(cutOff.tabId).catch(failed);
					}}
					size="sm"
					variant="ghost"
				>
					{t("chat.cutOff.dismiss")}
				</Button>
			</div>
		);
	}
	if (retryInfo) {
		const remainingSeconds = Math.max(0, Math.ceil((retryInfo.startedAt + retryInfo.delayMs - now) / 1000));
		text =
			remainingSeconds >= 60
				? t("chat.retry.scheduled", {
						attempt: retryInfo.attempt,
						maxAttempts: retryInfo.maxAttempts,
						time: formatClock(retryInfo.startedAt + retryInfo.delayMs),
					})
				: remainingSeconds > 0
					? t("chat.retry.pending", {
							attempt: retryInfo.attempt,
							maxAttempts: retryInfo.maxAttempts,
							seconds: remainingSeconds,
						})
					: t("chat.retry.inflight", { attempt: retryInfo.attempt, maxAttempts: retryInfo.maxAttempts });
		const cause = describeTurnError(retryInfo.errorMessage);
		reason = cause.kind === "unknown" ? null : t(cause.titleKey);
		detail = retryInfo.errorMessage || null;
		announcement = t("chat.retry.inflight", { attempt: retryInfo.attempt, maxAttempts: retryInfo.maxAttempts });
	} else if (compactionInfo?.cancelling) {
		text = t("chat.compaction.cancelling");
		announcement = text;
	} else if (compactionInfo) {
		const kind = compactionRunningKey(compactionInfo.action);
		const what = t(kind);
		elapsed = formatElapsed(compactingNow - compactionInfo.startedAt);
		text = elapsed ? what : `${what}…`;
		// Announced once: the ticking time stays out of the live region.
		announcement = `${what}…`;
		// A manual /compact (`compact`) and stock's automatic one (`context-full`, `remote`) are the same kind of pass.
		const last = compactionRuns.findLast(run => compactionRunningKey(run.action) === kind);
		about = [
			compactionInfo.reason === "manual" ? null : t("chat.compaction.detail.auto"),
			t("chat.compaction.detail.kept"),
			last
				? t("chat.compaction.detail.lastTook", { duration: formatDuration(last.endedAt - last.startedAt) })
				: null,
		]
			.filter(Boolean)
			.join(" ");
	} else if (awaitingModelSince != null) {
		if (attached) return null;
		// Keep the pending line in the same frame as the first live step.
		return (
			<div className={WORK_TURN_CLASS} data-awaiting-card>
				<span aria-atomic="true" aria-live="polite" className="sr-only" role="status">
					{t("chat.awaitingModel.announcement")}
				</span>
				<WorkFrame data-state="running">
					<WorkCardPending />
				</WorkFrame>
			</div>
		);
	} else {
		return null;
	}

	return (
		<div
			className="omp-status-turn flex flex-col gap-1.5 ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-4 text-sc-md text-(--sc-text-muted)"
			data-compaction-status={compactionInfo && !retryInfo ? "" : undefined}
		>
			<span aria-atomic="true" aria-live="polite" className="sr-only" role="status">
				{announcement}
			</span>
			<div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
				<span aria-hidden className="flex size-(--sc-icon-sm) shrink-0 items-center justify-center">
					<Spinner size="sm" />
				</span>
				<span className="text-(--sc-text-secondary)">{text}</span>
				{elapsed ? (
					<span className="tabular-nums" data-compaction-elapsed>
						· {elapsed}
					</span>
				) : null}
				{about ? <SettingInfo label={t("chat.compaction.about")} text={about} /> : null}
				{reason ? <span>· {reason}</span> : null}
				{compactionInfo?.cancelling ? null : (
					<span className="flex items-center gap-1.5 text-sc-sm text-(--sc-text-subtle)">
						<Kbd shortcut="Esc" />
						{t("chat.interruptHint")}
					</span>
				)}
			</div>
			{detail ? (
				<div className="max-w-full truncate ps-6 text-sc-xs text-(--sc-text-subtle)" title={detail}>
					{detail}
				</div>
			) : null}
			{compactionInfo?.reason === "manual" && !retryInfo ? (
				<div className="flex flex-wrap items-center gap-2 ps-6">
					<Button
						disabled={compactionInfo.cancelling === true}
						onClick={() => void abortActiveTurn(rpc, tabId, "status-row")}
						size="sm"
						variant="ghost"
					>
						{t("common.cancel")}
					</Button>
				</div>
			) : null}
			{retryInfo ? (
				<div className="flex flex-wrap items-center gap-2 ps-6">
					<Button onClick={() => useUiStore.getState().openModelPicker()} size="sm" variant="secondary">
						{t("turnError.action.changeModel")}
					</Button>
					<Button onClick={() => void abortActiveTurn(rpc, tabId, "status-row")} size="sm" variant="ghost">
						{t("chat.status.stop")}
					</Button>
				</div>
			) : null}
		</div>
	);
}

/**
 * The message rows whose clock reads the same as the last clock drawn above them: they keep it in their action row.
 * A row that draws no clock (a tool-only reply, a card) is skipped, so the clock a reader last saw is the one compared.
 * The clock text carries the date off today, so the same minute on another day still shows.
 */
/**
 * Suppress WebKit's default "Inspect Element" context menu on chat transcripts in production native macOS desktop
 * builds while keeping paired web browser Copy menus, Momo's own child context menus (`defaultPrevented`),
 * editable controls, and dev builds intact.
 */
export function shouldSuppressTranscriptContextMenu(
	event: { defaultPrevented: boolean; target: EventTarget | null },
	isProd = Boolean((import.meta as ImportMeta & { env?: { PROD?: boolean } }).env?.PROD),
	isNativeWebKit = webRuntime() === null && chromePlatform() === "darwin",
): boolean {
	if (!isProd || !isNativeWebKit || event.defaultPrevented) return false;
	const el = event.target as Element | null;
	return !el?.closest?.('input,textarea,[contenteditable="true"],[contenteditable=""]');
}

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

/**
 * Quiet notes over the top of the transcript, never a spinner and never in the flow (nothing moves when one comes or
 * goes): `updating` is the last known rows waiting for the live read (hidden for its first 0.7 s, so a fast read
 * shows nothing), `loading` the older page streaming in above the viewport, and the failure with Retry (an alert, so
 * a screen reader hears it).
 */
export function TranscriptHistoryStatus({
	loading,
	error,
	onRetry,
	updating = false,
}: {
	loading: boolean;
	error: string | null;
	onRetry: () => void;
	updating?: boolean;
}) {
	const t = useT();
	if (!loading && !error && !updating) return null;
	return (
		<div
			data-testid="transcript-history-status"
			role={error ? "alert" : "status"}
			className={cx(
				"pointer-events-none absolute inset-x-0 top-0 z-10 flex items-center justify-center gap-2 py-1.5 text-sc-xs text-(--sc-text-muted)",
				// An older page and an update both wait 0.7 s before they show (no-loading-screens.md): a fast one never flashes.
				!error && "omp-updating-hint",
			)}
		>
			{error ? (
				// On its own surface: it lies over the first row (the failed page's place), and bare text there read as
				// part of the message under it (the owner's Windows PC, 4 Nov 2026).
				<span className="pointer-events-auto flex items-center gap-2 rounded-(--sc-radius-full) border border-(--sc-line) bg-(--sc-surface-popover) py-1 pr-1 pl-3 shadow-(--sc-shadow-sm)">
					<span>{t("chat.history.failed")}</span>
					<Button size="sm" onClick={onRetry}>
						{t("common.retry")}
					</Button>
				</span>
			) : (
				<span className="rounded-(--sc-radius-full) bg-(--sc-surface-elevated) px-2.5 py-0.5">
					{loading ? t("chat.history.loading") : t("chat.history.updating")}
				</span>
			)}
		</div>
	);
}

/**
 * What an existing session's transcript looks like before anything of it is known (a first visit to it on this
 * device): the same column, a prompt and a reply's lines per turn. Still; it is replaced by the rows in place.
 */
export function TranscriptSkeleton() {
	const t = useT();
	return (
		<div
			aria-label={t("chat.history.loading")}
			className="mx-auto flex w-full flex-col gap-8 px-(--sc-column-pad) pt-10"
			data-testid="transcript-skeleton"
			role="status"
			style={{ maxWidth: "calc(var(--sc-column-reading) + 2 * var(--sc-column-pad))" }}
		>
			{[
				[34, [92, 78, 52]],
				[48, [96, 88, 70, 38]],
				[28, [90, 64]],
			].map(([prompt, lines], turn) => (
				<div aria-hidden className="flex flex-col gap-3" key={turn}>
					<Skeleton className="ml-auto h-9 rounded-(--sc-radius-lg)" style={{ width: `${prompt}%` }} />
					<div className="flex flex-col gap-2">
						{(lines as number[]).map((width, line) => (
							<Skeleton className="h-3" key={line} style={{ width: `${width}%` }} />
						))}
					</div>
				</div>
			))}
		</div>
	);
}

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
