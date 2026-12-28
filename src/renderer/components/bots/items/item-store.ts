/**
 * What the Items tab and the item page keep on this device (Orca's `use-bot-item-walk.ts` open item,
 * `bot-item-comment-draft.ts`, `use-bot-item-pending-comments.ts`, `bot-item-held-answers.ts`, MIT, re-implemented):
 *
 * - The open item per bot (or group), so the page comes back to it across a remount.
 * - Each item's comment draft, which a refused send fills again only while it is empty.
 * - Comments on their way: shown at once under the Activity, sent with a request id so a resend posts once; the
 *   host confirms it. A failure keeps it with Retry and Discard. An answer whose
 *   question the bot replaced meanwhile is refused (`question_changed`): a toast says so and the words go back.
 */
import { create } from "zustand";
import type { Item } from "../../../../shared/bots";
import { translate } from "../../../lib/i18n";
import { listedItem, syncBotFeed, useBotsStore } from "../../../stores/bots";
import { queryItems } from "../../../stores/item-query";
import { toast, toastError } from "../../../stores/toast";
import type { AnswerReceipt, AnswerReview } from "../inbox-answers";

export interface PendingComment {
	requestId: string;
	text: string;
	at: number;
	/** The question it answers. */
	question: number;
	failed: boolean;
}

interface ItemsUi extends AnswerReview {
	/** Per bot or group id: the item open on its Items tab. */
	open: Record<string, string | null>;
	/** Per item: the comment box's words. */
	drafts: Record<string, string>;
	/** Per item: comments on their way, oldest first. */
	pending: Record<string, PendingComment[]>;
	/** Per bot or group id: its Items list's order as last shown, which the item page steps through. */
	order: Record<string, readonly string[]>;
	/** Per group: the members (`botPageKey`) its items are narrowed to; absent for all of them. */
	only: Record<string, readonly string[]>;
	inboxSending: boolean;
}

export const useItemsUi = create<ItemsUi>()(() => ({
	open: {},
	drafts: {},
	pending: {},
	order: {},
	only: {},
	inboxDrafts: [],
	inboxReceipts: [],
	inboxSending: false,
}));

export function setOrder(owner: string, order: readonly string[]): void {
	useItemsUi.setState(state => ({ order: { ...state.order, [owner]: order } }));
}

/** Narrows a group's items to `bots` (`botPageKey`); none shows every member's. */
export function showOnly(owner: string, bots: readonly string[]): void {
	useItemsUi.setState(({ only: { [owner]: _was, ...only } }) => ({
		only: bots.length > 0 ? { ...only, [owner]: bots } : only,
	}));
}

export function openItem(owner: string, item: string | null): void {
	useItemsUi.setState(state => ({ open: { ...state.open, [owner]: item } }));
}

export function setDraft(item: string, text: string): void {
	useItemsUi.setState(state => ({ drafts: { ...state.drafts, [item]: text } }));
}

function setPending(item: string, change: (list: PendingComment[]) => PendingComment[]): void {
	useItemsUi.setState(state => ({ pending: { ...state.pending, [item]: change(state.pending[item] ?? []) } }));
}

/** Marks the comment `requestId` on its way to `item` failed (Retry and Discard) or sending again. */
function setFailed(item: string, requestId: string, failed: boolean): void {
	setPending(item, list => list.map(known => (known.requestId === requestId ? { ...known, failed } : known)));
}

type ItemTarget = Pick<Item, "device" | "bot" | "id">;

export function itemUiKey(item: Pick<Item, "device" | "id">): string {
	return item.device ? `${item.device}\0${item.id}` : item.id;
}

export function postItemAnswer(item: ItemTarget, question: number, text: string, requestId: string) {
	return useBotsStore.getState().command({
		action: "item",
		device: item.device ?? null,
		id: item.id,
		answer: { text, question },
		requestId,
	});
}

function clearAnsweredInboxDraft(item: ItemTarget, question: number): void {
	useItemsUi.setState(state => {
		const remaining = state.inboxDrafts.filter(
			draft => !(draft.itemId === item.id && draft.device === item.device && draft.question.id === question),
		);
		return remaining.length === state.inboxDrafts.length ? state : { inboxDrafts: remaining };
	});
}

// Cross-window / cross-device sync (V1 full items and V2 summary snapshots without `events`):
// prune any unsubmitted inbox draft whose item is no longer pending (`needs_you` with an open question), so
// "Send (1)" never stays enabled after another window answered. Drafts with a local `failed` or `unconfirmed`
// receipt stay retryable until retry settles them via `itemReceipt` or a snapshot with `events` proves that exact
// `requestId` was answered. Replacements keep `needs_you` + a new question id, preserving QuestionInbox's "changed"
// banner and stale-draft receipts; mid-flight batch sends finish their own receipts.
const unsettled = (receipt: AnswerReceipt) => receipt.outcome === "failed" || receipt.outcome === "unconfirmed";
useBotsStore.subscribe(({ state }) => {
	const { inboxDrafts, inboxReceipts, inboxSending } = useItemsUi.getState();
	if (inboxSending || !inboxDrafts.length) return;
	const allItems = [
		...state.items,
		...(state.remote?.flatMap(host =>
			host.items.map(item => (item.device ? item : { ...item, device: host.device })),
		) ?? []),
	];
	const confirmedRequestIds = new Set<string>();
	const remaining = inboxDrafts.filter(draft => {
		const match = allItems.find(entry => entry.id === draft.itemId && entry.device === draft.device);
		const retryable = inboxReceipts.some(
			receipt => receipt.draft.requestId === draft.requestId && unsettled(receipt),
		);
		if (retryable) {
			const confirmed = Boolean(
				match &&
					"events" in match &&
					Array.isArray(match.events) &&
					match.events.some(
						event =>
							event.actor === "owner" &&
							event.kind === "answered" &&
							event.request === draft.requestId &&
							(draft.question.id === undefined || event.question === draft.question.id),
					),
			);
			if (confirmed) confirmedRequestIds.add(draft.requestId);
			return !confirmed;
		}
		if (!match) return false;
		return match.status === "needs_you" && Boolean(match.question) && !match.closedAt;
	});
	if (remaining.length !== inboxDrafts.length) {
		const nextReceipts =
			confirmedRequestIds.size > 0
				? inboxReceipts.map(receipt =>
						confirmedRequestIds.has(receipt.draft.requestId) && unsettled(receipt)
							? { draft: receipt.draft, outcome: "sent" as const }
							: receipt,
					)
				: inboxReceipts;
		useItemsUi.setState({ inboxDrafts: remaining, inboxReceipts: nextReceipts });
	}
});

async function post(item: ItemTarget, entry: PendingComment): Promise<void> {
	const key = itemUiKey(item);
	const device = item.device ?? null;
	let replaced = false;
	try {
		const state = await postItemAnswer(item, entry.question, entry.text, entry.requestId);
		replaced = state.refused === "question_changed";
	} catch (error) {
		const receipt = await queryItems(device, {
			protocol: 2,
			action: "itemReceipt",
			bot: item.bot,
			id: item.id,
			requestId: entry.requestId,
			question: entry.question,
		}).catch(() => undefined);
		replaced = receipt?.outcome === "question_changed";
		if (!replaced && receipt?.outcome !== "answered" && receipt?.outcome !== "commented") {
			setFailed(key, entry.requestId, true);
			toastError({ title: translate("bots.items.comment.failed"), error });
			return;
		}
	}
	if (replaced) {
		toast({ variant: "warning", message: translate("bots.items.ask.replaced") });
		if (!useItemsUi.getState().drafts[key]?.trim()) setDraft(key, entry.text);
	} else {
		clearAnsweredInboxDraft(item, entry.question);
		// The receipt can arrive before the feed. Keep this answer in place until that exact question
		// leaves, otherwise the room, chat and item can offer it a second time.
		const stillAsking = () => {
			const row = listedItem(useBotsStore.getState().state, item.device, item.id);
			return row?.status === "needs_you" && !row.closedAt && row.question?.id === entry.question;
		};
		if (stillAsking()) {
			const stop = useBotsStore.subscribe(() => {
				if (stillAsking()) return;
				stop();
				discardComment(item, entry.requestId);
			});
			syncBotFeed(device);
			return;
		}
	}
	discardComment(item, entry.requestId);
}

/** Sends the answer to `question`: shown at once, posted once whatever is retried. */
export function sendComment(item: ItemTarget, text: string, question: number): void {
	const entry: PendingComment = {
		requestId: crypto.randomUUID(),
		text,
		at: Date.now(),
		failed: false,
		question,
	};
	setPending(itemUiKey(item), list => [...list, entry]);
	void post(item, entry);
}

export function retryComment(item: ItemTarget, requestId: string): void {
	const key = itemUiKey(item);
	const entry = useItemsUi.getState().pending[key]?.find(known => known.requestId === requestId);
	if (!entry?.failed) return;
	setFailed(key, requestId, false);
	void post(item, { ...entry, failed: false });
}

export function discardComment(item: ItemTarget, requestId: string): void {
	setPending(itemUiKey(item), list => list.filter(known => known.requestId !== requestId));
}
