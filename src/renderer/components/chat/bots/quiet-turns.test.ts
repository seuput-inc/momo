import { describe, expect, it } from "vitest";
import cases from "../../../../../native/momo/crates/agentctl/src/schedules/quiet_result_cases.json" with {
	type: "json",
};
import type { AgentMessage } from "../../../../shared/rpc-types";
import { compactBotHistory } from "./compact-history";
import {
	bareNoReply,
	quietMarker,
	streamingReplyText,
	withoutBareNoReply,
	withoutNoReply,
	withoutNoReplyTail,
} from "./quiet-turns";

const marker: AgentMessage = { role: "assistant", stopReason: "stop", content: "**NO_REPLY**" };
const quote: AgentMessage = { role: "user", content: "NO_REPLY" };
const result: AgentMessage = { ...marker, content: "Changes saved.\nNO_REPLY" };
const call = (name: string): AgentMessage => ({
	role: "assistant",
	stopReason: "toolUse",
	content: [{ type: "toolCall", name, id: "r1", arguments: {} }],
});
const reply = (toolName: string): AgentMessage => ({
	role: "toolResult",
	toolName,
	toolCallId: "r1",
	isError: false,
	content: "fixture",
});
const advisor = (severity: string): AgentMessage => ({
	role: "custom",
	customType: "advisor",
	details: { notes: [{ severity, note: "advice" }] },
});

describe("compact bot history", () => {
	it("omits consecutive internal lookup turns without losing the preceding answer or a later question", () => {
		const question: AgentMessage = {
			role: "custom",
			customType: "momo.mail",
			details: { kind: "question" },
			content: "Continue?",
		};
		const read = call("read");
		const readWithMarkers: AgentMessage = {
			...read,
			content: [...(Array.isArray(read.content) ? read.content : []), { type: "text", text: "NO_REPLY\nNO_REPLY" }],
		};
		const quietly = [advisor("nit"), readWithMarkers, reply("read"), marker];
		const journal = [quote, result, ...quietly, ...quietly, question];
		expect(compactBotHistory(journal)).toEqual([quote, result, question]);
		expect(journal.filter(entry => entry === marker)).toHaveLength(2);
	});
	it.each(["ask", "a2ui", "write", "bash"])("retains %s and its response even before a quiet ending", name => {
		const pair = [call(name), reply(name)];
		expect(compactBotHistory([...pair, marker])).toEqual(pair);
	});
	it("keeps thinking blocks addressed to the reader even beside a marker", () => {
		const narrated: AgentMessage = {
			...marker,
			content: [
				{ type: "thinking", narration: true, thinking: "Please review the report." },
				{ type: "text", text: "NO_REPLY" },
			],
		};
		expect(compactBotHistory([narrated])).toEqual([narrated]);
	});
	it("keeps an incomplete lookup, a failed result, mismatched call ID, an advisor blocker and an interrupted reply", () => {
		const interrupted = { ...marker, stopReason: "aborted" };
		for (const entries of [
			[call("read")],
			[call("read"), { ...reply("read"), isError: true }],
			[call("read"), { ...reply("read"), toolCallId: "other" }],
			[advisor("blocker")],
			[interrupted],
		])
			expect(compactBotHistory([...entries, marker])).toEqual(entries);
		expect(compactBotHistory([quote, interrupted, result])).toEqual([quote, interrupted, result]);
	});
});

describe("bare NO_REPLY answers outside a bot chat", () => {
	const bare: AgentMessage = { role: "assistant", stopReason: "stop", content: "  NO_REPLY\n" };
	const blocks: AgentMessage = {
		role: "assistant",
		stopReason: "stop",
		content: [
			{ type: "thinking", thinking: "nothing new" },
			{ type: "text", text: "NO_REPLY" },
		],
	};
	it("drops an answer that is only NO_REPLY (including Markdown dressing)", () => {
		expect(bareNoReply(bare)).toBe(true);
		expect(bareNoReply(blocks)).toBe(true);
		expect(bareNoReply(marker)).toBe(true);
		for (const dressed of ["**NO_REPLY**", "`NO_REPLY`", "NO_REPLY.", "- NO_REPLY"]) {
			expect(bareNoReply({ role: "assistant", stopReason: "stop", content: dressed }), dressed).toBe(true);
		}
		const prompt: AgentMessage = { role: "user", content: "check the build" };
		expect(withoutBareNoReply([prompt, bare, blocks, marker])).toEqual([prompt]);
	});
	it("keeps NO_REPLY in words, a longer answer, a person's quotation, an error and a tool call", () => {
		const kept: AgentMessage[] = [
			quote,
			{ role: "assistant", stopReason: "stop", content: "Reply with NO_REPLY when idle." },
			{ ...bare, errorMessage: "boom" },
			{ ...bare, stopReason: "error" },
			{ ...bare, stopReason: "aborted" },
			{ ...bare, stopReason: "length" },
			{ ...bare, cancelled: true },
			{ ...bare, steering: true },
			{ role: "assistant", stopReason: "end_turn", content: "NO_REPLY가 아직 안고쳐졌고 계속 보입니다." },
			{ role: "assistant", stopReason: "stop", content: "NO_REPLY 또 있네" },
			{ role: "assistant", stopReason: "stop", content: "NO_REPLY를 숨겼습니다" },
			{ role: "assistant", content: [{ type: "text", text: "`NO_REPLY` is hidden now." }] },
		];
		for (const message of kept) expect(bareNoReply(message)).toBe(false);
		expect(withoutBareNoReply(kept)).toBe(kept);
	});
	it("treats repeated marker lines and blocks as one quiet answer, including in compact bot history", () => {
		const token = { type: "text", text: "NO_REPLY" } as const;
		for (const content of [
			[token, token],
			["NO_REPLY\n*", "*NO_RE", "PLY**", "NO_REPLY"].map(text => ({ type: "text" as const, text })),
			[{ type: "text", text: "NO_REPLY\n\nNO_REPLY" }],
			[{ type: "thinking", thinking: "checked" }, token, { type: "text", text: "  `NO_REPLY`  " }],
			"NO_REPLY\r\n\r\n**NO_REPLY**\r\n- `NO_REPLY`.",
		] satisfies AgentMessage["content"][]) {
			const answer = { ...marker, content };
			expect(quietMarker(answer)).toBe(true);
			expect(withoutNoReply(answer)).toBeNull();
			expect(compactBotHistory([call("read"), reply("read"), answer])).toEqual([]);
		}
	});
	it("hides decorated markers at every text chunk boundary in live and completed answers", () => {
		const raw = "NO_REPLY\n\n- **NO_REPLY**.\n  `NO_REPLY`  ";
		for (let cut = 1; cut < raw.length; cut++) {
			const content = [raw.slice(0, cut), raw.slice(cut)].map(text => ({ type: "text" as const, text }));
			expect(withoutNoReply({ ...marker, content }), `cut at ${cut}`).toBeNull();
			const shown = streamingReplyText({
				streamingText: raw,
				streamingTextBlocks: [
					{ index: 0, start: 0 },
					{ index: 1, start: cut },
				],
			});
			expect(shown.trim(), `live cut at ${cut}`).toBe("");
		}
	});
	it("retains the two calls in order when each is followed by a quiet marker", () => {
		const first = { type: "toolCall", name: "bash", id: "c1", arguments: {} } as const;
		const second = { ...first, id: "c2" };
		const token = { type: "text", text: "NO_REPLY" } as const;
		const work = { ...marker, content: [first, token, second, token] };
		expect(withoutNoReply(work)).toEqual({ ...work, content: [first, second] });
	});
	it("strips only the trailing marker lines from prose, including narrated text", () => {
		const body = "NO_REPLY 처리를 수정했습니다";
		const text = `${body}\n\nNO_REPLY\n**NO_REPLY**`;
		expect(withoutNoReply({ ...marker, content: text })).toEqual({ ...marker, content: body });
		for (const block of [
			{ type: "text", text },
			{ type: "thinking", narration: true, thinking: text },
		] as const) {
			const clean = block.type === "text" ? { ...block, text: body } : { ...block, thinking: body };
			expect(withoutNoReply({ ...marker, content: [block] })).toEqual({ ...marker, content: [clean] });
		}
	});
	it.each([
		["end_turn", "end_turn"],
		["endTurn", "endTurn"],
		["completed", "completed"],
		["unset", undefined],
		["JSON null", null as unknown as string | undefined],
		["empty string", ""],
	])("drops a bare answer whose backend ends it with %s (ACP, Antigravity)", (_, stopReason) => {
		const acp: AgentMessage = { role: "assistant", stopReason, content: [{ type: "text", text: " NO_REPLY " }] };
		expect(bareNoReply(acp)).toBe(true);
		expect(quietMarker(acp)).toBe(true);
		expect(bareNoReply({ ...blocks, stopReason })).toBe(true);
	});
	it("drops NO_REPLY split across multiple text blocks, with or without thinking/tool calls", () => {
		const split: AgentMessage = {
			role: "assistant",
			stopReason: "stop",
			content: [
				{ type: "text", text: "NO_" },
				{ type: "text", text: "REPLY" },
			],
		};
		expect(bareNoReply(split)).toBe(true);
		expect(quietMarker(split)).toBe(true);
		const withThinking: AgentMessage = {
			role: "assistant",
			stopReason: null as unknown as string,
			content: [
				{ type: "thinking", thinking: "nothing to report" },
				{ type: "text", text: "NO" },
				{ type: "text", text: "_" },
				{ type: "text", text: "REPLY\n" },
			],
		};
		expect(bareNoReply(withThinking)).toBe(true);
		expect(quietMarker(withThinking)).toBe(true);
		const narratedNoReply: AgentMessage = {
			role: "assistant",
			stopReason: "stop",
			content: [{ type: "thinking", narration: true, thinking: "NO_REPLY" }],
		};
		expect(bareNoReply(narratedNoReply)).toBe(true);
		const narratedProseWithNoReply: AgentMessage = {
			role: "assistant",
			stopReason: "stop",
			content: [
				{ type: "thinking", narration: true, thinking: "Please review the report." },
				{ type: "text", text: "NO_" },
				{ type: "text", text: "REPLY" },
			],
		};
		expect(withoutNoReply(narratedProseWithNoReply)).toEqual({
			...narratedProseWithNoReply,
			content: [{ type: "thinking", narration: true, thinking: "Please review the report." }],
		});
		const call = { type: "toolCall", name: "bash", id: "c2", arguments: {} } as const;
		const splitWithTool: AgentMessage = {
			role: "assistant",
			stopReason: "toolUse",
			content: [call, { type: "text", text: "NO_" }, { type: "text", text: "REPLY" }],
		};
		expect(withoutNoReply(splitWithTool)).toEqual({ ...splitWithTool, content: [call] });
	});
	it("keeps the calls of a reply that wrote a bare NO_REPLY beside them, without the text", () => {
		const calls = [
			{ type: "thinking", thinking: "checking" },
			{ type: "toolCall", name: "bash", id: "c1", arguments: {} },
		] as const;
		for (const stopReason of ["toolUse", "stop", "end_turn", undefined]) {
			const working: AgentMessage = {
				role: "assistant",
				stopReason,
				content: [calls[0], { type: "text", text: "\nNO_REPLY\n" }, calls[1]],
			};
			expect(bareNoReply(working)).toBe(false);
			expect(withoutNoReply(working)).toEqual({ ...working, content: [...calls] });
		}
	});
	it("drops the four NO_REPLY answers after a work card and keeps the card (the owner's screenshot)", () => {
		const prompt: AgentMessage = { role: "user", content: "watch the build" };
		const work: AgentMessage = {
			role: "assistant",
			stopReason: "toolUse",
			content: [
				{ type: "toolCall", name: "bash", id: "c1", arguments: {} },
				{ type: "text", text: "NO_REPLY" },
			],
		};
		const result: AgentMessage = {
			role: "toolResult",
			toolName: "bash",
			toolCallId: "c1",
			isError: false,
			content: "ok",
		};
		const quiet: AgentMessage[] = [
			{ role: "assistant", stopReason: "end_turn", content: "NO_REPLY" },
			{ role: "assistant", content: [{ type: "text", text: "NO_REPLY" }] },
			{ role: "assistant", stopReason: "stop", content: [{ type: "text", text: "NO_REPLY\n" }] },
			{
				role: "assistant",
				stopReason: "end_turn",
				content: [
					{ type: "thinking", thinking: "idle" },
					{ type: "text", text: "NO_REPLY" },
				],
			},
		];
		const shown = withoutBareNoReply([prompt, work, result, ...quiet]);
		expect(shown).toEqual([prompt, { ...work, content: [work.content?.[0]] }, result]);
		expect(shown[0]).toBe(prompt);
		expect(shown[2]).toBe(result);
	});
	it("keeps the other words of a reply when only one of its text blocks is a bare NO_REPLY", () => {
		const said: AgentMessage = {
			role: "assistant",
			stopReason: "end_turn",
			content: [
				{ type: "text", text: "Build is green." },
				{ type: "text", text: "NO_REPLY" },
			],
		};
		expect(withoutNoReply(said)).toEqual({ ...said, content: [{ type: "text", text: "Build is green." }] });
	});
});

describe("live NO_REPLY text", () => {
	it("holds every prefix of a marker-led quiet answer", () => {
		for (const text of cases.quiet.filter(text => text.startsWith("NO_REPLY")))
			for (let end = 1; end <= text.length; end++) {
				const prefix = text.slice(0, end);
				expect.soft(withoutNoReplyTail(prefix, true), JSON.stringify(prefix)).toBe("");
			}
	});

	it("never flashes a Neon retry, even across four attempts and a partial final marker (#1130)", () => {
		const attempt = cases.quiet.find(text => text.startsWith("NO_REPLY回归"));
		if (!attempt) throw new Error("Missing Neon regression case");
		for (const separator of ["", "\n"]) {
			const raw = Array(4).fill(attempt).join(separator);
			for (let end = 1; end <= raw.length; end++) {
				const streamingText = raw.slice(0, end);
				expect(withoutNoReplyTail(streamingText, true), `prefix ${end}`).toBe("");
				expect(
					streamingReplyText({
						streamingText,
						streamingTextBlocks: [
							{ index: 0, start: 0 },
							{ index: 1, start: Math.floor(end / 2) },
						],
					}),
					`split prefix ${end}`,
				).toBe("");
			}
			const answer = { ...marker, content: raw };
			expect(withoutNoReply(answer)).toBeNull();
			expect(compactBotHistory([quote, answer])).toEqual([quote]);
			expect(withoutNoReply({ role: "user", content: raw })?.content).toBe(raw);
			expect(withoutNoReply({ ...answer, stopReason: "error" })?.content).toBe(raw);
		}
	});

	it("draws no streaming row for a bare NO_REPLY or its first letters (including Markdown dressing)", () => {
		for (const text of [
			"NO_",
			"NO_REP",
			"NO_REPLY",
			" NO_REPLY\n",
			"**NO_",
			"`NO_REP",
			"**NO_REPLY**",
			"`NO_REPLY`",
			"NO_REPLY.",
			"- NO_REPLY",
		]) {
			expect(withoutNoReplyTail(text, true), text).toBe("");
		}
	});
	it("streams any other reply, including one that mentions NO_REPLY", () => {
		for (const text of [
			"No",
			"NO_REPLY가 아직 안고쳐졌고",
			"NO_REPLY 또 있네",
			"NO_REPLY를 숨겼습니다",
			"NO_REPLY 필터를 고쳤습니다.",
			"마지막 줄에 NO_REPLY를 넣으면 숨겨집니다.",
			"NO_REPLY is the marker. `NO_REPLY`.",
			"NO_REPLY API behavior changed.",
			"`NO_REPLY` is hidden now.",
			"Done. NO_REPLY",
			"NOTE",
		]) {
			expect(withoutNoReplyTail(text, true), text).toBe(text);
		}
	});
});

describe("tokens a model leaves after its marker (#1007)", () => {
	const shot = "NO_REPLY 折\n\n折\n\n折";
	const answer = (...texts: string[]): AgentMessage => ({
		role: "assistant",
		stopReason: "end_turn",
		content: texts.map(text => ({ type: "text", text })),
	});
	const live = (text: string, cut: number) =>
		streamingReplyText({
			streamingText: text,
			streamingTextBlocks: [
				{ index: 0, start: 0 },
				{ index: 1, start: cut },
			],
		});

	it("draws what the shared rule says, live and reloaded", () => {
		for (const text of cases.quiet) {
			expect(withoutNoReplyTail(text), JSON.stringify(text)).not.toContain("NO_REPLY");
			expect(withoutNoReplyTail(text, true), JSON.stringify(text)).not.toContain("NO_REPLY");
		}
		for (const text of cases.loud) {
			expect(withoutNoReplyTail(text), JSON.stringify(text)).toBe(text);
			expect(withoutNoReply(answer(text)), JSON.stringify(text)).toEqual(answer(text));
		}
	});
	it("hides them at every step of the stream and at every block boundary", () => {
		for (let cut = 1; cut < shot.length; cut++) {
			expect(withoutNoReplyTail(shot.slice(0, cut), true), `streamed ${cut}`).toBe("");
			expect(withoutNoReply(answer(shot.slice(0, cut), shot.slice(cut))), `cut at ${cut}`).toBeNull();
			expect(live(shot, cut).trim(), `live cut at ${cut}`).toBe("");
		}
		expect(withoutNoReply(answer("NO_REPLY 折\n\n", "折\n\n", "折"))).toBeNull();
		expect(compactBotHistory([call("read"), reply("read"), answer(shot)])).toEqual([]);
	});
	it("keeps the words before the marker, and every word once more than leftovers follow", () => {
		expect(withoutNoReplyTail(`워커를 다시 시작했습니다.\n\n${shot}`)).toBe("워커를 다시 시작했습니다.");
		const explained = `${shot} 문자가 채팅에 보였습니다.`;
		expect(withoutNoReplyTail(explained, true)).toBe(explained);
		expect(withoutNoReply(answer("折\n\n折"))).toEqual(answer("折\n\n折"));
	});
	it("judges blocks next to each other as one text: a cut never loses a word of a normal answer", () => {
		for (const text of [...cases.loud, "I would say **NO_REPLY**", "Reply with `NO_REPLY`", "NO_REPLY 折叠"])
			for (let cut = 1; cut < text.length; cut++) {
				const said = answer(text.slice(0, cut), text.slice(cut));
				expect(withoutNoReply(said), `${JSON.stringify(text)} cut at ${cut}`).toBe(said);
			}
		for (const said of [
			answer("NO_REPLY 折", "叠"),
			answer("NO_REPLY 谢", "谢"),
			answer("NO_REPLY", "谢谢！"),
			answer("NO_REPLY", "好"),
			answer("NO_REPLY.", "好"),
			answer("~~~\nNO_REPLY 折", "\n~~~"),
			answer("~~~\nNO_REPLY", "~~~"),
			answer("NO_REPLY", "Build is green."),
			answer("NO_", "REPLY 折", "叠"),
			answer(">", "NO_REPLY"),
			answer(">", "**", "NO_REPLY**"),
			answer("예시입니다.\n\n>", "NO_REPLY 折"),
		]) {
			expect(withoutNoReply(said), JSON.stringify(said.content)).toBe(said);
			const texts = (said.content as { text: string }[]).map(block => block.text);
			const starts = texts.map((_, index) => ({ index, start: texts.slice(0, index).join("").length }));
			const shown = streamingReplyText({ streamingText: texts.join(""), streamingTextBlocks: starts });
			// Live, a lone letter on a line of its own can still repeat, so it waits for the end of the answer.
			expect(shown, JSON.stringify(texts)).toBe(texts.at(-1) === "好" ? "" : texts.join(""));
		}
	});
	it("still hides a quiet answer cut into blocks, and cuts only the end of what blocks say together", () => {
		// `NO_REPLY` and `折` in blocks of their own can be a marker and an answer, so that cut alone shows.
		for (const text of cases.quiet.filter(text => text !== "NO_REPLY折"))
			for (let cut = 1; cut < text.length; cut++) {
				const left = withoutNoReply(answer(text.slice(0, cut), text.slice(cut)));
				const body = ((left?.content ?? []) as { text: string }[]).map(block => block.text).join("");
				expect(body, `${JSON.stringify(text)} cut at ${cut}`).toBe(withoutNoReplyTail(text));
				expect(left === null, `${JSON.stringify(text)} cut at ${cut}`).toBe(body === "");
			}
		expect(withoutNoReply(answer("Build is green.", "NO_REPLY 折", "\n\n折"))).toEqual(answer("Build is green."));
		expect(withoutNoReply(answer("NO_REPLY", "Build is green.\nNO_REPLY 折"))).toEqual(
			answer("NO_REPLY", "Build is green."),
		);
	});
	it("leaves exactly the words before the marker of every shared quiet case", () => {
		const bodies = ["Checked the feed.", "Nothing new.", "확인했습니다.", "완료…"];
		for (const text of cases.quiet) {
			const body = bodies.find(prefix => text.startsWith(prefix)) ?? "";
			expect(withoutNoReplyTail(text), JSON.stringify(text)).toBe(body);
			expect(withoutNoReplyTail(text, true), JSON.stringify(text)).toBe(body);
		}
	});
	it("holds a lone letter on a later line while it streams, and shows it once the answer ends", () => {
		expect(withoutNoReplyTail("NO_REPLY\n\n折", true)).toBe("");
		expect(withoutNoReplyTail("NO_REPLY\n\n折\n\n折", true)).toBe("");
		expect(withoutNoReplyTail("NO_REPLY\n\n好")).toBe("NO_REPLY\n\n好");
		expect(withoutNoReplyTail("NO_REPLY\n\n谢谢", true)).toBe("NO_REPLY\n\n谢谢");
	});
});
