/**
 * The picks and words of a bot item's open question, kept in `localStorage` until they are sent, the ask is over or
 * they are old. Apart from the item store, so only a card that asks loads it.
 */
import { z } from "zod/mini";
import type { ItemDecision } from "../../../../shared/bots";
import { listedItem, useBotsStore } from "../../../stores/bots";
import { answerOf, type DecisionAnswer, picksOf, writtenOf } from "./item-model";

const HELD = "bot-item-answers:";
/** Asks whose answers this device keeps, newest first, and for how long after the last edit. */
const HELD_MAX = 50;
const HELD_MS = 30 * 24 * 60 * 60_000;
const heldKey = (item: string, question: number) => `${HELD}${item}:${question}`;
/** The keys held now, read once from storage so a feed push with none costs nothing. */
let heldKeys: Set<string> | undefined;

function allHeldKeys(): Set<string> {
	if (!heldKeys) {
		heldKeys = new Set();
		for (let i = 0; i < localStorage.length; i++) {
			const key = localStorage.key(i);
			if (key?.startsWith(HELD)) heldKeys.add(key);
		}
	}
	return heldKeys;
}

function dropHeld(key: string): void {
	localStorage.removeItem(key);
	heldKeys?.delete(key);
}

/** The item and question a held key names; an item key may hold colons itself. */
function heldAsk(key: string): { item: string; question: number } {
	const at = key.lastIndexOf(":");
	return { item: key.slice(HELD.length, at), question: Number(key.slice(at + 1)) };
}

function heldAt(key: string): number | undefined {
	try {
		const at: unknown = JSON.parse(localStorage.getItem(key) ?? "null")?.at;
		return typeof at === "number" ? at : undefined;
	} catch {
		return undefined;
	}
}

/** Past the age limit. Answers held before they were dated have no age to go by. */
const expired = (at: number | undefined) => at !== undefined && Date.now() - at > HELD_MS;

/** Before a new ask is held: its item's earlier asks, the expired ones and the oldest over the cap go. */
function makeRoomToHold(item: string): void {
	const kept: { key: string; at: number }[] = [];
	for (const key of [...allHeldKeys()]) {
		const at = heldAt(key);
		if (heldAsk(key).item === item || expired(at)) dropHeld(key);
		// Answers held before they were dated count as the oldest.
		else kept.push({ key, at: at ?? 0 });
	}
	for (const { key } of kept.sort((a, b) => b.at - a.at).slice(HELD_MAX - 1)) dropHeld(key);
}

const heldAnswer = z.nullable(z.object({ selected: z.array(z.string()), other: z.string() }));
const heldRecord = z.object({ at: z.number(), answers: z.array(heldAnswer) });

const legacyBoth = z.object({ picks: z.array(z.string()), text: z.string() });

/** Answers held before picks and words were always told apart: a string that names an option was a pick. */
function legacyAnswer(answer: unknown, { options, multi }: ItemDecision): DecisionAnswer {
	if (Array.isArray(answer))
		return answerOf(
			answer.filter(pick => options.includes(pick)),
			"",
		);
	const both = legacyBoth.safeParse(answer);
	if (both.success)
		return answerOf(
			both.data.picks.filter(pick => options.includes(pick)),
			both.data.text,
		);
	if (typeof answer !== "string" || !answer) return null;
	if (options.includes(answer)) return [answer];
	const picks = answer.split(", ");
	return multi && picks.every(pick => options.includes(pick)) ? picks : answer;
}

/** The answers held on this device for `question` of `item`, one per question line (null: none). */
export function heldAnswers(item: string, question: number, decisions: readonly ItemDecision[]): DecisionAnswer[] {
	const key = heldKey(item, question);
	try {
		if (expired(heldAt(key))) dropHeld(key);
		const raw: unknown = JSON.parse(localStorage.getItem(key) ?? "[]");
		if (Array.isArray(raw)) return decisions.map((decision, index) => legacyAnswer(raw[index], decision));
		const { answers } = heldRecord.parse(raw);
		return decisions.map(({ options }, index) => {
			const answer = answers[index];
			return answer
				? answerOf(
						answer.selected.filter(pick => options.includes(pick)),
						answer.other,
					)
				: null;
		});
	} catch {
		return decisions.map(() => null);
	}
}

export function holdAnswers(item: string, question: number, answers: readonly DecisionAnswer[]): void {
	const key = heldKey(item, question);
	try {
		if (answers.every(answer => !answer)) {
			dropHeld(key);
			return;
		}
		if (!allHeldKeys().has(key)) makeRoomToHold(item);
		const record: z.infer<typeof heldRecord> = {
			at: Date.now(),
			answers: answers.map(answer => (answer ? { selected: picksOf(answer), other: writtenOf(answer) } : null)),
		};
		localStorage.setItem(key, JSON.stringify(record));
		allHeldKeys().add(key);
	} catch {
		// Storage full or off: the picks stay for this page only.
	}
}

// An ask answered elsewhere, replaced or closed leaves nothing held. An item missing from a host that is not fully
// read (offline, still loading) may be back, so only the age limit drops its answers.
function dropOverAsks({ state, hostLive }: ReturnType<typeof useBotsStore.getState>): void {
	try {
		for (const key of [...allHeldKeys()]) {
			const { item, question } = heldAsk(key);
			const split = item.indexOf("\0");
			const device = split < 0 ? undefined : item.slice(0, split);
			const row = listedItem(state, device, item.slice(split + 1));
			if (row ? row.closedAt || !row.question || (row.question.id ?? 0) !== question : hostLive(device))
				dropHeld(key);
		}
	} catch {
		// No storage: nothing is held.
	}
}

useBotsStore.subscribe(dropOverAsks);
dropOverAsks(useBotsStore.getState());
