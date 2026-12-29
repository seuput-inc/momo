import { createStore } from "zustand/vanilla";
import type {
	AgentMessage,
	AgentSessionEvent,
	ImageContent,
	MessagesPage,
	ReadGroupTarget,
} from "../../shared/rpc-types";
import { messageIdentity, sameDelivery, sameMessageContent } from "../lib/message-identity";
import { samePromptPictures } from "../lib/prompt-images";
import { withoutLaneWrappers } from "../lib/prompt-text";
import { retainReplyFields, retainReplyMetadata } from "../lib/reply-metadata";
import { applyTurnMeterEvent, EMPTY_TURN_METER, type TurnMeter } from "../lib/turn-meter";
import { createScopedStoreHook } from "./session-runtime-context";

export interface MessagesStore {
	/** Loaded rows of the previous account. Display only, outside this session's journal and cursors. */
	handoff: AgentMessage[];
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
	/** Number of journal rows before the oldest loaded page, when the host supplied its position. */
	historyStart: number | undefined;
	/**
	 * A read of the transcript answered since this store was last emptied: no rows then means a conversation without
	 * messages. Until it did (or `pageError` says it failed), no rows says nothing about a session that has a file.
	 */
	historyRead: boolean;
	/** A paired re-attach still owes a tail read, even if this tab read its history before the link dropped. */
	reattachPending: boolean;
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
	 * Prompts this window sent on a shared tab without a local echo (an explicit follow-up): their deliveries
	 * are this window's own, not another viewer's (`recordDelivery`).
	 */
	ownSends: AgentMessage[];
	noteOwnSend: (text: string, images?: ImageContent[], id?: string) => AgentMessage;
	forgetOwnSend: (pending: AgentMessage) => void;
	/** Drop delivered live rows after an idle transcript hydrate; keep unsent local echo. */
	clearDeliveredLiveMessages: () => void;
	/**
	 * Apply a fetched committed transcript. In-flight stable rows are merged by
	 * mergeFetchedTranscript before this replacement. A stream the transcript
	 * already holds has ended; its buffers close.
	 */
	reconcileFetched: (fetched: AgentMessage[], hasOlder?: boolean) => void;
	reset: () => void;
}

/**
 * The rows shown are only what a seed or this run's events put there: no read of the transcript landed under them, so
 * more may lie above. They wait for the live page (`restoredAt`), or its read failed and is still owed.
 */
export const showsUnreadRows = (state: Pick<MessagesStore, "historyRead" | "messages" | "restoredAt">): boolean =>
	state.restoredAt !== null || (!state.historyRead && state.messages.length > 0);

export const EMPTY_MESSAGE_STREAM = {
	streamingMessage: null as AgentMessage | null,
	streamingText: "",
	streamingTextBlocks: [] as MessagesStore["streamingTextBlocks"],
	streamingThinking: "",
};

const initialState = {
	handoff: [] as AgentMessage[],
	messages: [] as AgentMessage[],
	liveMessages: [] as AgentMessage[],
	lastAppended: [] as AgentMessage[],
	...EMPTY_MESSAGE_STREAM,
	prevCursor: undefined as string | undefined,
	pageError: null as string | null,
	isLoadingPage: false,
	restoredAt: null as number | null,
	tailVersion: null as string | null,
	historyStart: undefined as number | undefined,
	historyRead: false,
	reattachPending: false,
	turnMeter: EMPTY_TURN_METER,
	ownSends: [] as AgentMessage[],
	readTargets: new Map() as ReadonlyMap<string, ReadGroupTarget | null>,
	runPrompt: null as AgentMessage | null,
	transcriptResync: false,
};

/**
 * The transcript's rows in order: committed messages, then this run's deliveries and waiting echoes. Rows keep
 * the host's order and are never sorted by `timestamp`, which another computer's clock wrote.
 */
export function transcriptRows(
	messages: AgentMessage[],
	liveMessages: AgentMessage[],
	handoff?: AgentMessage[],
): AgentMessage[] {
	if (handoff?.length) return [...handoff, ...messages, ...liveMessages];
	return liveMessages.length === 0 ? messages : [...messages, ...liveMessages];
}

function isOptimisticUser(message: AgentMessage): boolean {
	return message.role === "user" && message.optimistic === true;
}

export function isWaitingEcho(message: AgentMessage): boolean {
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
		if (entry?.role !== message.role || (!message.id && entry.timestamp !== message.timestamp)) continue;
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
		message.role === "user" && !message.fromOtherViewer && holds(flagged, message, false)
			? { ...message, fromOtherViewer: true }
			: message,
	);
}

/** The typed text of a user message: a string, or the text blocks of a block list (attachments are not text). */
export function userText(message: AgentMessage): string {
	const { content } = message;
	if (typeof content === "string") return content;
	return (content ?? []).map(block => (block.type === "text" ? block.text : "")).join("");
}

/** The same anchor protects a visible prompt and an explicit follow-up from older copies of their text. */
export function promptEcho(state: MessagesStore, text: string, images: ImageContent[], steering = false): AgentMessage {
	return {
		role: "user",
		content: [{ type: "text", text }, ...images],
		timestamp: Date.now(),
		optimistic: true,
		...(steering && { steering: true }),
		optimisticAfterEntryId:
			state.liveMessages.findLast(entry => entry.entryId)?.entryId ??
			state.messages.findLast(entry => entry.entryId)?.entryId ??
			null,
	};
}

// Key the receipt by the exact object the reducer claims. Removing an echo on a
// rejection, a reset or a tab switch must never be mistaken for a host receipt.
// An RPC reply ends the receipt wait, but the queue reservation must still
// hear a later transcript echo. An outbox retry replaces only its own listener.
const deliveries = {
	receipt: new WeakMap<AgentMessage, () => void>(),
	queue: new WeakMap<AgentMessage, () => void>(),
};

export function onPromptDelivery(
	pending: AgentMessage,
	receive: () => void,
	kind: keyof typeof deliveries = "receipt",
): () => void {
	const listeners = deliveries[kind];
	listeners.set(pending, receive);
	return () => {
		if (listeners.get(pending) === receive) listeners.delete(pending);
	};
}

export function confirmPromptDelivery(pending: AgentMessage): void {
	for (const listeners of Object.values(deliveries)) {
		const receive = listeners.get(pending);
		listeners.delete(pending);
		receive?.();
	}
}

function matchesPrompt(echo: AgentMessage, delivered: AgentMessage): boolean {
	const text = userText(delivered);
	const typed = userText(echo);
	return (typed === text || typed === withoutLaneWrappers(text)) && samePromptPictures(echo, delivered);
}

/** Stock may deliver a steer as a new turn, with no steering flag. */
function recordDelivery(
	messages: AgentMessage[],
	message: AgentMessage,
	shared: boolean,
	ownSends: AgentMessage[],
): AgentMessage {
	if (message.role !== "user") {
		messages.push(message);
		return message;
	}
	let index = messages.findIndex(entry => isWaitingEcho(entry) && matchesPrompt(entry, message));
	// A private tab's opening prompt can be expanded by the host.
	if (index < 0 && !shared && !message.steering && !message.promptFrom && !message.fromOtherViewer)
		index = messages.findIndex(
			entry => isWaitingEcho(entry) && !entry.steering && samePromptPictures(entry, message),
		);
	if (index >= 0) {
		confirmPromptDelivery(messages[index]);
		messages[index] = {
			...message,
			optimistic: true,
			optimisticDelivered: true,
			optimisticAfterEntryId: messages[index]?.optimisticAfterEntryId,
		};
		return messages[index];
	}
	const own = ownSends.findIndex(entry => matchesPrompt(entry, message));
	if (own >= 0) {
		confirmPromptDelivery(ownSends[own]);
		ownSends.splice(own, 1);
	}
	const fromOther = shared && own < 0 && message.promptFrom === undefined;
	const delivered: AgentMessage = fromOther ? { ...message, fromOtherViewer: true } : message;
	messages.push(delivered);
	return delivered;
}

/** Match the delivered prompt after its anchor, without consuming an unrelated queued prompt. */
export function optimisticUserWasCommitted(
	message: AgentMessage,
	fetched: AgentMessage[],
	previousTail?: AgentMessage[],
	claim?: (entry: AgentMessage, id: string) => boolean,
): boolean {
	if (!isOptimisticUser(message) || message.optimisticAfterEntryId === undefined) return false;
	const anchorIndex =
		message.optimisticAfterEntryId === null
			? -1
			: fetched.findIndex(entry => entry.entryId === message.optimisticAfterEntryId);
	// A screenshot can take the entire page budget. If the echo followed the last row we held
	// and the new tail starts beyond it, compare its pictures only against newly seen rows.
	const clipped = message.optimisticAfterEntryId !== null && anchorIndex < 0;
	if (
		clipped &&
		(previousTail?.at(-1)?.entryId !== message.optimisticAfterEntryId ||
			!Array.isArray(message.content) ||
			!message.content.some(block => block.type === "image"))
	)
		return false;
	for (let i = anchorIndex + 1; i < fetched.length; i++) {
		const entry = fetched[i];
		if (entry.entryId === undefined || entry.role !== "user") continue;
		if (clipped && previousTail?.some(old => old.entryId === entry.entryId)) continue;
		if (isWaitingEcho(message) ? matchesPrompt(message, entry) : sameMessageContent(message, entry)) {
			if (claim && !claim(entry, entry.entryId)) continue;
			return true;
		}
	}
	return false;
}

/** A host row can settle just one local send even when two drafts were identical. */
function stillWaiting(fetched: AgentMessage[], previous: AgentMessage[], live: AgentMessage[], hasOlder = false) {
	const claimed = new Set<string>();
	const claim = (entry: AgentMessage, id: string) => {
		if (claimed.has(id) || previous.some(old => old.entryId === id) || holds(live, entry, false)) return false;
		claimed.add(id);
		return true;
	};
	return (message: AgentMessage) => {
		if (
			!optimisticUserWasCommitted(
				message,
				fetched,
				hasOlder ? previous : undefined,
				isWaitingEcho(message) ? claim : undefined,
			)
		)
			return true;
		confirmPromptDelivery(message);
		return false;
	};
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
	// Index only this commit's ids. A transcript can contain two copies of an id; replace the first.
	const positions = new Map<string, number>();
	for (const { entryId } of committed) if (entryId) positions.set(entryId, -1);
	if (!positions.size) return current;
	const next = [...current];
	for (const [index, { entryId }] of current.entries()) {
		if (entryId && positions.get(entryId) === -1) positions.set(entryId, index);
	}
	// Appending and replacing need no reordering. For an insertion in the middle, keep successor
	// indices so later inserts never shift the suffix or invalidate the positions above.
	let following: number[] | undefined;
	let previous = -1;
	for (const message of committed) {
		if (!message.entryId) continue;
		const index = positions.get(message.entryId) ?? -1;
		if (index >= 0) {
			const replacement = retainReplyFields(message, next[index]);
			if (inserted.has(next[index])) inserted.add(replacement);
			next[index] = replacement;
			previous = index;
			continue;
		}
		const at = next.length;
		if (previous >= 0 && (following || previous + 1 < at)) {
			following ??= next.map((_, i) => (i + 1 < at ? i + 1 : -1));
			following[at] = following[previous];
			following[previous] = at;
		}
		next.push(message);
		positions.set(message.entryId, at);
		inserted.add(message);
		previous = at;
	}
	if (!following) return next;
	const ordered: AgentMessage[] = [];
	for (let i = 0; i >= 0; i = following[i]) ordered.push(next[i]);
	return ordered;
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
	let runStart = Number.POSITIVE_INFINITY;
	for (const message of committed)
		if (typeof message.timestamp === "number") runStart = Math.min(runStart, message.timestamp);
	return {
		before: shown.filter(message => typeof message.timestamp !== "number" || message.timestamp <= runStart),
		after: shown.filter(message => typeof message.timestamp === "number" && message.timestamp > runStart),
	};
}

/**
 * Preserve only committed rows appended after a transcript request began, where the host has them. A row the page
 * lacks goes right under the row before it that the page holds. With no such row, it goes above the first page row the
 * host wrote after it (a later commit's row, or one delivered live since: `live`), because the page began below it: a
 * tail page that a large prompt cut short at the prompt that replaced a turn whose end landed during the read (the
 * owner's Antigravity bot chat, 15 Dec 2026: the stopped turn showed under the next prompt and its answer). Otherwise
 * the page was read before the row was written, and it goes under the page.
 */
export function mergeFetchedTranscript(
	fetched: AgentMessage[],
	before: AgentMessage[],
	current: AgentMessage[],
	live: readonly AgentMessage[] = [],
): AgentMessage[] {
	// Only rows appended while the request was in flight can survive outside the returned page.
	if (current.length <= before.length) return fetched;
	const prefixIntact = before.every((message, index) => {
		const currentMessage = current[index];
		if (!currentMessage) return false;
		return message.entryId || currentMessage.entryId
			? message.entryId !== undefined && message.entryId === currentMessage.entryId
			: message === currentMessage;
	});
	if (!prefixIntact) return fetched;
	const fetchedIds = new Set(fetched.flatMap(message => (message.entryId ? [message.entryId] : [])));
	const added = current.slice(before.length);
	const kept = (message: AgentMessage) =>
		message.entryId
			? !fetchedIds.has(message.entryId)
			: isOptimisticUser(message) && !optimisticUserWasCommitted(message, fetched);
	if (!added.some(kept)) return fetched;
	const merged = [...fetched];
	const leading: AgentMessage[] = [];
	const newer = new Set(live.flatMap(message => (message.entryId ? [message.entryId] : [])));
	let at = -1;
	for (const message of added) {
		if (message.entryId && fetchedIds.has(message.entryId)) {
			newer.add(message.entryId);
			at = merged.findIndex(entry => entry.entryId === message.entryId);
		} else if (!kept(message)) continue;
		else if (at >= 0) merged.splice(++at, 0, message);
		else leading.push(message);
	}
	if (leading.length === 0) return merged;
	const above = merged.findIndex(entry => entry.entryId !== undefined && newer.has(entry.entryId));
	return above < 0 ? [...merged, ...leading] : [...merged.slice(0, above), ...leading, ...merged.slice(above)];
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
		noteOwnSend: (text, images = [], id) => {
			const state = get();
			const prior = id && state.ownSends.find(message => message.id === id);
			if (prior) return prior;
			const pending = { ...promptEcho(state, text, images), id };
			set({ ownSends: [...state.ownSends.slice(-31), pending] });
			return pending;
		},
		forgetOwnSend: pending => set(state => ({ ownSends: state.ownSends.filter(item => item !== pending) })),
		applyEvents: events => {
			const state = get();
			let ownSends = [...state.ownSends];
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
			// A normal stream frame needs at most a couple of scans. For a backlog of deliveries
			// index just the requested identities, then add live rows as they arrive. A commit replaces the snapshot.
			let scans = 0;
			let delivered: Map<string, AgentMessage[]> | undefined;
			function remember(entry: AgentMessage) {
				if (!delivered || isWaitingEcho(entry)) return;
				const id = messageIdentity(entry);
				if (id !== undefined) delivered.get(id)?.push(entry);
			}
			function alreadyDelivered(message: AgentMessage, partial: boolean) {
				if (!delivered) {
					if (++scans <= 3) return holds(messages, message, partial) || holds(liveMessages, message, partial);
					delivered = new Map();
					for (const event of events) {
						if (event.type !== "message_start" && event.type !== "message_update" && event.type !== "message_end")
							continue;
						const id = messageIdentity(event.message);
						if (id !== undefined && !delivered.has(id)) delivered.set(id, []);
					}
					for (const list of [messages, liveMessages]) for (const entry of list) remember(entry);
				}
				const id = messageIdentity(message);
				const matches = id === undefined ? undefined : delivered.get(id);
				return matches !== undefined && holds(matches, message, partial);
			}
			let changedTargets: Map<string, ReadGroupTarget | null> | undefined;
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
					redelivered = alreadyDelivered(event.message, false);
				} else if (
					(event.type === "message_start" || event.type === "message_update") &&
					event.message.role === "assistant"
				) {
					redelivered = streamingThis ? event.type === "message_start" : alreadyDelivered(event.message, true);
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
						if (!same) {
							changedTargets ??= new Map(readTargets);
							readTargets = changedTargets.set(event.toolCallId, event.target);
						}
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
						// holds this update's delta, so never add it again, even on replay. A snapshot
						// without text carries nothing to compare, and its delta is applied as usual.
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
							// Missing only thinking_end leaves the same total length. Narration moves
							// thinking into the reply, and replaying an earlier snapshot cannot undo it.
							const snapshotLength = text.length + thinking.length;
							const bufferedLength = streamingText.length + streamingThinking.length;
							if (
								other ||
								snapshotLength > bufferedLength ||
								(snapshotLength === bufferedLength && text.length > streamingText.length)
							) {
								streamingMessage = { ...partial, content: [] };
								streamingText = text;
								streamingTextBlocks = blocks;
								streamingThinking = thinking;
								break;
							}
							if (snapshotLength > 0) break;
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
						if (liveMessages === state.liveMessages) liveMessages = [...liveMessages];
						remember(recordDelivery(liveMessages, event.message, state.sharedTab, ownSends));
						if (event.message.role === "assistant") {
							resetStream(null);
						}
						break;
					case "agent_start":
						runPrompt = state.sharedTab ? null : (liveMessages.find(isWaitingEcho) ?? null);
						break;
					case "agent_end":
						if (event.messages) {
							delivered = undefined;
							scans = 0;
							const committed = retainReplyMetadata(
								withViewerOrigins(event.messages, liveMessages),
								liveMessages,
							);
							const persisted = committed.some(message => message.entryId);
							const missingPrompt = persisted && !committed.some(message => message.role === "user");
							const shown = shownBetweenRuns(liveMessages, committed);
							const previous = messages;
							messages = upsertCommittedMessages(messages, shown.before, inserted);
							const before = messages.length;
							messages = upsertCommittedMessages(messages, committed, inserted);
							messages = upsertCommittedMessages(messages, shown.after, inserted);
							// The run's prompt goes above its reply even when the host never delivered it.
							const prompt =
								runPrompt !== null &&
								liveMessages.includes(runPrompt) &&
								missingPrompt &&
								!optimisticUserWasCommitted(runPrompt, messages)
									? runPrompt
									: null;
							if (prompt) {
								confirmPromptDelivery(prompt);
								const delivered = { ...prompt, optimisticDelivered: true };
								inserted.add(delivered);
								messages = [...messages.slice(0, before), delivered, ...messages.slice(before)];
							}
							if (state.sharedTab && missingPrompt && liveMessages.some(isWaitingEcho)) transcriptResync = true;
							if (persisted) {
								// A prompt queued locally after this run ended is not part of its commit.
								const waiting = stillWaiting(messages, previous, liveMessages);
								liveMessages = liveMessages.filter(
									message => message !== prompt && isWaitingEcho(message) && waiting(message),
								);
								ownSends = ownSends.filter(waiting);
								// The committed messages carry their read metadata themselves.
								if (readTargets.size > 0) {
									changedTargets = new Map();
									readTargets = changedTargets;
								}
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
				let existing: Set<AgentMessage> | undefined;
				const older = page.messages.filter(message => {
					if (!message.entryId) {
						existing ??= new Set(state.messages);
						return !existing.has(message);
					}
					if (ids.has(message.entryId)) return false;
					ids.add(message.entryId);
					return true;
				});
				return {
					messages: [...older, ...state.messages],
					prevCursor: page.prevCursor,
					historyStart: page.startIndex,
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
			set(state =>
				state.liveMessages.every(isWaitingEcho)
					? state
					: { liveMessages: state.liveMessages.filter(isWaitingEcho) },
			),
		reconcileFetched: (page, hasOlder) => {
			const state = get();
			const fetched = retainReplyMetadata(page, state.messages, state.liveMessages);
			// A hydrated tail can retain thousands of older rows. Only live deliveries need a match.
			const committedByIdentity = new Map<string, AgentMessage[]>();
			for (const live of state.liveMessages) {
				const identity = messageIdentity(live);
				if (identity !== undefined) committedByIdentity.set(identity, []);
			}
			if (committedByIdentity.size) {
				for (const message of fetched) {
					if (!message.entryId) continue;
					const identity = messageIdentity(message);
					if (identity) committedByIdentity.get(identity)?.push(message);
				}
			}
			const waiting = stillWaiting(fetched, state.messages, state.liveMessages, hasOlder);
			const liveMessages = state.liveMessages.filter(message => {
				if (isWaitingEcho(message)) return waiting(message);
				const identity = messageIdentity(message);
				const matches = identity ? committedByIdentity.get(identity) : undefined;
				const index = matches?.findIndex(entry => sameMessageContent(message, entry)) ?? -1;
				if (index >= 0) {
					matches?.splice(index, 1);
					return false;
				}
				return waiting(message);
			});
			const ownSends = state.ownSends.filter(waiting);
			// A tab that sat in the background heard neither the end of the reply it last saw streaming nor anything
			// after it: the transcript holds that reply now, and its text left in the buffers would show a second time
			// under the run's live card until the next reply streams (the owner's report, 6 Nov 2026).
			const streamEnded = state.streamingMessage !== null && holds(fetched, state.streamingMessage, true);
			const messagesUnchanged =
				fetched.length === state.messages.length &&
				fetched.every((message, index) => message === state.messages[index]);
			if (
				messagesUnchanged &&
				liveMessages.length === state.liveMessages.length &&
				ownSends.length === state.ownSends.length &&
				!streamEnded
			)
				return;
			set({
				messages: fetched,
				...(ownSends.length !== state.ownSends.length && { ownSends }),
				liveMessages: liveMessages.length === state.liveMessages.length ? state.liveMessages : liveMessages,
				...(streamEnded ? EMPTY_MESSAGE_STREAM : {}),
			});
		},
		reset: () => set(initialState),
	}));

const defaultMessagesStore = createMessagesStore();
export const useMessagesStore = createScopedStoreHook("messages", defaultMessagesStore);
