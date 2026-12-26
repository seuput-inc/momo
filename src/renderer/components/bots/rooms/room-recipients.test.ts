import { expect, test } from "vitest";
import type { RoomMessage } from "../../../../shared/bots";
import { amongBots, askedBy, writingTo } from "./room-recipients";

test("an answer posted before a handoff stays whole while only the task folds", () => {
	const lead = { id: "lead", name: "스풋게임즈" };
	const other = { id: "other", name: "RNGAN" };
	const members = [lead, other];
	const at = "2026-12-26T01:00:00Z";
	const question: RoomMessage = {
		id: "ask",
		seq: 1,
		root: 1,
		hops: 0,
		at,
		author: "owner",
		name: "",
		text: "@스풋게임즈 진행 상황은?",
		turns: [{ bot: lead.id, name: lead.name, state: "asked", at }],
	};
	const answer: RoomMessage = {
		id: "answer",
		seq: 2,
		root: 1,
		hops: 1,
		at,
		author: lead.id,
		name: lead.name,
		text: "첫 점검을 마쳤습니다.\n\n세부 내용입니다.\nRNGAN도 참여했습니다.",
		turns: [],
	};
	const task: RoomMessage = {
		...answer,
		id: "task",
		seq: 3,
		text: "@RNGAN 남은 항목을 점검해 회신해 주세요.",
		turns: [{ bot: other.id, name: other.name, state: "asked", at }],
	};
	const writing = (text: string) => writingTo(text, lead.id, question, [question, answer], members, lead.id);
	expect(writing(answer.text).bots).toEqual([]);
	expect(writing(task.text).bots.map(bot => bot.id)).toEqual([other.id]);
	for (const message of [question, answer]) {
		expect(askedBy(message, members).bots).toEqual([]);
		expect(amongBots(message, members)).toBe(false);
	}
	expect(askedBy(task, members).bots.map(bot => bot.id)).toEqual([other.id]);
	expect(amongBots(task, members)).toBe(true);
});
