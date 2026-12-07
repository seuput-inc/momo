/**
 * What a finished turn used, for the line under its last reply (`rows/TurnMeta.tsx`): the model that answered, the
 * reasoning effort it ran at and the tokens of every request the turn made. A turn is a prompt and everything up to the next one (a steer joins its
 * run); each request's usage rides on its own assistant message, so the turn's figure is their sum, not the last
 * message's alone (a reply after forty tool calls would otherwise show one request of forty-one). A backend that
 * reports no usage on its messages (the lanes other than OMP) still names the effort, so its turns draw the model and
 * the effort alone.
 */
import type { AgentMessage } from "../../../shared/rpc-types";
import type { HistoryRow } from "./chat-stream-utils";
import { drawsMessageActions } from "./MessageBubble";
import { readUsage } from "./UsageRow";

export interface TurnUsage {
	/** The model of the turn's last reply (the one the line sits under); empty when the message names none. */
	model: string;
	provider: string;
	/**
	 * The effort that reply's request ran at (`AgentMessage.thinkingLevel`): the level an `auto` session resolved for
	 * the turn, never `auto` itself. Empty when the message records none (one from before it was written).
	 */
	thinkingLevel: string;
	/** Every model the turn's requests ran on, `provider/id`, in order of first use. */
	models: readonly string[];
	/** Requests that recorded usage. */
	requests: number;
	/** Sent tokens that were not read from cache (input and cache writes), as the usage row counts them. */
	input: number;
	output: number;
	cacheRead: number;
	cacheWrite: number;
}

const text = (value: unknown): string => (typeof value === "string" ? value : "");

const sameTurnUsage = (a: TurnUsage, b: TurnUsage) =>
	a.model === b.model &&
	a.provider === b.provider &&
	a.thinkingLevel === b.thinkingLevel &&
	a.requests === b.requests &&
	a.input === b.input &&
	a.output === b.output &&
	a.cacheRead === b.cacheRead &&
	a.cacheWrite === b.cacheWrite &&
	a.models.length === b.models.length &&
	a.models.every((model, index) => b.models[index] === model);

/**
 * The usage line of each finished turn, keyed by the row that shows it: the turn's last reply that draws its own
 * action row. `messages` is the transcript as the session holds it (the rows cut, fold and copy messages, but a copy
 * keeps its message's `usage` object, which is how a row is matched to its turn; a message without one is matched by
 * its `entryId`). The turn the session still runs has none. `previous`: the last result, whose objects are kept when unchanged so memoized rows skip them.
 */
export function turnUsageRows(
	messages: readonly AgentMessage[],
	rows: readonly HistoryRow[],
	working: boolean,
	previous?: ReadonlyMap<HistoryRow, TurnUsage>,
): Map<HistoryRow, TurnUsage> {
	interface Turn {
		usage: Omit<TurnUsage, "model" | "provider" | "thinkingLevel" | "models"> & { models: string[] };
		row?: HistoryRow;
		message?: AgentMessage;
	}
	// By the message's `usage` object, else its `entryId`.
	const turnOfUsage = new Map<unknown, Turn>();
	const keyOf = (message: AgentMessage): unknown => message.usage ?? message.entryId;
	let current: Turn | undefined;
	let last: Turn | undefined;
	for (const message of messages) {
		if (message.role === "user" && !message.steering) {
			current = undefined;
			continue;
		}
		if (message.role !== "assistant") continue;
		const usage = readUsage(message);
		const key = keyOf(message);
		// A reply that records neither figures nor an effort says nothing about its turn.
		if (!usage && (!text(message.thinkingLevel) || key == null)) continue;
		if (!current) {
			current = { usage: { models: [], requests: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } };
			last = current;
		}
		if (usage) {
			current.usage.requests += 1;
			current.usage.input += usage.input + usage.cacheWrite;
			current.usage.output += usage.output;
			current.usage.cacheRead += usage.cacheRead;
			current.usage.cacheWrite += usage.cacheWrite;
		}
		const model = text(message.model);
		const selector = model && text(message.provider) ? `${text(message.provider)}/${model}` : model;
		if (selector && !current.usage.models.includes(selector)) current.usage.models.push(selector);
		turnOfUsage.set(key, current);
	}
	// A prompt after the newest usage already closed that turn; otherwise a working session is still inside it.
	const open = working && current !== undefined && current === last ? current : undefined;
	const turns = new Set<Turn>();
	for (const row of rows) {
		if (row.kind !== "message" || row.message.role !== "assistant" || !drawsMessageActions(row.message)) continue;
		const key = keyOf(row.message);
		const turn = key == null ? undefined : turnOfUsage.get(key);
		if (!turn || turn === open) continue;
		turn.row = row;
		turn.message = row.message;
		turns.add(turn);
	}
	const result = new Map<HistoryRow, TurnUsage>();
	for (const { usage, row, message } of turns) {
		if (!row || !message) continue;
		const built: TurnUsage = {
			...usage,
			model: text(message.model),
			provider: text(message.provider),
			thinkingLevel: text(message.thinkingLevel),
		};
		const before = previous?.get(row);
		result.set(row, before && sameTurnUsage(before, built) ? before : built);
	}
	return result;
}
