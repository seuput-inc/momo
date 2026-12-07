/**
 * The line under a finished turn (#74): the model that answered and the tokens of every request the turn made, on
 * the turn's last reply only; nothing for a turn still running or one that recorded neither; and never beside the
 * detailed usage row that already says it.
 */
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useModelStore } from "../../stores/model";
import { useSettingsStore } from "../../stores/settings";
import { buildHistoryRows, type HistoryRow } from "./chat-stream-utils";
import { MessageBubble } from "./MessageBubble";
import { TurnMeta } from "./rows/TurnMeta";
import { type TurnUsage, turnUsageRows } from "./turn-usage";

const usage = (input: number, output: number, cacheRead = 0, cacheWrite = 0) => ({
	input,
	output,
	cacheRead,
	cacheWrite,
});
const user = (text: string, extra: Partial<AgentMessage> = {}): AgentMessage => ({
	role: "user",
	content: [{ type: "text", text }],
	...extra,
});
const reply = (text: string, extra: Partial<AgentMessage> = {}): AgentMessage => ({
	role: "assistant",
	content: [{ type: "text", text }],
	stopReason: "stop",
	provider: "anthropic",
	model: "claude-opus-5-5",
	...extra,
});
const work = (id: string, extra: Partial<AgentMessage> = {}): AgentMessage =>
	reply("", {
		content: [{ type: "toolCall", id, name: "bash", arguments: { command: "ls" } }],
		stopReason: "toolUse",
		...extra,
	});
const result = (id: string): AgentMessage => ({
	role: "toolResult",
	toolCallId: id,
	toolName: "bash",
	content: [{ type: "text", text: "ok" }],
});

function shown(messages: AgentMessage[], working = false): [HistoryRow, TurnUsage][] {
	return [...turnUsageRows(messages, buildHistoryRows(messages, "compact"), working)];
}
const textOf = (row: HistoryRow) =>
	row.kind === "message" && Array.isArray(row.message.content) && row.message.content[0]?.type === "text"
		? row.message.content[0].text
		: "";

describe("turnUsageRows", () => {
	it("sums every request of the turn under its last reply, with the model that answered", () => {
		const turns = shown([
			user("go"),
			work("a", { usage: usage(100, 20, 1000, 50), provider: "openai", model: "gpt-6" }),
			result("a"),
			reply("Looking further.", {
				content: [{ type: "text", text: "Looking further." }],
				usage: usage(10, 5, 2000),
			}),
			work("b", { usage: usage(7, 3) }),
			result("b"),
			reply("Done.", { usage: usage(30, 40, 3000) }),
			user("next"),
			reply("Second.", { usage: usage(1, 2) }),
		]);
		expect(turns.map(([row]) => textOf(row))).toEqual(["Done.", "Second."]);
		expect(turns[0]?.[1]).toEqual({
			model: "claude-opus-5-5",
			provider: "anthropic",
			models: ["openai/gpt-6", "anthropic/claude-opus-5-5"],
			requests: 4,
			// Input counts cache writes with it, as the usage row does: 150 + 10 + 7 + 30.
			input: 197,
			output: 68,
			cacheRead: 6000,
			cacheWrite: 50,
		});
		expect(turns[1]?.[1]).toMatchObject({ requests: 1, input: 1, output: 2 });
	});

	it("counts a reply's text and the calls beside it once (the rows split one message in two)", () => {
		const both = reply("", {
			content: [
				{ type: "text", text: "I'll check." },
				{ type: "toolCall", id: "a", name: "bash", arguments: { command: "ls" } },
			],
			stopReason: "toolUse",
			usage: usage(100, 10),
		});
		const turns = shown([user("go"), both, result("a"), reply("Done.", { usage: usage(5, 5) })]);
		expect(turns).toHaveLength(1);
		expect(turns[0]?.[1]).toMatchObject({ requests: 2, input: 105, output: 15 });
	});

	it("draws none for the turn the session still runs, and keeps the finished ones", () => {
		const messages = [
			user("one"),
			reply("First.", { usage: usage(1, 1) }),
			user("two"),
			reply("So far.", { usage: usage(2, 2) }),
		];
		expect(shown(messages, true).map(([row]) => textOf(row))).toEqual(["First."]);
		expect(shown(messages).map(([row]) => textOf(row))).toEqual(["First.", "So far."]);
		// A prompt the running session has not answered yet closed the turn before it.
		expect(shown([...messages, user("three")], true).map(([row]) => textOf(row))).toEqual(["First.", "So far."]);
	});

	it("draws none for a turn that recorded no usage, and a steer does not split its turn", () => {
		expect(shown([user("go"), reply("No figures.")])).toEqual([]);
		const turns = shown([
			user("go"),
			work("a", { usage: usage(10, 1) }),
			result("a"),
			user("also this", { steering: true }),
			reply("Done.", { usage: usage(20, 2) }),
		]);
		expect(turns).toHaveLength(1);
		expect(turns[0]?.[1]).toMatchObject({ requests: 2, input: 30, output: 3 });
	});

	it("keeps an unchanged turn's object across rebuilds", () => {
		const messages = [user("go"), reply("Done.", { usage: usage(1, 1) })];
		const rows = buildHistoryRows(messages, "compact");
		const first = turnUsageRows(messages, rows, false);
		const second = turnUsageRows(messages, rows, false, first);
		expect([...second.values()][0]).toBe([...first.values()][0]);
	});
});

const turn: TurnUsage = {
	model: "claude-opus-5-5",
	provider: "anthropic",
	models: ["anthropic/claude-opus-5-5"],
	requests: 3,
	input: 12_400,
	output: 1_800,
	cacheRead: 155_200,
	cacheWrite: 900,
};
const render = (node: React.ReactNode) => renderToStaticMarkup(<I18nProvider>{node}</I18nProvider>);
const parts = (html: string) => [...html.matchAll(/data-turn-meta-part="([a-z]+)"/g)].map(match => match[1]);

// renderToStaticMarkup reads a store's initial state (see UsageRow.test.tsx).
const settings = useSettingsStore.getInitialState();
const models = useModelStore.getInitialState();
afterEach(() => {
	settings.showTokenUsage = false;
	models.availableModels = [];
});

describe("TurnMeta", () => {
	it("shows the model's catalog name without its provider, and the turn's tokens, with the rest in the tooltip", () => {
		models.availableModels = [
			{ provider: "anthropic", id: "claude-opus-5-5", name: "Claude Opus 5.5" },
		] as typeof models.availableModels;
		const html = render(<TurnMeta usage={turn} />);
		expect(parts(html)).toEqual(["model", "tokens"]);
		expect(html).toContain(">Opus 5.5<");
		expect(html).toContain("12.4k");
		expect(html).toContain("1.8k");
		expect(html).toContain("155.2k");
		const title = /title="([^"]*)"/.exec(html)?.[1] ?? "";
		expect(title.split("\n")).toEqual([
			"anthropic/claude-opus-5-5",
			"12,400 input tokens",
			"1,800 output tokens",
			"155,200 cached input tokens",
			"900 cache write tokens",
			"3 requests",
		]);
	});

	it("leaves out what the turn did not record instead of an empty part or a zero", () => {
		const noModel = render(<TurnMeta usage={{ ...turn, model: "", provider: "", models: [] }} />);
		expect(parts(noModel)).toEqual(["tokens"]);
		const noTokens = render(<TurnMeta usage={{ ...turn, input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }} />);
		expect(parts(noTokens)).toEqual(["model"]);
		expect(noTokens).not.toMatch(/>0</);
		expect(render(<TurnMeta usage={{ ...turn, model: "", input: 0, output: 0, cacheRead: 0 }} />)).toBe("");
	});
});

describe("MessageBubble turn line", () => {
	const message = reply("Done.", { usage: usage(204, 565, 155_200), timestamp: "2026-08-02T12:00:00.000Z" });

	it("draws the turn's line under the reply that ends it, and none under any other reply", () => {
		expect(render(<MessageBubble message={message} turnUsage={turn} />)).toContain("data-turn-meta");
		expect(render(<MessageBubble message={message} />)).not.toContain("data-turn-meta");
		expect(render(<MessageBubble compact message={message} turnUsage={turn} />)).not.toContain("data-turn-meta");
	});

	it("says nothing twice: the detailed usage row, when on, is the reply's line", () => {
		settings.showTokenUsage = true;
		const html = render(<MessageBubble message={message} turnUsage={turn} />);
		expect(html).toContain("omp-usage-row");
		expect(html).not.toContain("data-turn-meta");
	});
});
