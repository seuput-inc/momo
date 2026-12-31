import { readMessageUsage } from "../../lib/turn-meter";

interface InputBreakdown {
	system: number;
	tools: number;
	conversation: number;
}

export interface TokenCounts {
	/** Fresh input includes cache writes. Reads are a separate, disjoint part of the prompt. */
	input: number;
	cacheWrite: number;
	cacheRead: number;
	output: number;
	/** Only requests with a complete, usable estimate contribute to these counts. */
	inputBreakdown?: InputBreakdown;
}

/** Scale each request's weights to its own measured input. Round cumulative boundaries so no token is lost. */
function inputBreakdown(raw: unknown, prompt: number): InputBreakdown | undefined {
	if (!prompt || !raw || typeof raw !== "object" || !("inputBreakdown" in raw)) return;
	const estimate = raw.inputBreakdown;
	if (!estimate || typeof estimate !== "object") return;
	const { system, tools, conversation } = estimate as Record<string, unknown>;
	const valid = (n: unknown): n is number => typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
	if (!valid(system) || !valid(tools) || !valid(conversation)) return;
	const total = system + tools + conversation;
	if (!total || !Number.isSafeInteger(total)) return;
	const first = Math.round((system / total) * prompt);
	const second = Math.round(((system + tools) / total) * prompt);
	return { system: first, tools: second - first, conversation: prompt - second };
}

export function readUsage(message: { role?: string; usage?: unknown }) {
	const usage = readMessageUsage(message.usage);
	if (!usage) return null;
	const prompt = usage.input + usage.cacheWrite + usage.cacheRead;
	return { ...usage, inputBreakdown: inputBreakdown(message.usage, prompt) };
}
