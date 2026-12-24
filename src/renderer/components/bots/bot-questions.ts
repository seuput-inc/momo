/** The rules of a bot chat's questions above its composer (`BotQuestionsDock`), kept apart so they test alone. */
import { itemsNeedingYou } from "../../../shared/bots";
import type { ListedItem } from "../../../shared/items-v2";
import { isClosed } from "./items/item-model";
import { itemUiKey, type PendingComment } from "./items/item-store";

export type Asking = ListedItem & { question: NonNullable<ListedItem["question"]> };

/**
 * The bot's open items asking the owner a question, in the feed's order. One whose answer is on its way (a pending
 * comment naming the question, not failed) leaves at once, so the card moves on without waiting for the host.
 */
export function askingItems(
	items: readonly ListedItem[],
	pending: Readonly<Record<string, readonly PendingComment[]>>,
	now: number,
): Asking[] {
	const open = items.filter(item => !item.closedAt && !isClosed(item.status));
	return itemsNeedingYou(open, null, now).filter((item): item is Asking => {
		const question = item.question;
		if (!question) return false;
		return !(
			question.id !== undefined &&
			(pending[itemUiKey(item)] ?? []).some(entry => !entry.failed && entry.question === question.id)
		);
	});
}

/** The question shown after `answered` leaves: the next one, else the one before it, else none (the bar folds). */
export function nextAfter(asks: readonly Pick<ListedItem, "id">[], answered: string): string | null {
	const at = asks.findIndex(item => item.id === answered);
	if (at < 0) return asks[0]?.id ?? null;
	return asks[at + 1]?.id ?? asks[at - 1]?.id ?? null;
}
