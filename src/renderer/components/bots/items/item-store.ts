/**
 * What the Items tab and the item page keep on this device (Orca's `use-bot-item-walk.ts` open item,
 * `bot-item-comment-draft.ts`, `use-bot-item-pending-comments.ts`, `bot-item-held-answers.ts`, MIT, re-implemented):
 *
 * - The open item per bot (or group), so the page comes back to it across a remount.
 * - Each item's comment draft, which a refused send fills again only while it is empty.
 * - Comments on their way: shown at once under the Activity, sent with a request id so a resend posts once; the
 *   host confirms it. A failure keeps it with Retry and Discard. An answer whose
 *   question the bot replaced meanwhile is refused (`question_changed`): a toast says so and the words go back.
 * - The picks of a several-question ask, per question, kept in `localStorage` until they are sent.
 *
 * And the owner's moves: a status (Waiting with what it waits on) or a snooze for one item or several at once.
 */
import { z } from "zod/mini";
import { create } from "zustand";
import {
	ITEM_STATUSES,
	type Item,
	type ItemBatchChange,
	type ItemDecision,
	type ItemStatus,
} from "../../../../shared/bots";
import { errorDetail } from "../../../lib/error-detail";
import { uiLocale } from "../../../lib/format";
import { translate } from "../../../lib/i18n";
import { useBotsStore } from "../../../stores/bots";
import { queryItems } from "../../../stores/item-query";
import { toast, toastError, useToastStore } from "../../../stores/toast";
import type { AnswerReceipt, AnswerReview } from "../inbox-answers";
import { answerOf, type DecisionAnswer } from "./item-model";

export interface PendingComment {
	requestId: string;
	text: string;
	at: number;
	/** The question it answers (an answer's), else a plain comment. */
	question?: number;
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
	inboxSending: boolean;
}

export const useItemsUi = create<ItemsUi>()(() => ({
	open: {},
	drafts: {},
	pending: {},
	order: {},
	inboxDrafts: [],
	inboxReceipts: [],
	inboxSending: false,
}));

export function setOrder(owner: string, order: readonly string[]): void {
	useItemsUi.setState(state => ({ order: { ...state.order, [owner]: order } }));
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
		const state = await (entry.question === undefined
			? useBotsStore
					.getState()
					.command({ action: "item", device, id: item.id, comment: entry.text, requestId: entry.requestId })
			: postItemAnswer(item, entry.question, entry.text, entry.requestId));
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
	setPending(key, list => list.filter(known => known.requestId !== entry.requestId));
	if (replaced) {
		toast({ variant: "warning", message: translate("bots.items.ask.replaced") });
		if (!useItemsUi.getState().drafts[key]?.trim()) setDraft(key, entry.text);
	} else if (entry.question !== undefined) {
		clearAnsweredInboxDraft(item, entry.question);
	}
}

/** Sends a comment (or an answer to `question`): shown at once, posted once whatever is retried. */
export function sendComment(item: ItemTarget, text: string, question?: number): void {
	const entry: PendingComment = {
		requestId: crypto.randomUUID(),
		text,
		at: Date.now(),
		failed: false,
		...(question === undefined ? {} : { question }),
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

const BATCH_KEY = "omp.itemBatch.v1:";
const sending = new Set<string>();
const savedBatch = z.strictObject({
	device: z.nullable(z.string().check(z.minLength(1))),
	ids: z.array(z.string().check(z.minLength(1))).check(z.minLength(1)),
	change: z.union([
		z.strictObject({ status: z.enum(ITEM_STATUSES), wait: z.optional(z.string()), note: z.optional(z.string()) }),
		z.strictObject({ snoozeUntil: z.nullable(z.iso.datetime()) }),
	]),
});
type Batch = z.infer<typeof savedBatch>;

function* pendingBatches(): Generator<[string, string]> {
	for (let i = 0; i < localStorage.length; i++) {
		const key = localStorage.key(i);
		if (!key?.startsWith(BATCH_KEY)) continue;
		const raw = localStorage.getItem(key);
		if (raw !== null) yield [key.slice(BATCH_KEY.length), raw];
	}
}

function batchTitle({ device, ids, change }: Batch): string {
	const state = useBotsStore.getState().state;
	const host = state.remote?.find(host => host.device === device);
	const first = state.items.find(row => row.id === ids[0] && (row.device ?? null) === device);
	const target = first ? `#${first.number} ${first.title}` : ids[0];
	const changeName =
		"status" in change
			? translate(`bots.items.status.${change.status}`)
			: change.snoozeUntil
				? translate("bots.items.snooze.rowUntil", { when: new Date(change.snoozeUntil).toLocaleString(uiLocale()) })
				: translate("bots.items.snooze.unsnooze");
	return [host?.name ?? device, ids.length > 1 ? `${target} (+${ids.length - 1})` : target, changeName]
		.filter(Boolean)
		.join(" · ");
}

/** A toast about `batch`: its title names the move, `error` goes under it. */
const batchNotice = (batch: Batch, message: string, error?: unknown, variant: "warning" | "error" = "warning") => ({
	variant,
	title: batchTitle(batch),
	message,
	detail: errorDetail(error),
});

/** The Retry notice still shown for the batch `id`. */
const retryNotice = (id: string) =>
	useToastStore.getState().toasts.find(entry => entry.action?.key === BATCH_KEY + id && !entry.exitingAt);

function dismissRetry(id: string): void {
	const notice = retryNotice(id);
	if (notice) useToastStore.getState().dismiss(notice.id);
}

function offerRetry(id: string, raw: string, batch: Batch, error?: unknown): void {
	if (retryNotice(id)) return;
	const key = BATCH_KEY + id;
	toast({
		...batchNotice(batch, translate("bots.items.batch.unknown"), error),
		durationMs: Number.POSITIVE_INFINITY,
		action: { key, label: translate("common.retry"), run: () => dispatchBatch(id, batch, raw) },
		secondAction: {
			label: translate("bots.items.comment.discard"),
			run: () => {
				if (localStorage.getItem(key) === raw) localStorage.removeItem(key);
				dismissRetry(id);
			},
		},
	});
}

/** Re-open the receipts, not the commands: a restart never sends an old move without the owner choosing Retry. */
export function offerItemBatchRetries(): void {
	try {
		for (const [id, raw] of pendingBatches()) {
			if (sending.has(id)) continue;
			try {
				const batch = savedBatch.safeParse(JSON.parse(raw));
				if (batch.success) offerRetry(id, raw, batch.data);
			} catch {
				// An unreadable ticket must not hide a later one or become a command.
			}
		}
	} catch {
		// This origin does not allow storage. A new durable move will fail before dispatch.
	}
}

const batchResult = z.object({
	ids: z.array(z.string()),
	changed: z.array(z.object({ id: z.string(), version: z.int().check(z.nonnegative()) })),
	refused: z.nullable(z.string()),
});

async function dispatchBatch(id: string, batch: Batch, raw?: string): Promise<void> {
	if (sending.has(id)) return;
	const key = BATCH_KEY + id;
	sending.add(id);
	dismissRetry(id);
	try {
		if (raw !== undefined && localStorage.getItem(key) !== raw) return;
		const { device, ids, change } = batch;
		const reply = await useBotsStore
			.getState()
			.command(
				raw === undefined
					? { action: "item", device, ids, requestId: id, ...change }
					: { action: "itemBatch", device, ids, requestId: id, ...change },
			);
		let refused: string | null | undefined = reply.refused;
		if (raw !== undefined) {
			const receipt = batchResult.safeParse(reply.itemBatchResult);
			if (
				!receipt.success ||
				receipt.data.ids.length !== ids.length ||
				receipt.data.ids.some((value, i) => value !== ids[i])
			) {
				offerRetry(id, raw, batch);
				return;
			}
			refused = receipt.data.refused;
			localStorage.removeItem(key);
		}
		if (refused) toast(batchNotice(batch, translate("bots.items.batch.refused")));
	} catch (error) {
		if (raw !== undefined) offerRetry(id, raw, batch, error);
		else toast(batchNotice(batch, translate("bots.items.batch.legacyUnknown"), error));
	} finally {
		sending.delete(id);
	}
}

async function submitBatch(items: readonly ItemTarget[], change: ItemBatchChange, requestId: string): Promise<void> {
	if (!items.length) return;
	const device = items[0].device ?? null;
	const batch = { device, ids: items.map(item => item.id), change };
	const raw = JSON.stringify(batch);
	const bots = useBotsStore.getState().state.bots;
	const durable = bots.some(bot => bot.device === items[0].device && bot.itemReceipts);
	try {
		if (items.some(item => (item.device ?? null) !== device)) throw new Error("A batch must have one destination.");
		const key = BATCH_KEY + requestId;
		let saved: string | null = null;
		try {
			saved = localStorage.getItem(key);
		} catch (error) {
			if (durable) throw error;
		}
		if (saved !== null) {
			if (saved !== raw) throw new Error("Request id already in use.");
			return dispatchBatch(requestId, batch, raw);
		}
		if (durable) localStorage.setItem(key, raw);
	} catch (error) {
		toast(batchNotice(batch, translate("bots.items.batch.notSent"), error, "error"));
		return;
	}
	return dispatchBatch(requestId, batch, durable ? raw : undefined);
}

/** The caller starts one request per host. The saved command keeps the original wait reason or absolute wake time. */
export function moveItems(
	items: readonly ItemTarget[],
	status: ItemStatus,
	requestId: string,
	note?: { wait?: string; note?: string },
): Promise<void> {
	return submitBatch(items, { status, ...note }, requestId);
}

export function snoozeItems(items: readonly ItemTarget[], until: number | null, requestId: string): Promise<void> {
	return submitBatch(items, { snoozeUntil: until === null ? null : new Date(until).toISOString() }, requestId);
}

// ---- Held answers of a several-question ask ----------------------------------------------------------------------

const heldKey = (item: string, question: number) => `bot-item-answers:${item}:${question}`;

/** The picks held on this device for `question` of `item`, one per question line (null: none). */
export function heldAnswers(item: string, question: number, decisions: readonly ItemDecision[]): DecisionAnswer[] {
	try {
		const raw: unknown = JSON.parse(localStorage.getItem(heldKey(item, question)) ?? "[]");
		const held = Array.isArray(raw) ? raw : [];
		return decisions.map((decision, index) => {
			const answer: unknown = held[index];
			const offered = (picks: unknown[]) =>
				picks.filter((pick): pick is string => decision.options.includes(pick as string));
			if (Array.isArray(answer)) return answerOf(offered(answer), "");
			if (answer && typeof answer === "object" && "picks" in answer && "text" in answer)
				return answerOf(
					Array.isArray(answer.picks) ? offered(answer.picks) : [],
					typeof answer.text === "string" ? answer.text : "",
				);
			if (typeof answer !== "string" || !answer) return null;
			if (decision.options.includes(answer)) return [answer];
			// Older versions held multiple picks as one comma-separated string.
			const picks = answer.split(", ");
			return decision.multi && picks.every(pick => decision.options.includes(pick)) ? picks : answer;
		});
	} catch {
		return decisions.map(() => null);
	}
}

export function holdAnswers(item: string, question: number, answers: readonly DecisionAnswer[]): void {
	try {
		if (answers.every(answer => !answer)) localStorage.removeItem(heldKey(item, question));
		else localStorage.setItem(heldKey(item, question), JSON.stringify(answers));
	} catch {
		// Storage full or off: the picks stay for this page only.
	}
}
