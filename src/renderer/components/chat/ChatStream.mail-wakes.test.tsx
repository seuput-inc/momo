/**
 * The owner's bot chat (9 Dec 2026, Antigravity): a question, then worker mail woke the chat again and again
 * (`momo-mail` → tools → `NO_REPLY`, `NO_REPLY` alone, a report arriving while the previous wake still ran), and the
 * last wake did its work and answered. The core shows each mail as it arrives, outside every run (`show_mail`), so no
 * `agent_end` names it, and the end of the next run dropped it with its delivered live rows: the wakes ran together
 * under the first one's card until a reload, which read another order again (the mail that came mid-wake sat above
 * that wake's later work). Every wake keeps its mail row and its own card, its answer reads under its work and above
 * the person's next question, live and reloaded alike.
 */
import { describe, expect, it } from "vitest";
import type { AgentMessage, AgentSessionEvent } from "../../../shared/rpc-types";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { at, end, host, mail, open, play, reload, shown, wakeSequence } from "./ChatStream.mail-fixture";

const ANSWER = "문서 R3 (#104, PR #216) test 병합 완료";
const FOLLOW_UP = "언제되는거야";
const FOLLOW_UP_ANSWER = "Round 3는 이미 전부 완료되어 test에 병합되었습니다";

/**
 * 00:26 mail → stop + open, NO_REPLY; 01:00 mail → read, NO_REPLY; 01:00 mail → NO_REPLY, and while that wake still
 * runs the 01:01 mail comes → NO_REPLY; 01:35 done mail → six tools and the report; 01:40 the person asks again.
 */
function timeline() {
	const { id, run } = wakeSequence();
	/** The person's question and its answer, already on screen when the mail starts coming. */
	const question = {
		role: "user",
		entryId: id(),
		content: [{ type: "text", text: "문서 R3 지금 어디까지 진행됐어?" }],
		timestamp: at,
	} as AgentMessage;
	const reply = {
		role: "assistant",
		entryId: id(),
		content: [{ type: "text", text: "워커를 깨웠습니다" }],
		stopReason: "end_turn",
		timestamp: at + 1,
	} as AgentMessage;
	const m1 = mail("m1", at + 60_000);
	const w1 = run(at + 60_001, ["mcp_momo_momo_session_stop", "mcp_momo_momo_session_open"], "NO_REPLY");
	const m2 = mail("m2", at + 2_100_000);
	const w2 = run(at + 2_100_001, ["read"], "NO_REPLY");
	const m3 = mail("m3", at + 2_160_000);
	const w3 = run(at + 2_160_001, [], "NO_REPLY");
	const m4 = mail("m4", at + 2_160_500);
	const w4 = run(at + 2_161_000, [], "NO_REPLY");
	const m5 = mail("m5", at + 4_200_000, "done");
	const tools = ["File", "File", "bash", "mcp_momo_momo_item", "mcp_momo_momo_item", "mcp_momo_momo_session_stop"];
	const w5 = run(at + 4_200_001, tools, ANSWER);
	const ask = {
		role: "user",
		entryId: id(),
		content: [{ type: "text", text: FOLLOW_UP }],
		timestamp: at + 4_500_000,
	} as AgentMessage;
	const w6 = run(at + 4_500_001, [], FOLLOW_UP_ANSWER, ask);
	const live: AgentSessionEvent[][] = [
		[...shown(m1), ...w1.frames, ...end(w1)],
		[...shown(m2), ...w2.frames, ...end(w2)],
		// The 01:01 report arrives while the 01:00 wake still works: shown at once, its own wake runs next.
		[...shown(m3), ...w3.frames.slice(0, 2), ...shown(m4), ...w3.frames.slice(2), ...end(w3)],
		[...w4.frames, ...end(w4)],
		[...shown(m5), ...w5.frames, ...end(w5)],
		[...w6.frames, ...end(w6)],
	];
	// The core's transcript in its order: each mail above the wake it starts, one shown mid-wake under that wake's work.
	const initial = [question, reply];
	const transcript = [
		...initial,
		m1,
		...w1.committed,
		m2,
		...w2.committed,
		m3,
		...w3.committed,
		m4,
		...w4.committed,
		m5,
		...w5.committed,
		...w6.committed,
	];
	return { initial, live, transcript };
}

const text = () => host.textContent ?? "";
const cards = () => host.querySelectorAll("section.omp-execution-group").length;
/** Mail rows that hold the wake they started (#294): its card draws inside the opened mail, not as a row of its own. */
const foldedWakes = () => host.querySelectorAll("[data-agent-mail][data-mail-work='done']").length;
const mailRows = () => useMessagesStore.getState().messages.filter(message => message.customType === "momo.mail");

function expectTimeline(): void {
	const shownText = text();
	expect(shownText).toContain(ANSWER);
	expect(shownText).toContain(FOLLOW_UP);
	expect(shownText).toContain(FOLLOW_UP_ANSWER);
	expect(shownText).not.toContain("NO_REPLY");
	// The report reads above the person's next question, its answer under that question.
	expect(shownText.indexOf(ANSWER)).toBeLessThan(shownText.indexOf(FOLLOW_UP));
	expect(shownText.indexOf(FOLLOW_UP)).toBeLessThan(shownText.indexOf(FOLLOW_UP_ANSWER));
	// Every mail keeps its row, in the order the core keeps it, and the row shows.
	expect(mailRows().map(message => message.entryId)).toEqual([1, 2, 3, 4, 5].map(n => `momo-mail:m${n}`));
	const reports = [1, 2, 3, 4, 5].map(n => shownText.indexOf(`m${n} report`));
	expect(reports.every(at => at >= 0)).toBe(true);
	expect(reports).toEqual([...reports].sort((a, b) => a - b));
	expect(reports[4]).toBeLessThan(shownText.indexOf(ANSWER));
}

describe("background mail wakes after NO_REPLY", () => {
	it.each([
		["a bot chat", true],
		["a plain chat", false],
	])("keep every wake, its mail and the report that answers, live and after a reload, in %s", async (_, botChat) => {
		const { initial, live, transcript } = timeline();
		await open(botChat, initial);
		for (const batch of live) await play(batch);
		expect(useSessionStore.getState().isStreaming).toBe(false);
		// What the live window holds is the core's transcript, row for row.
		expect(useMessagesStore.getState().messages.map(message => message.entryId)).toEqual(
			transcript.map(message => message.entryId),
		);
		expect(useMessagesStore.getState().liveMessages).toEqual([]);
		expectTimeline();
		const liveCards = foldedWakes();
		// The first wake's two tools and the report's six are each their own card, never one card under 00:26 (a bot
		// chat folds the quiet wake's lone lookup with its NO_REPLY; a plain chat keeps its card). Each card is its
		// mail's (#294): folded into that mail's row, none draws a "Worked for" row of its own.
		expect(liveCards).toBe(botChat ? 2 : 3);
		expect(cards()).toBe(0);
		const liveText = text();

		await reload(transcript);
		expectTimeline();
		expect(foldedWakes()).toBe(liveCards);
		expect(cards()).toBe(0);
		expect(text()).toBe(liveText);
	});
});

it.each([false, true])("keeps the completed reply's own effort through the next wake (bot %s)", async bot => {
	const first: AgentMessage = {
		role: "assistant",
		entryId: "first",
		timestamp: at,
		content: "빌드를 완료했습니다.",
		model: "gemini-4-neon",
		thinkingLevel: "high",
		stopReason: "stop",
	};
	await open(bot, [first]);
	const footer = () => host.querySelector("[data-turn-meta]")?.textContent;
	expect(footer()).toContain("High");
	await play(shown(mail("next", at + 1)));
	await play([{ type: "agent_start" }]);
	expect.soft(footer()).toContain("High");
	const second: AgentMessage = {
		...first,
		entryId: "second",
		timestamp: at + 2,
		content: "검사도 통과했습니다.",
		thinkingLevel: "low",
	};
	await play([
		{ type: "message_end", message: second },
		{ type: "agent_end", messages: [second] },
	]);
	const levels = () => Array.from(host.querySelectorAll("[data-turn-meta]"), row => row.textContent);
	const expected = [expect.stringContaining("High"), expect.stringContaining("Low")];
	expect.soft(levels()).toEqual(expected);
	await reload([first, mail("next", at + 1), second]);
	expect(levels()).toEqual(expected);
});
