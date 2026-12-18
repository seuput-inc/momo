/**
 * Queue store: the GUI's snapshot of the agent's pending steer/follow-up
 * queues. The `queue_update` session event is the authoritative update
 * channel — it fires on every queue mutation (enqueue, drain/consume,
 * remove, move, clear, dequeue restore) and lands here via setFromFrame from
 * the onBatch handler. get_queue is read once per hydrate of the tab (it
 * becomes shown, its sidecar reconnects, its session switches: session-
 * hydration.ts), since main forwards no frames for a tab out of view, and
 * after a failed queue write; the views showing the queue only subscribe.
 * Every read and frame bumps the tab's generation, so an answer to an older
 * read never overwrites a newer snapshot. Shared by the composer's queue tray
 * (ComposerQueue) and its edit bar (ComposerQueueEdit).
 */
import { createStore } from "zustand/vanilla";
import type { AgentMessage, ImageContent, RpcGetQueueResult, RpcQueuedMessage } from "../../shared/rpc-types";
import { pictures, samePromptPictures } from "../lib/prompt-images";
import { IMAGE_ONLY_CHIP, queueChipLabel } from "../lib/queue-chip";
import { confirmPromptDelivery, onPromptDelivery, useMessagesStore, userText } from "./messages";
import { activeTabCommand, createScopedStoreHook, type TabCommand } from "./session-runtime-context";

export type QueueLane = "steering" | "followUp";
export type PromptSettlement = "accepted" | "waiting" | "refused";
const LANES = ["steering", "followUp"] as const;

/** Where an edited or lane-switched message landed: stock re-queues it, so it is the last of its lane now. */
export interface QueueMoved {
	id: string;
	lane: QueueLane;
	/** 1-based place in the lane, and the lane's length: "now 3 of 3". */
	position: number;
	count: number;
	/** What re-queued it: an edit, or a switch of lane. */
	kind: "edit" | "lane";
}

/** One slot per dispatch. The RPC can answer before the first frame that names the chip. */
interface PendingPrompt {
	text: string;
	images: ImageContent[];
	echo?: AgentMessage;
	lane?: QueueLane;
	settledAt?: number;
	acknowledged?: boolean;
}

/** An edited message sent again: its new chip, whenever a snapshot first lists it, is where the edit landed. */
interface PendingEdit {
	text: string;
	lane: QueueLane;
	at: number;
}

/** Keep a place for a late frame after the RPC answers until the transcript confirms delivery. */
const QUEUE_FRAME_GRACE_MS = 10_000;
/** How long `moved` stays set for the tray to point at the row. */
const MOVED_MS = 4_000;

export interface QueueStore {
	steering: RpcQueuedMessage[];
	followUp: RpcQueuedMessage[];
	/** The last edit or lane switch's landing place, for a few seconds; null otherwise. */
	moved: QueueMoved | null;
	/** Hydrate fallback pull via get_queue; only the latest response may apply. */
	refresh: () => Promise<boolean>;
	/** Apply an authoritative queue_update frame. */
	setFromFrame: (snapshot: RpcGetQueueResult) => void;
	/** Claim a new row once, in dispatch order within its lane. Cancel on refusal. */
	expectPrompt: (echo: AgentMessage, lane: QueueLane) => (outcome: PromptSettlement) => void;
	/** A process restart replaced the queue while the original send was still outstanding. */
	recoverReceipts: (snapshot: RpcGetQueueResult) => void;
	/**
	 * A message with pictures was just sent into a running turn (a steer or follow-up): stock's queue lanes carry
	 * text only, so the renderer keeps the pictures and attaches them to the chip that shows up with that text
	 * (`images` on the item, which the tray counts). `text` is what stock will show: the message, or "[Image]".
	 */
	expectImages: (text: string, images: ImageContent[]) => () => void;
	/**
	 * An edited message is about to be queued again in `lane`: the first snapshot that lists a new chip with `text`
	 * notes it as moved (its frame may come before or after the send's answer). Returns the call-off for a refused send.
	 */
	expectEdited: (text: string, lane: QueueLane) => () => void;
	noteMoved: (moved: QueueMoved) => void;
}

export const createQueueStore = (command: TabCommand = activeTabCommand) => {
	/** Invalidates stale get_queue responses inside this tab runtime. */
	let refreshVersion = 0;
	let pending: PendingPrompt[] = [];
	// Until all outstanding sends settle, a drained row may still be replayed.
	const observed = new Set<string>();
	function prunePending() {
		const now = Date.now();
		// Keep the order intact through a slow upload or a missing reply.
		if (pending.some(entry => entry.settledAt === undefined)) return;
		pending = pending.filter(entry => now - (entry.settledAt ?? now) < QUEUE_FRAME_GRACE_MS);
		if (!pending.length) observed.clear();
	}
	function register(entry: PendingPrompt) {
		prunePending();
		for (const id of textById.keys()) observed.add(id);
		if (entry.echo) pending = pending.filter(other => other.echo !== entry.echo);
		pending.push(entry);
		return () => {
			pending = pending.filter(other => other !== entry);
		};
	}
	function claim(lane: QueueLane, item: RpcQueuedMessage): PendingPrompt | undefined {
		if (!pending.length) return;
		// A later snapshot may add the image id to a previously anonymous row.
		// Replays are eligible only for that exact delivery.
		const replay = observed.has(item.id);
		const imageId = item.images?.[0]?.clientMessageId;
		if (replay && !imageId) return;
		observed.add(item.id);
		const index = pending.findIndex(entry => {
			if (replay && entry.images[0]?.clientMessageId !== imageId) return false;
			if (entry.lane && entry.lane !== lane) return false;
			// Stock's text-only chip can display pictures after the RPC has
			// accepted them. Its caption alone cannot acknowledge an upload.
			if (!entry.echo) return entry.text === (item.text || IMAGE_ONLY_CHIP);
			return matchesQueuedPrompt(entry.echo, item, entry.acknowledged ? "display" : "receipt");
		});
		if (index < 0) return;
		const [entry] = pending.splice(index, 1);
		if (entry.echo && !entry.acknowledged) confirmPromptDelivery(entry.echo);
		return entry;
	}
	/** Pictures by chip id, and the text each chip had in the last snapshot (an edit changes it and drops them). */
	const imagesById = new Map<string, ImageContent[]>();
	let textById = new Map<string, string>();
	let movedTimer: ReturnType<typeof setTimeout> | undefined;
	let pendingEdit: PendingEdit | undefined;
	return createStore<QueueStore>()((set, get) => {
		/** Attach remembered pictures to the lanes' items and put the UI language's word on a picture-only chip. */
		const enrich = (snapshot: RpcGetQueueResult): Pick<QueueStore, "steering" | "followUp"> => {
			prunePending();
			const nextText = new Map<string, string>();
			const lanes = LANES.map(lane =>
				snapshot[lane].map(item => {
					nextText.set(item.id, item.text);
					if (textById.has(item.id) && textById.get(item.id) !== item.text) imagesById.delete(item.id);
					// Native snapshots carry their own attachments, including an empty array for text-only rows.
					let images = item.images ?? imagesById.get(item.id);
					const expected = claim(lane, item);
					if (expected?.images.length) {
						images ??= expected.images;
						imagesById.set(item.id, images);
					}
					const text = item.text === IMAGE_ONLY_CHIP ? queueChipLabel(item.text, images?.length ?? 0) : item.text;
					return text === item.text && !images ? item : { ...item, text, ...(images ? { images } : {}) };
				}),
			);
			textById = nextText;
			for (const id of imagesById.keys()) if (!nextText.has(id)) imagesById.delete(id);
			return { steering: lanes[0], followUp: lanes[1] };
		};
		/** Takes a snapshot in, and notes the expected edit's chip as moved once it shows. */
		const apply = (snapshot: RpcGetQueueResult) => {
			const seen = textById;
			set(enrich(snapshot));
			const edit = pendingEdit;
			if (!edit) return;
			if (Date.now() - edit.at >= QUEUE_FRAME_GRACE_MS) {
				pendingEdit = undefined;
				return;
			}
			const items = get()[edit.lane];
			const index = snapshot[edit.lane].findLastIndex(item => !seen.has(item.id) && item.text === edit.text);
			if (index === -1) return;
			pendingEdit = undefined;
			get().noteMoved({
				id: items[index].id,
				lane: edit.lane,
				position: index + 1,
				count: items.length,
				kind: "edit",
			});
		};
		return {
			steering: [],
			followUp: [],
			moved: null,
			refresh: async () => {
				const version = ++refreshVersion;
				try {
					const response = await command({ type: "get_queue" });
					if (version !== refreshVersion || !response.success) return false;
					apply(response.data as RpcGetQueueResult);
					return true;
				} catch {
					// Sidecar mid-restart or a stale session: keep the last snapshot;
					// the next hydrate/queue_update refetches.
					return false;
				}
			},
			setFromFrame: snapshot => {
				refreshVersion += 1;
				apply(snapshot);
			},
			recoverReceipts: snapshot => {
				for (const lane of LANES) for (const item of snapshot[lane]) claim(lane, item);
			},
			expectPrompt: (echo, lane) => {
				const entry: PendingPrompt = {
					text: userText(echo) || IMAGE_ONLY_CHIP,
					images: pictures(echo),
					echo,
					lane,
				};
				const cancel = register(entry);
				const stop = onPromptDelivery(echo, cancel, "queue");
				return outcome => {
					if (outcome !== "refused") {
						entry.settledAt = Date.now();
						entry.acknowledged = outcome === "accepted";
					} else {
						stop();
						cancel();
					}
				};
			},
			expectImages: (text, images) => register({ text, images, settledAt: Date.now() }),
			expectEdited: (text, lane) => {
				const edit = { text, lane, at: Date.now() };
				pendingEdit = edit;
				return () => {
					if (pendingEdit === edit) pendingEdit = undefined;
				};
			},
			noteMoved: moved => {
				clearTimeout(movedTimer);
				set({ moved });
				movedTimer = setTimeout(() => {
					if (get().moved === moved) set({ moved: null });
				}, MOVED_MS);
			},
		};
	});
};

const defaultQueueStore = createQueueStore();
export const useQueueStore = createScopedStoreHook("queue", defaultQueueStore);

/** A stock text-only chip can be hidden beside its chat echo. It cannot prove picture delivery. */
export function matchesQueuedPrompt(
	echo: AgentMessage,
	item: RpcQueuedMessage,
	purpose: "receipt" | "display" = "receipt",
): boolean {
	const text = userText(echo);
	if (
		item.text !== text &&
		item.text !== (text || IMAGE_ONLY_CHIP) &&
		item.text !== queueChipLabel(text, item.images?.length)
	)
		return false;
	if (!item.images) return purpose === "display" || pictures(echo).length === 0;
	if (purpose === "receipt") {
		const id = pictures(echo)[0]?.clientMessageId;
		if (id && item.images[0]?.clientMessageId !== id) return false;
	}
	return samePromptPictures(echo, { role: "user", content: item.images });
}

/** Stock includes even injected steers in its snapshots until recorded. Don't show a second
 * copy of this composer's sends in the tray. Preserve the host snapshot for Stop and recovery. */
export function useQueuedMessages(): { steering: RpcQueuedMessage[]; followUp: RpcQueuedMessage[] } {
	const steering = useQueueStore(s => s.steering);
	const followUp = useQueueStore(s => s.followUp);
	const live = useMessagesStore(s => (steering.length ? s.liveMessages : null));
	if (!live?.length) return { steering, followUp };
	const visible = [...steering];
	// Match one new row per echo. An older identical row may have been promoted explicitly.
	for (const echo of live) {
		if (!echo.optimistic) continue;
		const index = visible.findLastIndex(item => matchesQueuedPrompt(echo, item, "display"));
		if (index !== -1) visible.splice(index, 1);
	}
	return { steering: visible, followUp };
}
