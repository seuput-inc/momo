/** The rules of a bot chat's questions above its composer (`BotQuestionsDock`), kept apart so they test alone. */
import type { ListedItem } from "../../../shared/items-v2";
import { type AskingItem, openItemQuestions } from "../../lib/question-inbox";
import { itemUiKey, type PendingComment } from "./items/item-store";

/**
 * The bot's open items asking the owner a question, in the feed's order. One whose answer is on its way (a pending
 * comment naming the question, not failed) leaves at once, so the card moves on without waiting for the host.
 */
export function askingItems(
	items: readonly ListedItem[],
	pending: Readonly<Record<string, readonly PendingComment[]>>,
	now: number,
): AskingItem[] {
	return openItemQuestions(items, now).filter(
		item => !pending[itemUiKey(item)]?.some(entry => !entry.failed && entry.question === item.question.id),
	);
}

/** The question shown after `answered` leaves: the next one, else the one before it, else none (the bar folds). */
export function nextAfter(asks: readonly Pick<ListedItem, "id" | "device">[], answered: string): string | null {
	const at = asks.findIndex(item => itemUiKey(item) === answered);
	const next = at < 0 ? asks[0] : (asks[at + 1] ?? asks[at - 1]);
	return next ? itemUiKey(next) : null;
}
