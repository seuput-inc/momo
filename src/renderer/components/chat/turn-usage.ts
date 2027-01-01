/**
 * What a finished turn used, for the line under its last reply (`rows/TurnMeta.tsx`): the model that answered, the
 * reasoning effort it ran at and the tokens of every request the turn made. A turn is a prompt and everything up to the next one (a steer joins its
 * run); each request's usage rides on its own assistant message, so the turn's figure is their sum, not the last
 * message's alone (a reply after forty tool calls would otherwise show one request of forty-one). A backend that
 * reports no usage can still name the model or reasoning effort.
 */
import { MAIL_CUSTOM_TYPE } from "../../../../resources/gui-bridge/agent-control-contracts";
import { concreteModelId } from "../../../shared/model-restore";
import type { AgentMessage } from "../../../shared/rpc-types";
import { replyEffort } from "../../lib/reply-metadata";
import type { HistoryRow } from "./chat-stream-utils";
import { drawsMessageActions } from "./MessageBubble";
import { readUsage, type TokenCounts } from "./token-counts";
import { isWorkReply } from "./work/work-turn";

export interface TurnUsage extends TokenCounts {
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
	a.inputBreakdown?.system === b.inputBreakdown?.system &&
	a.inputBreakdown?.tools === b.inputBreakdown?.tools &&
	a.inputBreakdown?.conversation === b.inputBreakdown?.conversation &&
	a.models.length === b.models.length &&
	a.models.every((model, index) => b.models[index] === model);

/**
 * The usage line of each finished turn, keyed by the row that shows it: the turn's last reply that draws its own
 * action row. `messages` is the transcript as the session holds it (the rows cut, fold and copy messages, but a copy
 * keeps its entry id, usage object or original text block). The active turn has none.
 * Reuse unchanged results so memoized rows skip them.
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
	// A live reply can precede both its entry id and usage. Compact rows retain the text block.
	const turnOfUsage = new Map<unknown, Turn>();
	const keyOf = (message: AgentMessage): unknown =>
		message.entryId ??
		message.usage ??
		(Array.isArray(message.content) ? message.content.find(block => block.type === "text") : undefined) ??
		message;
	let current: Turn | undefined;
	let lastAssistant: AgentMessage | undefined;
	for (const message of messages) {
		// Mail after an answer starts a new run. Mail arriving during a tool call belongs inside the open run.
		if (
			(message.role === "user" && !message.steering) ||
			(message.role === "custom" &&
				message.customType === MAIL_CUSTOM_TYPE &&
				lastAssistant &&
				isWorkReply(lastAssistant))
		) {
			current = undefined;
			lastAssistant = undefined;
			continue;
		}
		if (message.role !== "assistant") continue;
		lastAssistant = message;
		const usage = readUsage(message);
		const key = keyOf(message);
		const model = concreteModelId(message.model);
		if (!usage && !model && !replyEffort(message)) continue;
		if (!current) {
			current = { usage: { models: [], requests: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } };
		}
		if (usage) {
			current.usage.requests += 1;
			current.usage.input += usage.input + usage.cacheWrite;
			current.usage.output += usage.output;
			current.usage.cacheRead += usage.cacheRead;
			current.usage.cacheWrite += usage.cacheWrite;
			if (usage.inputBreakdown) {
				current.usage.inputBreakdown ??= { system: 0, tools: 0, conversation: 0 };
				const sum = current.usage.inputBreakdown;
				sum.system += usage.inputBreakdown.system;
				sum.tools += usage.inputBreakdown.tools;
				sum.conversation += usage.inputBreakdown.conversation;
			}
		}
		const selector = model && text(message.provider) ? `${text(message.provider)}/${model}` : model;
		if (selector && !current.usage.models.includes(selector)) current.usage.models.push(selector);
		turnOfUsage.set(key, current);
	}
	// A prompt after the newest usage already closed that turn; otherwise a working session is still inside it.
	const open = working ? current : undefined;
	const turns = new Set<Turn>();
	for (const row of rows) {
		if (row.kind !== "message" || row.message.role !== "assistant" || !drawsMessageActions(row.message)) continue;
		const key = keyOf(row.message);
		const turn = turnOfUsage.get(key);
		// agent_start can arrive before its prompt. A reply already shown as finished stays finished.
		if (!turn || (turn === open && !previous?.has(row))) continue;
		turn.row = row;
		turn.message = row.message;
		turns.add(turn);
	}
	const result = new Map<HistoryRow, TurnUsage>();
	for (const { usage, row, message } of turns) {
		if (!row || !message) continue;
		const built: TurnUsage = {
			...usage,
			model: concreteModelId(message.model) ?? "",
			provider: text(message.provider),
			thinkingLevel: replyEffort(message),
		};
		const before = previous?.get(row);
		result.set(row, before && sameTurnUsage(before, built) ? before : built);
	}
	return result;
}
