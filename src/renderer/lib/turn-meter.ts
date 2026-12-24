/**
 * Provider-reported run totals plus the paced stock AgentSession.tokenRate.rate() reading, and the model's wait: since
 * when the main loop's provider request has gone unanswered (`model_request`, bridge turn-stages.ts).
 */
import type { AgentMessage, AgentSessionEvent } from "../../shared/rpc-types";

export interface TurnMeter {
	startedAt: number | null;
	endedAt: number | null;
	finalTokens: number;
	liveReportedTokens: number;
	messageStartedAt: number | null;
	generationMs: number;
	rate: number | null;
	/** The first unanswered request of the model call in flight (this window's clock); null once answered. */
	modelWaitSince: number | null;
}
export const EMPTY_TURN_METER: TurnMeter = {
	startedAt: null,
	endedAt: null,
	finalTokens: 0,
	liveReportedTokens: 0,
	messageStartedAt: null,
	generationMs: 0,
	rate: null,
	modelWaitSince: null,
};
export function reportedOutputTokens(message: AgentMessage | undefined): number {
	const usage = message?.usage;
	if (usage == null || typeof usage !== "object") return 0;
	const output = (usage as Record<string, unknown>).output;
	return typeof output === "number" && Number.isFinite(output) && output > 0 ? output : 0;
}
export function turnMeterTokens(meter: TurnMeter): number {
	return meter.finalTokens + meter.liveReportedTokens;
}
/** Cached or instant replies have no useful throughput sample. */
function timedOutput(duration: unknown): duration is number {
	return typeof duration === "number" && Number.isFinite(duration) && duration > 100;
}
export function averageTokensPerSecond(tokens: number, generationMs: number): number {
	return tokens > 0 && timedOutput(generationMs) ? (tokens / generationMs) * 1000 : 0;
}
export function applyTurnMeterEvent(meter: TurnMeter, event: AgentSessionEvent, now: number): TurnMeter {
	switch (event.type) {
		case "token_rate":
			return { ...meter, rate: event.rate };
		case "model_request":
			// A body stock's provider sends again inside the call keeps the first request's time.
			if (event.phase === "sent") return meter.modelWaitSince === null ? { ...meter, modelWaitSince: now } : meter;
			return meter.modelWaitSince === null ? meter : { ...meter, modelWaitSince: null };
		case "agent_start":
			return { ...EMPTY_TURN_METER, startedAt: now, rate: meter.rate };
		case "message_start":
			if (event.message.role !== "assistant") return meter;
			return {
				...meter,
				startedAt: meter.startedAt ?? now,
				endedAt: null,
				liveReportedTokens: 0,
				messageStartedAt: now,
			};
		case "message_update": {
			const reported = reportedOutputTokens(event.message);
			const answered = meter.modelWaitSince === null ? meter : { ...meter, modelWaitSince: null };
			return reported > answered.liveReportedTokens ? { ...answered, liveReportedTokens: reported } : answered;
		}
		case "message_end":
			if (event.message.role !== "assistant" || meter.messageStartedAt == null) return meter;
			return {
				...meter,
				finalTokens: meter.finalTokens + reportedOutputTokens(event.message),
				generationMs: meter.generationMs + Math.max(0, now - meter.messageStartedAt),
				liveReportedTokens: 0,
				messageStartedAt: null,
			};
		case "agent_end":
			// An attempt stock retries ends its run unanswered; the retry's own status says what follows.
			return event.isTerminal === false
				? meter.modelWaitSince === null
					? meter
					: { ...meter, modelWaitSince: null }
				: { ...meter, endedAt: now, liveReportedTokens: 0, messageStartedAt: null, modelWaitSince: null };
		default:
			return meter;
	}
}

interface MessageUsage {
	totalTokens: number;
	input: number;
	output: number;
	cacheRead: number;
	cacheWrite: number;
	costTotal: number | undefined;
	costPartial: boolean;
	/** Several model calls added up, each of which resent the conversation (core `message_usage.rs` `sums_requests`). */
	aggregate: boolean;
}

/**
 * Narrow the pi-ai `usage` payload that rides on finalized assistant messages
 * (absent on other roles). Returns null when nothing billable was recorded —
 * aborted/errored turns carry an all-zero usage block not worth a row.
 */
export function readMessageUsage(usage: unknown): MessageUsage | null {
	if (usage == null || typeof usage !== "object") return null;
	const record = usage as Record<string, unknown>;
	const read = (key: string): number => {
		const value = record[key];
		return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : 0;
	};
	const input = read("input");
	const output = read("output");
	const cacheRead = read("cacheRead");
	const cacheWrite = read("cacheWrite");
	// Native messages split out cache tokens. Reasoning may already be included in output.
	const totalTokens = read("totalTokens") || input + output + cacheRead + cacheWrite;
	let costTotal: number | undefined;
	const cost = record.cost;
	if (cost != null && typeof cost === "object") {
		const total = (cost as Record<string, unknown>).total;
		if (typeof total === "number" && Number.isFinite(total) && total >= 0 && record.costKnown !== false)
			costTotal = total;
	}
	if (totalTokens === 0 && !costTotal) return null;
	return {
		totalTokens,
		input,
		output,
		cacheRead,
		cacheWrite,
		costTotal,
		costPartial: record.costPartial === true,
		aggregate: record.aggregate === true,
	};
}

/** Group-local totals. A price is partial only when some recorded usage lacks a price. */
export function summarizeMessagesUsage(messages: readonly AgentMessage[]) {
	let tokens = 0;
	let cost = 0;
	let priced = false;
	let unpriced = false;
	let timedTokens = 0;
	let durationMs = 0;
	for (const message of messages) {
		if (message.role !== "assistant") continue;
		const usage = readMessageUsage(message.usage);
		if (!usage) continue;
		tokens += usage.totalTokens;
		if (usage.costTotal !== undefined) {
			priced = true;
			cost += usage.costTotal;
			unpriced ||= usage.costPartial;
		} else {
			unpriced = true;
		}
		if (usage.output && timedOutput(message.duration)) {
			timedTokens += usage.output;
			durationMs += message.duration;
		}
	}
	return {
		tokens,
		cost,
		costKnown: priced,
		costPartial: priced && unpriced,
		rate: averageTokensPerSecond(timedTokens, durationMs),
	};
}
