import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AGENT_CONTROL_TOOLS } from "../../../../shared/agent-control";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { RunBotCards } from "./bot-card-kind";

describe("RunBotCards", () => {
	it("keeps a run's cards inside the turn's column, like the run's own row", () => {
		const messages = [
			{
				role: "assistant",
				content: [
					{ type: "toolCall", id: "call-1", name: AGENT_CONTROL_TOOLS.bot, arguments: { action: "offer" } },
				],
			},
		] as unknown as AgentMessage[];
		const html = renderToStaticMarkup(<RunBotCards messages={messages} />);
		expect(html).toContain("data-run-bot-cards");
		expect(html).toContain("ps-(--sc-editorial-inset)");
		expect(html).toContain("pe-(--sc-editorial-edge)");
	});

	it.each([
		{ action: "set", ask: "Choose a date" },
		{ action: "set", asks: [{ question: "Choose a date" }] },
	])("keeps the link to an owner question outside a folded run ($action)", args => {
		const messages: AgentMessage[] = [
			{
				role: "assistant",
				timestamp: 1,
				content: [{ type: "toolCall", id: "ask", name: AGENT_CONTROL_TOOLS.item, arguments: args }],
			},
		];
		expect(renderToStaticMarkup(<RunBotCards messages={messages} />)).toContain("data-run-bot-cards");
	});

	it("draws nothing for a run without a card", () => {
		const messages = [
			{ role: "assistant", content: [{ type: "toolCall", id: "call-1", name: "bash", arguments: {} }] },
		] as unknown as AgentMessage[];
		expect(renderToStaticMarkup(<RunBotCards messages={messages} />)).toBe("");
	});
});
