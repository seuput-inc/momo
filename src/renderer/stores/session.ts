import type { VirtualItem } from "@tanstack/react-virtual";
import { createStore } from "zustand/vanilla";
import type { CheckoutPeers } from "../../../resources/gui-bridge/modes/checkout-peers-contracts";
import type { NextPromptState, NextPromptUnavailable } from "../../../resources/gui-bridge/modes/next-prompt-contracts";
import type { ContextUsage, RpcSessionState, SidecarRestartProgress, SidecarStatus } from "../../shared/rpc-types";
import type { CompactionRun } from "../lib/compaction-action";
import { createScopedStoreHook } from "./session-runtime-context";

export interface TranscriptView {
	sessionId: string;
	pinned: boolean;
	preCompactionOpen: boolean;
	expandedProcessKeys: Set<string>;
	scrollOffset: number;
	anchorKey?: string;
	anchorOffset: number;
	measurements: VirtualItem[];
	/** The last finalized row the person had when the transcript closed: the "New" line goes after it on return. */
	seenKey?: string;
}

export interface SessionStore {
	switchPending: { fromId: string; toId: string } | null;
	setSwitchPending: (pending: { fromId: string; toId: string } | null) => void;
	/** Live event revision; a delayed snapshot cannot overwrite a newer lifecycle transition. */
	eventVersion: number;
	/** Host tab run readings received; they supersede the foreground bit, not the rest of an in-flight get_state. */
	runStatusVersion: number;
	transcriptView: TranscriptView | null;
	saveTranscriptView: (view: TranscriptView) => void;
	/** Bumped when the transcript must snap back to the live edge (the user just
	 * sent a message). Per-tab stores, so a tab switch can't strand another pane. */
	transcriptPinNonce: number;
	pinTranscriptToBottom: () => void;
	prepareTranscriptPin: () => () => void;
	cancelTranscriptPin: () => void;
	sessionId: string;
	sessionName: string | null;
	/** The automatic title beside a title the person set (`SessionInfo.autoTitle`); null when there is none. */
	autoTitle: string | null;
	sessionFile: string | null;
	cwd: string;
	sidecarError: string | null;
	/** Crash-loop progress carried by the status behind `sidecarError`: non-null
	 * while the sidecar is respawning itself, and on the terminal error once the
	 * attempts run out. Null for renderer-detected health failures. */
	sidecarRestart: SidecarRestartProgress | null;
	/** The error is a session another omp still holds: the tab opens it by itself once that omp lets go. */
	sidecarHeld: boolean;
	/** The omp is still starting past `START_SLOW_MS`, waited for; `sidecarError` is its stderr tail ("" when none). */
	sidecarSlow: boolean;
	sidecarNeedsAccount: boolean;
	/** The banner was dismissed by the user. A new diagnostic — or the sidecar
	 * coming back — clears it; the one that was closed stays hidden. */
	sidecarDismissed: boolean;
	isStreaming: boolean;
	isCompacting: boolean;
	/** Client clock (Date.now()) of the current turn_start while no assistant
	 * message has begun streaming — drives the chat's pending-model indicator
	 * so a stalled provider request is visibly alive instead of dead air. */
	awaitingModelSince: number | null;
	/** Live auto-retry window (auto_retry_start → auto_retry_end): drives the
	 * inline retry row with a live countdown. `startedAt` is the client clock
	 * at event time so the countdown survives re-renders. */
	retryInfo: { attempt: number; maxAttempts: number; delayMs: number; errorMessage: string; startedAt: number } | null;
	/** Live compaction window: auto (auto_compaction_start → auto_compaction_end) carries the TUI
	 * loader's reason/action for the inline status row; `manual` is a /compact (`compact`) or
	 * handoff (`handoff`), either one this window started (`local`, held for as long as its request
	 * runs) or one stock announced (`manual_compaction_start` → `_end`: another window, a paired
	 * device, the phone, an agent), and `cancelling` once the reader stopped it. `startedAt` is the
	 * client clock when it opened: the row's elapsed time. `ended`: the backend already said its end, the request's
	 * answer is due. */
	compactionInfo: {
		reason: "threshold" | "overflow" | "idle" | "incomplete" | "manual";
		action: string;
		cancelling?: boolean;
		local?: boolean;
		ended?: boolean;
		startedAt: number;
	} | null;
	/** The compactions of this session this window watched run to their end, oldest first: the finished
	 * card's duration and the row's "last time" (`lib/compaction-action.ts`). */
	compactionRuns: CompactionRun[];
	status: SidecarStatus;
	contextUsage: ContextUsage | null;
	/** Whether the tab's backend compacts when the person asks. */
	canCompact: boolean;
	/** Identity of the latest native usage notification applied, including a compaction that cleared the reading. */
	nativeUsageUpdate: { sessionId: string } | null;
	/** Bumped every time a get_state snapshot actually carries fresh context
	 * usage. Cost displays pace their refetch on this instead of on message
	 * appends, so spend that arrives without a new transcript entry (subagent
	 * billing, another window on the same session) still gets picked up. */
	statsPulse: number;
	messageCount: number;
	queuedMessageCount: number;
	/** Whether a prewalk model switch is armed and waiting for the first edit/write. */
	prewalkArmed: boolean;
	agentsPaused: boolean;
	agentsPausedAt: number | null;
	goal: { objective?: string } | null;
	goalState: { status?: string } | null;
	/** The built-in prompt suggestions' state of this tab's bridge (next_prompt_config frames,
	 * hydrated via get_next_prompt). null = not reported / unsupported omp: the legacy widget path stays. */
	nextPrompt: NextPromptState | null;
	/** Why the last suggestion request failed (next_prompt_update unavailable); cleared by the next ready. */
	nextPromptUnavailable: { reason: NextPromptUnavailable; detail?: string } | null;
	/** The other live sessions in this tab's worktree or repository, null while it works alone (`checkout_peers`
	 * frames, hydrated via get_checkout_peers): the work board's "same checkout" row. */
	checkoutPeers: CheckoutPeers | null;
	setFromState: (state: RpcSessionState) => void;
	setStatus: (status: SidecarStatus, cwd: string) => void;
	setSidecarError: (
		error: string | null,
		restart?: SidecarRestartProgress | null,
		held?: boolean,
		slow?: boolean,
		needsAccount?: boolean,
	) => void;
	clearSidecarError: () => void;
	dismissSidecarBanner: () => void;
	reset: () => void;
}

const initialState = {
	switchPending: null as { fromId: string; toId: string } | null,
	eventVersion: 0,
	runStatusVersion: 0,
	transcriptView: null as TranscriptView | null,
	transcriptPinNonce: 0,
	sessionId: "",
	sessionName: null,
	autoTitle: null as string | null,
	sessionFile: null,
	cwd: "",
	sidecarError: null as string | null,
	sidecarRestart: null as SidecarRestartProgress | null,
	sidecarHeld: false,
	sidecarSlow: false,
	sidecarNeedsAccount: false,
	sidecarDismissed: false,
	isStreaming: false,
	isCompacting: false,
	awaitingModelSince: null,
	retryInfo: null,
	compactionInfo: null,
	compactionRuns: [] as CompactionRun[],
	status: "starting" as SidecarStatus,
	contextUsage: null,
	canCompact: true,
	nativeUsageUpdate: null,
	statsPulse: 0,
	messageCount: 0,
	queuedMessageCount: 0,
	prewalkArmed: false,
	agentsPaused: false,
	agentsPausedAt: null,
	goal: null,
	goalState: null,
	nextPrompt: null,
	nextPromptUnavailable: null,
	checkoutPeers: null as CheckoutPeers | null,
};

/**
 * The composer modes a `get_state` snapshot reports that no session event
 * carries: the prewalk arm and the agents pause gate change only
 * through a snapshot or the GUI's own command replies, so events that landed
 * while the snapshot was in flight cannot have outdated them.
 */
export function snapshotModeState(
	state: RpcSessionState,
): Pick<SessionStore, "prewalkArmed" | "agentsPaused" | "agentsPausedAt"> {
	return {
		prewalkArmed: state.prewalkArmed ?? false,
		agentsPaused: state.agentsPaused ?? false,
		agentsPausedAt: state.agentsPausedAt ?? null,
	};
}

// Keep reader gestures off the store's notification path, even during a long touch drag.
function transcriptPins(pinTranscriptToBottom: () => void) {
	let revision = 0;
	return {
		pinTranscriptToBottom,
		prepareTranscriptPin: () => {
			const send = ++revision;
			return () => {
				if (send === revision) pinTranscriptToBottom();
			};
		},
		cancelTranscriptPin: () => {
			revision++;
		},
	};
}

export const createSessionStore = () =>
	createStore<SessionStore>()((set, get) => ({
		...initialState,
		setSidecarError: (error, restart = null, held = false, slow = false, needsAccount = false) =>
			set({
				sidecarError: error,
				sidecarRestart: restart,
				sidecarHeld: held,
				sidecarSlow: slow,
				sidecarNeedsAccount: needsAccount,
				sidecarDismissed: false,
			}),
		clearSidecarError: () =>
			set({
				sidecarError: null,
				sidecarRestart: null,
				sidecarHeld: false,
				sidecarSlow: false,
				sidecarNeedsAccount: false,
				sidecarDismissed: false,
			}),
		dismissSidecarBanner: () => set({ sidecarDismissed: true }),
		setSwitchPending: switchPending => set({ switchPending }),
		saveTranscriptView: transcriptView => set({ transcriptView }),
		...transcriptPins(() => set(state => ({ transcriptPinNonce: state.transcriptPinNonce + 1 }))),
		setFromState: state =>
			set({
				sessionId: state.sessionId,
				// Sessions whose auto-title never ran carry an empty title slot on
				// disk; normalize "" to null so the TitleBar falls through to the
				// session-list title/first message instead of rendering blank.
				sessionName: state.sessionName || null,
				// A snapshot does not carry it: it stays while the same session holds it.
				autoTitle: get().sessionId === state.sessionId ? get().autoTitle : null,
				sessionFile: state.sessionFile ?? null,
				cwd: state.cwd,
				isStreaming: state.isStreaming,
				isCompacting: state.isCompacting,
				// The end events that clear these rows can be missed (the tab was
				// in the background); an idle snapshot proves the window closed.
				...(state.isStreaming ? {} : { retryInfo: null, awaitingModelSince: null }),
				...(state.isCompacting ? {} : { compactionInfo: null }),
				contextUsage: state.contextUsage ?? null,
				canCompact: state.turnState?.capabilities?.compact !== "unsupported",
				messageCount: state.messageCount,
				queuedMessageCount: state.queuedMessageCount,
				...snapshotModeState(state),
			}),
		setStatus: (status, cwd) => set({ status, cwd }),
		reset: () => set(initialState),
	}));

const defaultSessionStore = createSessionStore();
export const useSessionStore = createScopedStoreHook("session", defaultSessionStore);
