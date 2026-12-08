import { createStore } from "zustand/vanilla";
import type { AgentMessage, AgentSessionEvent, MessagesPage, ReadGroupTarget } from "../../shared/rpc-types";
import { messageIdentity, sameDelivery, sameMessageContent } from "../lib/message-identity";
import { applyTurnMeterEvent, EMPTY_TURN_METER, type TurnMeter } from "../lib/turn-meter";
import { createScopedStoreHook } from "./session-runtime-context";
import { appendToGroup } from "./store-collections";

export interface MessagesStore {
	messages: AgentMessage[];
	/** Uncommitted local echo and message_end deliveries for the active run. */
	liveMessages: AgentMessage[];
	/**
	 * Messages appended by the most recent applyEvents/appendMessage call —
	 * the voice auto-speak watcher's clean signal: hydration/pagination
	 * replaces `messages` wholesale without touching this field, so watchers
	 * only ever see genuinely new finalized messages (never history).
	 */
	lastAppended: AgentMessage[];
	streamingMessage: AgentMessage | null;
	streamingText: string;
	/** Boundaries in the raw delta buffer, where a new reader-facing content block starts. */
	streamingTextBlocks: { index: number; start: number }[];
	streamingThinking: string;
	prevCursor: string | undefined;
	pageError: string | null;
	isLoadingPage: boolean;
	/**
	 * When the rows shown were written (ms) by a previous run's snapshot (`lib/transcript-snapshot.ts`), until the
	 * live page replaces them: the transcript shows a quiet "updating" hint and the older-history load waits.
	 */
	restoredAt: number | null;
	/**
	 * The `version` of the tail page these rows were last hydrated from (`MessagesPage.version`): the next hydration
	 * asks for the tail only if the transcript changed since (`ifVersion`). Null for seeded rows and an older host.
	 */
	tailVersion: string | null;
	/** Output-token meter for the running (or last) agent run; lib/turn-meter. */
	turnMeter: TurnMeter;
	/**
	 * Stock read metadata (gui-bridge stream-metadata.ts) by call id for the running turn's
	 * delivered messages, which carry none: transcripts and committed `agent_end` messages
	 * have it on the call itself. Read grouping falls back to it (lib/read-group.ts).
	 */
	readTargets: ReadonlyMap<string, ReadGroupTarget | null>;
	/**
	 * This window's echo still waiting for its delivery when the running run began (`agent_start`): the prompt
	 * that started it. A host that never delivers it (a provider CLI or direct API tab on a core before the bridge
	 * sent prompts) commits the reply alone; the echo then goes above it (`agent_end`), never below. Never on a
	 * shared tab: another viewer's prompt may have started the run while this window's echo waited.
	 */
	runPrompt: AgentMessage | null;
	/**
	 * A shared tab's run committed its reply without its prompt while this window's echo waited (a core before the
	 * bridge sent prompts): only the host's transcript says whose prompt started it and where the echo goes. The
	 * event loop reads it once (`takeTranscriptResync`) and hydrates the tab.
	 */
	transcriptResync: boolean;
	takeTranscriptResync: () => boolean;
	applyEvents: (events: AgentSessionEvent[]) => void;
	prependPage: (page: MessagesPage) => void;
	appendMessage: (message: AgentMessage) => void;
	removeMessage: (message: AgentMessage) => void;
	appendLiveMessage: (message: AgentMessage) => void;
	removeLiveMessage: (message: AgentMessage) => void;
	/** Clear partial assistant stream buffers without touching committed or live rows. */
	clearStreaming: () => void;
	/**
	 * Another window shows this tab too (multi-viewer). Its prompts are delivered here as user messages
	 * this window never echoed, so an echo is claimed only by the delivery with its own text.
	 */
	sharedTab: boolean;
	setSharedTab: (shared: boolean) => void;
	/**
	 * Texts this window sent on a shared tab without a local echo (a steer or follow-up): their deliveries
	 * are this window's own, not another viewer's (`appendLiveMessages`).
	 */
	ownSends: string[];
	noteOwnSend: (text: string) => void;
	/** Drop delivered live rows after an idle transcript hydrate; keep unsent local echo. */
	clearDeliveredLiveMessages: () => void;
	/**
	 * Apply a fetched committed transcript. In-flight stable rows are merged by
	 * mergeFetchedTranscript before this replacement. A stream the transcript
	 * already holds has ended; its buffers close.
	 */
	reconcileFetched: (fetched: AgentMessage[]) => void;
	reset: () => void;
}

export const EMPTY_MESSAGE_STREAM = {
	streamingMessage: null as AgentMessage | null,
	streamingText: "",
	streamingTextBlocks: [] as MessagesStore["streamingTextBlocks"],
	streamingThinking: "",
};

const initialState = {
	messages: [] as AgentMessage[],
	liveMessages: [] as AgentMessage[],
	lastAppended: [] as AgentMessage[],
	...EMPTY_MESSAGE_STREAM,
	prevCursor: undefined as string | undefined,
	pageError: null as string | null,
	isLoadingPage: false,
	restoredAt: null as number | null,
	tailVersion: null as string | null,
	turnMeter: EMPTY_TURN_METER,
	ownSends: [] as string[],
	readTargets: new Map() as ReadonlyMap<string, ReadGroupTarget | null>,
	runPrompt: null as AgentMessage | null,
	transcriptResync: false,
};

/**
 * The transcript's rows in order: committed messages, then this run's deliveries and waiting echoes. Rows keep
 * the host's order and are never sorted by `timestamp`, which another computer's clock wrote.
 */
export function transcriptRows(messages: AgentMessage[], liveMessages: AgentMessage[]): AgentMessage[] {
	return liveMessages.length === 0 ? messages : [...messages, ...liveMessages];
}

function isOptimisticUser(message: AgentMessage): boolean {
	return message.role === "user" && message.optimistic === true;
}

function isWaitingEcho(message: AgentMessage): boolean {
	return isOptimisticUser(message) && !message.optimisticDelivered;
}

/**
 * Whether `list` already holds the stock message a frame carries: a snapshot overtook the
 * frame, or the frame is a replay. Stream frames carry a partial, so `partial` matches the
 * identity alone; `message_end` carries the final message, which must match in content too.
 * A local echo still waiting for its delivery is not one.
 */
function holds(list: readonly AgentMessage[], message: AgentMessage, partial: boolean): boolean {
	const identity = messageIdentity(message);
	if (identity === undefined) return false;
	for (let index = list.length - 1; index >= 0; index--) {
		const entry = list[index];
		if (entry?.role !== message.role || entry.timestamp !== message.timestamp) continue;
		if (isOptimisticUser(entry) && !entry.optimisticDelivered) continue;
		if (partial ? messageIdentity(entry) === identity : sameDelivery(entry, message)) return true;
	}
	return false;
}

/** A committed prompt keeps the "from another viewer" mark its live delivery carried (a reload names the sender). */
function withViewerOrigins(committed: AgentMessage[], live: readonly AgentMessage[]): AgentMessage[] {
	const flagged = live.filter(message => message.fromOtherViewer);
	if (flagged.length === 0) return committed;
	return committed.map(message =>
		message.role === "user" &&
		!message.fromOtherViewer &&
		flagged.some(entry => userText(entry) === userText(message))
			? { ...message, fromOtherViewer: true }
			: message,
	);
}

/** The typed text of a user message: a string, or the text blocks of a block list (attachments are not text). */
function userText(message: AgentMessage): string {
	const { content } = message;
	if (typeof content === "string") return content;
	return (content ?? []).map(block => (block.type === "text" ? block.text : "")).join("");
}

/**
 * The delivery of a user message claims this window's oldest echo still waiting for it. On a tab no other
 * window shows, that is the next non-steering user message (the host may have expanded the text, so
 * nothing else is compared). On a shared tab another viewer's prompt can arrive first, so only the
 * delivery with the echo's own text claims it, steering or not (a window whose view of the run was a beat
 * behind echoed a prompt that the host queued as steering). A delivery nothing claims and this window did not
 * send (`ownSends`: texts it sent without an echo, e.g. a steer) is another viewer's prompt: it appends,
 * marked `fromOtherViewer`. `ownSends` is consumed in place.
 */
function appendLiveMessages(
	messages: AgentMessage[],
	delivered: AgentMessage[],
	shared: boolean,
	ownSends: string[],
): AgentMessage[] {
	let next = messages;
	for (const message of delivered) {
		const text = shared && message.role === "user" ? userText(message) : "";
		const waiting = (entry: AgentMessage) => isOptimisticUser(entry) && !entry.optimisticDelivered;
		const optimisticIndex =
			message.role !== "user"
				? -1
				: shared
					? next.findIndex(entry => waiting(entry) && userText(entry) === text)
					: message.steering
						? -1
						: next.findIndex(waiting);
		if (optimisticIndex >= 0) {
			const optimistic = next[optimisticIndex];
			next = [...next];
			next[optimisticIndex] = {
				...message,
				optimistic: true,
				optimisticDelivered: true,
				optimisticAfterEntryId: optimistic?.optimisticAfterEntryId,
			};
			continue;
		}
		const own = shared && message.role === "user" ? ownSends.indexOf(text) : -1;
		if (own >= 0) ownSends.splice(own, 1);
		const fromOther = shared && message.role === "user" && own < 0 && message.promptFrom === undefined;
		next = [...next, fromOther ? { ...message, fromOtherViewer: true } : message];
	}
	return next;
}

/** Match the delivered prompt after its anchor, without consuming an unrelated queued prompt. */
function optimisticUserWasCommitted(message: AgentMessage, fetched: AgentMessage[]): boolean {
	if (!isOptimisticUser(message) || message.optimisticAfterEntryId === undefined) return false;
	const anchorIndex =
		message.optimisticAfterEntryId === null
			? -1
			: fetched.findIndex(entry => entry.entryId === message.optimisticAfterEntryId);
	if (message.optimisticAfterEntryId !== null && anchorIndex < 0) return false;
	return fetched
		.slice(anchorIndex + 1)
		.some(entry => entry.entryId !== undefined && sameMessageContent(message, entry));
}

/**
 * Commits a run's messages: one already shown is replaced in place, and one not yet shown goes right after the
 * commit's message before it (the host commits a run as one block). A transcript read while a turn was being
 * replaced can hold the next prompt already, and the replaced turn's reply still goes under its own prompt, above
 * that next one. A commit whose first message is new appends. Each new message is added to `inserted`.
 */
function upsertCommittedMessages(
	current: AgentMessage[],
	committed: AgentMessage[],
	inserted: Set<AgentMessage>,
): AgentMessage[] {
	const persisted = committed.filter(message => message.entryId);
	if (persisted.length === 0) return current;
	const next = [...current];
	let previous = -1;
	for (const message of persisted) {
		const index = next.findIndex(entry => entry.entryId === message.entryId);
		if (index >= 0) {
			// A message this batch added and the batch commits again is still new.
			if (inserted.has(next[index])) inserted.add(message);
			next[index] = message;
			previous = index;
			continue;
		}
		const at = previous >= 0 ? previous + 1 : next.length;
		next.splice(at, 0, message);
		inserted.add(message);
		previous = at;
	}
	return next;
}

/**
 * Rows the host committed outside any run and delivered live (worker mail a non-stock lane shows as it arrives): no
 * `agent_end` names them, so the run that ends commits them where they came, before it or (arrived while it ran) after
 * it, instead of dropping them with its delivered live rows. Dropped, they left consecutive mail wakes with no row
 * between them until a reload (the owner's bot chat, 9 Dec 2026).
 */
function shownBetweenRuns(
	live: readonly AgentMessage[],
	committed: readonly AgentMessage[],
): { before: AgentMessage[]; after: AgentMessage[] } {
	const ids = new Set(committed.flatMap(message => (message.entryId ? [message.entryId] : [])));
	const shown = live.filter(message => message.role === "custom" && message.entryId && !ids.has(message.entryId));
	if (shown.length === 0) return { before: [], after: [] };
	const starts = committed.flatMap(message => (typeof message.timestamp === "number" ? [message.timestamp] : []));
	const runStart = starts.length > 0 ? Math.min(...starts) : Number.POSITIVE_INFINITY;
	return {
		before: shown.filter(message => typeof message.timestamp !== "number" || message.timestamp <= runStart),
		after: shown.filter(message => typeof message.timestamp === "number" && message.timestamp > runStart),
	};
}

/** Preserve only committed rows appended after a transcript request began. */
export function mergeFetchedTranscript(
	fetched: AgentMessage[],
	before: AgentMessage[],
	current: AgentMessage[],
): AgentMessage[] {
	const prefixIntact =
		current.length >= before.length &&
		before.every((message, index) => {
			const currentMessage = current[index];
			if (!currentMessage) return false;
			return message.entryId || currentMessage.entryId
				? message.entryId !== undefined && message.entryId === currentMessage.entryId
				: message === currentMessage;
		});
	if (!prefixIntact) return fetched;
	const fetchedIds = new Set(fetched.flatMap(message => (message.entryId ? [message.entryId] : [])));
	const tail = current
		.slice(before.length)
		.filter(message =>
			message.entryId
				? !fetchedIds.has(message.entryId)
				: isOptimisticUser(message) && !optimisticUserWasCommitted(message, fetched),
		);
	return tail.length === 0 ? fetched : [...fetched, ...tail];
}

export const createMessagesStore = () =>
	createStore<MessagesStore>()((set, get) => ({
		...initialState,
		sharedTab: false,
		setSharedTab: shared => set(state => (state.sharedTab === shared ? state : { sharedTab: shared })),
		takeTranscriptResync: () => {
			if (!get().transcriptResync) return false;
			set({ transcriptResync: false });
			return true;
		},
		noteOwnSend: text => set(state => ({ ownSends: [...state.ownSends.slice(-31), text] })),
		applyEvents: events => {
			const state = get();
			const ownSends = [...state.ownSends];
			let {
				messages,
				liveMessages,
				streamingMessage,
				streamingText,
				streamingTextBlocks,
				streamingThinking,
				turnMeter,
				readTargets,
				runPrompt,
			} = state;
			function resetStream(message: AgentMessage | null) {
				streamingMessage = message;
				streamingText = "";
				streamingTextBlocks = EMPTY_MESSAGE_STREAM.streamingTextBlocks;
				streamingThinking = "";
			}
			let transcriptResync = false;
			const inserted = new Set<AgentMessage>();
			const now = Date.now();
			for (const event of events) {
				// A frame for a message that already ended changes nothing: neither the rows,
				// the stream nor the meter (a late frame behind a snapshot, or a replay). Nor
				// does a replayed start of the message streaming now.
				const streamingThis =
					(event.type === "message_start" || event.type === "message_update" || event.type === "message_end") &&
					streamingMessage !== null &&
					streamingMessage.timestamp === event.message.timestamp;
				let redelivered = false;
				if (event.type === "message_end") {
					redelivered = holds(messages, event.message, false) || holds(liveMessages, event.message, false);
				} else if (
					(event.type === "message_start" || event.type === "message_update") &&
					event.message.role === "assistant"
				) {
					redelivered = streamingThis
						? event.type === "message_start"
						: holds(messages, event.message, true) || holds(liveMessages, event.message, true);
				}
				if (redelivered) {
					// A snapshot's copy overtook the end of the stream shown here: that stream closes.
					if (event.type === "message_end" && streamingThis) {
						turnMeter = applyTurnMeterEvent(turnMeter, event, now);
						resetStream(null);
					}
					continue;
				}
				turnMeter = applyTurnMeterEvent(turnMeter, event, now);
				switch (event.type) {
					case "read_group_metadata": {
						const known = readTargets.get(event.toolCallId);
						const same =
							readTargets.has(event.toolCallId) &&
							known?.path === event.target?.path &&
							known?.selector === event.target?.selector;
						if (!same) readTargets = new Map(readTargets).set(event.toolCallId, event.target);
						break;
					}
					case "message_start":
						// Only assistant messages stream. Other deliveries are atomic.
						if (event.message.role !== "assistant") break;
						resetStream(event.message);
						break;
					case "message_update": {
						const update = event.assistantMessageEvent;
						const partial = event.message;
						// An update that carries the whole message (main sends one first to each
						// window, and again after a paired page missed pushes: sidecar-pool
						// `resnapshotWindow`) is the truth so far: a tab that sat in the background
						// never saw this message's message_start (another message's buffer goes),
						// a page that lost its link missed deltas in the middle (a snapshot longer
						// than the buffer fills the gap; it can only grow). The snapshot already
						// holds this update's delta, so the buffers are seeded from it instead, and
						// a snapshot of this message no longer than the buffer (a replayed frame) was
						// consumed already: its delta is not added again. A snapshot without text
						// carries nothing to compare, and its delta is applied as usual.
						if (partial.role === "assistant" && Array.isArray(partial.content)) {
							let text = "";
							let thinking = "";
							const blocks: MessagesStore["streamingTextBlocks"] = [];
							for (const [index, block] of partial.content.entries()) {
								if (block.type === "text" || (block.type === "thinking" && block.narration)) {
									blocks.push({ index, start: text.length });
									text += block.type === "text" ? block.text : block.thinking;
								} else if (block.type === "thinking") thinking += block.thinking;
							}
							const other = streamingMessage === null || streamingMessage.timestamp !== partial.timestamp;
							// A thinking block that closed as narration is the reply from then on: the snapshot moves it.
							if (
								other ||
								update.type === "thinking_end" ||
								text.length + thinking.length > streamingText.length + streamingThinking.length
							) {
								streamingMessage = { ...partial, content: [] };
								streamingText = text;
								streamingTextBlocks = blocks;
								streamingThinking = thinking;
								break;
							}
							if (text.length + thinking.length > 0) break;
						}
						if (update.type === "text_delta") {
							if (streamingTextBlocks.at(-1)?.index !== update.contentIndex) {
								streamingTextBlocks = [
									...streamingTextBlocks,
									{ index: update.contentIndex, start: streamingText.length },
								];
							}
							streamingText += update.delta;
						} else if (update.type === "thinking_delta") streamingThinking += update.delta;
						else if (update.type === "thinking_end") {
							// Stock knows a block is narration only when it closes (pi-ai `ThinkingContent.narration`); the
							// slimmer keeps that block: what streamed as thinking is said to the person, and shows as the reply.
							const closed = update.partial?.content;
							const block = Array.isArray(closed) ? closed[update.contentIndex] : undefined;
							if (block?.type === "thinking" && block.narration && streamingThinking.endsWith(block.thinking)) {
								streamingThinking = streamingThinking.slice(
									0,
									streamingThinking.length - block.thinking.length,
								);
								streamingTextBlocks = [
									...streamingTextBlocks,
									{ index: update.contentIndex, start: streamingText.length },
								];
								streamingText += block.thinking;
							}
						}
						break;
					}
					case "message_end":
						liveMessages = appendLiveMessages(liveMessages, [event.message], state.sharedTab, ownSends);
						if (event.message.role === "assistant") {
							resetStream(null);
						}
						break;
					case "agent_start":
						runPrompt = state.sharedTab ? null : (liveMessages.find(isWaitingEcho) ?? null);
						break;
					case "agent_end":
						if (event.messages) {
							const committed = withViewerOrigins(event.messages, liveMessages);
							const shown = shownBetweenRuns(liveMessages, committed);
							messages = upsertCommittedMessages(messages, shown.before, inserted);
							const before = messages.length;
							messages = upsertCommittedMessages(messages, committed, inserted);
							messages = upsertCommittedMessages(messages, shown.after, inserted);
							// The run's prompt goes above its reply even when the host never delivered it.
							const prompt =
								runPrompt !== null &&
								liveMessages.includes(runPrompt) &&
								!committed.some(message => message.role === "user") &&
								committed.some(message => message.entryId) &&
								!optimisticUserWasCommitted(runPrompt, messages)
									? runPrompt
									: null;
							if (prompt) {
								const delivered = { ...prompt, optimisticDelivered: true };
								inserted.add(delivered);
								messages = [...messages.slice(0, before), delivered, ...messages.slice(before)];
							}
							if (
								state.sharedTab &&
								committed.some(message => message.entryId) &&
								!committed.some(message => message.role === "user") &&
								liveMessages.some(isWaitingEcho)
							)
								transcriptResync = true;
							if (committed.some(message => message.entryId)) {
								// A prompt queued locally after this run ended is not part of its commit.
								liveMessages = liveMessages.filter(
									message =>
										message !== prompt &&
										isWaitingEcho(message) &&
										!optimisticUserWasCommitted(message, messages),
								);
								// The committed messages carry their read metadata themselves.
								if (readTargets.size > 0) readTargets = new Map();
							}
						}
						resetStream(null);
						runPrompt = null;
						break;
				}
			}
			if (
				messages === state.messages &&
				liveMessages === state.liveMessages &&
				streamingMessage === state.streamingMessage &&
				streamingTextBlocks === state.streamingTextBlocks &&
				streamingText === state.streamingText &&
				streamingThinking === state.streamingThinking &&
				turnMeter === state.turnMeter &&
				readTargets === state.readTargets &&
				runPrompt === state.runPrompt &&
				!transcriptResync
			)
				return;
			// Preserve wire order above; publish only once per presentation frame.
			const appended = inserted.size === 0 ? [] : messages.filter(message => inserted.has(message));
			set({
				messages,
				liveMessages,
				streamingMessage,
				streamingText,
				streamingTextBlocks,
				streamingThinking,
				turnMeter,
				readTargets,
				runPrompt,
				...(transcriptResync ? { transcriptResync } : {}),
				...(ownSends.length === state.ownSends.length ? {} : { ownSends }),
				...(appended.length > 0 ? { lastAppended: appended } : {}),
			});
		},
		prependPage: page =>
			set(state => {
				const ids = new Set(state.messages.flatMap(message => (message.entryId ? [message.entryId] : [])));
				const older = page.messages.filter(message => {
					if (!message.entryId) return !state.messages.includes(message);
					if (ids.has(message.entryId)) return false;
					ids.add(message.entryId);
					return true;
				});
				return {
					messages: [...older, ...state.messages],
					prevCursor: page.prevCursor,
					isLoadingPage: false,
					pageError: null,
				};
			}),
		appendMessage: message => set(s => ({ messages: [...s.messages, message], lastAppended: [message] })),
		/** Drop a locally appended placeholder (e.g. the composer's running-eval bubble) by identity. */
		removeMessage: message =>
			set(s => {
				const messages = s.messages.filter(entry => entry !== message);
				return messages.length === s.messages.length ? s : { messages };
			}),
		appendLiveMessage: message => set(s => ({ liveMessages: [...s.liveMessages, message] })),
		removeLiveMessage: message => set(s => ({ liveMessages: s.liveMessages.filter(entry => entry !== message) })),
		clearStreaming: () => set(EMPTY_MESSAGE_STREAM),
		clearDeliveredLiveMessages: () =>
			set(s => ({
				liveMessages: s.liveMessages.filter(message => isOptimisticUser(message) && !message.optimisticDelivered),
			})),
		reconcileFetched: fetched => {
			const state = get();
			const committedByIdentity = new Map<string, AgentMessage[]>();
			for (const message of fetched) {
				const identity = messageIdentity(message);
				if (!message.entryId || !identity) continue;
				appendToGroup(committedByIdentity, identity, message);
			}
			const liveMessages = state.liveMessages.filter(message => {
				const identity = messageIdentity(message);
				const matches = identity ? committedByIdentity.get(identity) : undefined;
				const index = matches?.findIndex(entry => sameMessageContent(message, entry)) ?? -1;
				if (index >= 0) {
					matches?.splice(index, 1);
					return false;
				}
				return !optimisticUserWasCommitted(message, fetched);
			});
			// A tab that sat in the background heard neither the end of the reply it last saw streaming nor anything
			// after it: the transcript holds that reply now, and its text left in the buffers would show a second time
			// under the run's live card until the next reply streams (the owner's report, 6 Nov 2026).
			const streamEnded = state.streamingMessage !== null && holds(fetched, state.streamingMessage, true);
			const messagesUnchanged =
				fetched.length === state.messages.length &&
				fetched.every((message, index) => message === state.messages[index]);
			if (messagesUnchanged && liveMessages.length === state.liveMessages.length && !streamEnded) return;
			set({
				messages: fetched,
				liveMessages: liveMessages.length === state.liveMessages.length ? state.liveMessages : liveMessages,
				...(streamEnded ? EMPTY_MESSAGE_STREAM : {}),
			});
		},
		reset: () => set(initialState),
	}));

const defaultMessagesStore = createMessagesStore();
export const useMessagesStore = createScopedStoreHook("messages", defaultMessagesStore);
