/**
 * The line under a finished turn (#74): the model that answered and the tokens of every request the turn made, on
 * the turn's last reply only; nothing for a turn still running or one that recorded neither; and never beside the
 * detailed usage row that already says it. Beside the model, the reasoning effort the turn really ran at (#75): the
 * level an `auto` session resolved, a chosen level as it is, and nothing for a reply that records none.
 */
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useModelStore } from "../../stores/model";
import { useSettingsStore } from "../../stores/settings";
import { readStyles } from "../../styles/stylesheet-test-source";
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
	it("weights input categories by each measured prompt, including reads and writes exactly once", () => {
		const messages = [
			user("go"),
			work("a", { usage: { ...usage(12, 20, 60, 8), inputBreakdown: { system: 1, tools: 2, conversation: 1 } } }),
			result("a"),
			reply("Done.", { usage: { ...usage(20, 5), inputBreakdown: { system: 0, tools: 0, conversation: 50 } } }),
		];
		const rows = buildHistoryRows(messages, "compact");
		const first = turnUsageRows(messages, rows, false);
		const turn = [...first.values()][0];
		expect(turn).toMatchObject({
			input: 40,
			output: 25,
			cacheRead: 60,
			cacheWrite: 8,
			inputBreakdown: { system: 20, tools: 40, conversation: 40 },
		});
		expect([...turnUsageRows(messages, rows, false, first).values()][0]).toBe(turn);
		// A corrected allocation with unchanged totals must invalidate a memoized row.
		messages[1].usage = { ...usage(12, 20, 60, 8), inputBreakdown: { system: 1, tools: 1, conversation: 2 } };
		expect([...turnUsageRows(messages, rows, false, first).values()][0].inputBreakdown).toEqual({
			system: 20,
			tools: 20,
			conversation: 60,
		});
	});

	it("does not assign an unclassified request to the other request's categories", () => {
		for (const inputBreakdown of [undefined, { system: -1, tools: 1, conversation: 2 }, { system: 1, tools: "1" }]) {
			const [[, turn]] = shown([
				user("go"),
				work("a", { usage: { ...usage(100, 2), inputBreakdown } }),
				result("a"),
				reply("Done.", { usage: { ...usage(3, 1), inputBreakdown: { system: 1, tools: 1, conversation: 1 } } }),
			]);
			expect(turn.inputBreakdown).toEqual({ system: 1, tools: 1, conversation: 1 });
		}
	});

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
			thinkingLevel: "",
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

	it("omits a legacy role selector from the model label and the turn's list of models", () => {
		expect(shown([user("go"), reply("Done.", { model: "@default" })])).toEqual([]);
		const turns = shown([
			user("go"),
			work("a", { model: "@default", usage: usage(2, 1) }),
			result("a"),
			reply("Done.", { model: "google/@default", usage: usage(3, 2) }),
		]);
		expect(turns[0]?.[1]).toMatchObject({ model: "", models: [], requests: 2, input: 5, output: 3 });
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

	it("draws none for a turn that recorded no metadata, and a steer does not split its turn", () => {
		expect(shown([user("go"), reply("No figures.", { model: undefined })])).toEqual([]);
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

	it("names the effort each turn's last reply ran at: what auto resolved, a chosen level, none when unrecorded", () => {
		// The hosts write the level the request really ran at on the reply; an auto session's is never "auto".
		const turns = shown([
			user("design the cache"),
			work("a", { usage: usage(10, 1), thinkingLevel: "high" }),
			result("a"),
			reply("Designed.", { usage: usage(20, 2), thinkingLevel: "high" }),
			user("rename it"),
			reply("Renamed.", { usage: usage(5, 1), thinkingLevel: "low" }),
			user("thanks"),
			reply("Welcome.", { usage: usage(1, 1) }),
		]);
		expect(turns.map(([row, turn]) => [textOf(row), turn.thinkingLevel])).toEqual([
			["Designed.", "high"],
			["Renamed.", "low"],
			["Welcome.", ""],
		]);
	});

	it("draws the model and effort of a turn whose backend reports no usage, matched by entry id", () => {
		const messages = [
			user("go"),
			work("a", { entryId: "s:1", provider: undefined, model: "gpt-6", thinkingLevel: "medium" }),
			result("a"),
			reply("Done.", { entryId: "s:2", provider: undefined, model: "gpt-6", thinkingLevel: "medium" }),
			user("again"),
			reply("Still running.", { entryId: "s:3", thinkingLevel: "high" }),
		];
		const turns = shown(messages, true);
		expect(turns.map(([row]) => textOf(row))).toEqual(["Done."]);
		expect(turns[0]?.[1]).toEqual({
			model: "gpt-6",
			provider: "",
			thinkingLevel: "medium",
			models: ["gpt-6"],
			requests: 0,
			input: 0,
			output: 0,
			cacheRead: 0,
			cacheWrite: 0,
		});
		expect(shown(messages).map(([, turn]) => turn.thinkingLevel)).toEqual(["medium", "high"]);
		// A change of effort alone is a new object: the memoized row redraws.
		const rows = buildHistoryRows(messages, "compact");
		const first = turnUsageRows(messages, rows, false);
		const changed = messages.map(message =>
			message.entryId === "s:2" ? { ...message, thinkingLevel: "low" } : message,
		);
		const second = turnUsageRows(changed, buildHistoryRows(changed, "compact"), false, first);
		expect([...second.values()][0]?.thinkingLevel).toBe("low");
	});

	it("keeps a model without usage and resolves alternate effort fields on split live replies", () => {
		const turns = shown([
			user("one"),
			reply("First."),
			user("two"),
			reply("", {
				model: "gemini-4-neon",
				thinkingLevel: "auto",
				reasoningEffort: "high",
				content: [
					{ type: "thinking", thinking: "plan" },
					{ type: "text", text: "Second." },
				],
			}),
			user("three"),
			reply("Third.", { thinkingLevel: "auto", thinkingAutoResolved: "low" }),
		]);
		expect(turns.map(([row, meta]) => [textOf(row), meta.model, meta.thinkingLevel])).toEqual([
			["First.", "claude-opus-5-5", ""],
			["Second.", "gemini-4-neon", "high"],
			["Third.", "claude-opus-5-5", "low"],
		]);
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
	thinkingLevel: "",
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
	models.model = null;
});

describe("TurnMeta", () => {
	it("uses a paired tab's matching live model while its catalog is empty", () => {
		const usage = { ...turn, provider: "fixture", model: "local-fixture", models: [] };
		models.model = { provider: "fixture", id: "local-fixture", name: "Local fixture" } as typeof models.model;
		expect(render(<TurnMeta usage={usage} />)).toContain(">Local fixture<");
		expect(render(<TurnMeta usage={{ ...usage, provider: "other" }} />)).toContain(">local-fixture<");
		expect(render(<TurnMeta usage={{ ...usage, model: "previous" }} />)).toContain(">previous<");
		models.availableModels = [
			{ provider: "fixture", id: "local-fixture", name: "Catalog name" },
		] as typeof models.availableModels;
		expect(render(<TurnMeta usage={usage} />)).toContain(">Catalog name<");
	});

	it("pairs a bare Gemini id with its mark and preserves the full id on hover", () => {
		const html = render(<TurnMeta usage={{ ...turn, model: "gemini-4-neon", provider: "", models: [] }} />);
		expect(html).toContain('data-provider-mark="gemini"');
		expect(html).toContain(">4 Neon<");
		expect(html).toContain('title="gemini-4-neon"');
	});

	it("shows the model's catalog name without its provider, and the turn's tokens, with the rest in the tooltip", () => {
		models.availableModels = [
			{ provider: "anthropic", id: "claude-opus-5-5", name: "Claude Opus 5.5" },
		] as typeof models.availableModels;
		const html = render(<TurnMeta usage={turn} />);
		expect(parts(html)).toEqual(["model", "tokens"]);
		expect(html).toContain('aria-label="Turn token breakdown"');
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

describe("TurnMeta alignment", () => {
	it("starts the provider's symbol on the reply's text column, not set in by its slot (#106)", () => {
		// The symbol is drawn at the glyph size here, inside a slot sized for a model list: centred in it, the line
		// began 4 px right of the lines above. The slot takes the glyph's width; a first-letter square keeps its own.
		const html = render(<TurnMeta usage={turn} />);
		expect(html).toMatch(/data-provider-mark="(?!fallback)[a-z-]+"/);
		expect(html).toContain("size-4");
		expect(html).not.toContain("size-5");
		const fallback = render(<TurnMeta usage={{ ...turn, provider: "acme-gateway" }} />);
		expect(fallback).toContain('data-provider-mark="fallback"');
		expect(fallback).toContain("size-4");
		expect(fallback).not.toContain("size-5");
		const rule = (selector: string) => {
			const stylesheet = readStyles("components");
			const start = stylesheet.indexOf(`\n${selector} {`);
			return start < 0 ? "" : stylesheet.slice(start, stylesheet.indexOf("}", start));
		};
		expect(rule('.omp-turn-meta [data-provider-mark]:not([data-provider-mark="fallback"])')).toContain("width: auto");
		expect(rule(".omp-turn-meta svg")).toContain("width: var(--sc-icon-glyph-fill)");
	});
});

describe("TurnMeta effort", () => {
	const effortOf = (html: string) => />([^<]*)<\/span><\/span><span class="omp-turn-meta-tokens"/.exec(html)?.[1];

	it("names the level the turn ran at beside the model, in the picker's words, and in the tooltip", () => {
		const html = render(<TurnMeta usage={{ ...turn, thinkingLevel: "high" }} />);
		expect(parts(html)).toEqual(["model", "effort", "tokens"]);
		expect(effortOf(html)).toBe("· High");
		expect((/title="([^"]*)"/.exec(html)?.[1] ?? "").split("\n").slice(0, 2)).toEqual([
			"anthropic/claude-opus-5-5",
			"Thinking level: High",
		]);
		for (const [level, name] of [
			["off", "Off"],
			["minimal", "Minimal"],
			["low", "Low"],
			["medium", "Medium"],
			["xhigh", "XHigh"],
			["max", "Max"],
			// A level Momo has no name for reads as its provider spells it.
			["turbo", "turbo"],
		]) {
			expect(effortOf(render(<TurnMeta usage={{ ...turn, thinkingLevel: level ?? "" }} />))).toBe(`· ${name}`);
		}
	});

	it("leaves the effort out of a turn that records none, and draws it alone with the model when there are no tokens", () => {
		const none = render(<TurnMeta usage={turn} />);
		expect(parts(none)).toEqual(["model", "tokens"]);
		expect(none).not.toContain("Thinking level");
		const bare = { ...turn, thinkingLevel: "medium", requests: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0 };
		const noTokens = render(<TurnMeta usage={bare} />);
		expect(parts(noTokens)).toEqual(["model", "effort"]);
		expect(noTokens).toContain("· Medium");
		const alone = render(<TurnMeta usage={{ ...bare, model: "", provider: "", models: [] }} />);
		expect(parts(alone)).toEqual(["effort"]);
		expect(alone).toContain(">Medium<");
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
		const html = render(
			<MessageBubble
				message={{ ...message, reasoningEffort: "high" }}
				turnUsage={{ ...turn, thinkingLevel: "high" }}
			/>,
		);
		expect(html).toContain("· High");
		expect(html).toContain("Thinking level: High");
		expect(html).toContain("omp-usage-row");
		expect(html).toContain('aria-label="Request token breakdown"');
		expect(html).not.toContain("data-turn-meta");
	});
});
