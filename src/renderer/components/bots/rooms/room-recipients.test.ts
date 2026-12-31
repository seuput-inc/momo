import { expect, test } from "vitest";
import type { RoomMessage } from "../../../../shared/bots";
import { amongBots, askedBy, writingTo } from "./room-recipients";

test("only a direct address can stand in for empty turns, and a recorded question takes precedence", () => {
	const members = [
		{ id: "lead", name: "Ada" },
		{ id: "review", name: "보라" },
		{ id: "test", name: "Rex" },
	];
	const at = "2026-12-26T01:00:00Z";
	const post: RoomMessage = {
		id: "post",
		seq: 3,
		root: 1,
		hops: 1,
		at,
		author: "lead",
		name: "Ada",
		text: "  @보라님, 확인 후 @Rex에게 알려 주세요.",
		turns: [],
	};
	const ids = (message: RoomMessage) => askedBy(message, members).bots.map(bot => bot.id);
	expect(ids(post)).toEqual(["review"]);
	expect(amongBots(post, members)).toBe(true);
	expect(ids({ ...post, text: "@보라 @Rex: 확인 부탁해요." })).toEqual(["review", "test"]);
	expect(ids({ ...post, text: "@전체 확인 부탁해요." })).toEqual(["review", "test"]);
	expect(ids({ ...post, turns: [{ bot: "test", name: "Rex", state: "asked", at }] })).toEqual(["test"]);
	for (const text of ["@Ada self", "@Unknown check", "@보라가 확인했습니다.", "Done @Rex", "`@Rex check`", "@Rex"]) {
		expect(ids({ ...post, text }), text).toEqual([]);
		expect(amongBots({ ...post, text }, members), text).toBe(false);
	}
	expect(ids({ ...post, author: "owner" })).toEqual([]);
});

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
	const writing = writingTo(lead.id, question, [question, answer], members, lead.id);
	expect(writing(answer.text).bots).toEqual([]);
	const first = writing("@RNGAN 확인\n");
	expect(writing("@RNGAN 확인\n다음 문장")).toBe(first);
	expect(writing("@RNGAN 확인\n@all")).toHaveProperty("everyone", "all");
	expect(writing("@RNGAN말고 확인\n").bots).toEqual([]);
	expect(writing(task.text).bots.map(bot => bot.id)).toEqual([other.id]);
	for (const message of [question, answer]) {
		expect(askedBy(message, members).bots).toEqual([]);
		expect(amongBots(message, members)).toBe(false);
	}
	expect(askedBy(task, members).bots.map(bot => bot.id)).toEqual([other.id]);
	expect(amongBots(task, members)).toBe(true);
});

test.each(["~~~md\n@all\n~~~", "```md\n@all\n````", "~~~\n@전체"])(
	"a quoted call in %j neither addresses everyone nor folds a reply to the owner",
	text => {
		const members = [
			{ id: "rex", name: "Rex" },
			{ id: "ada", name: "Ada" },
		];
		const at = "2026-12-26T01:00:00Z";
		const ask: RoomMessage = {
			id: "ask",
			seq: 1,
			root: 1,
			hops: 0,
			at,
			author: "owner",
			name: "",
			text: "@Rex report",
			turns: [{ bot: "rex", name: "Rex", state: "asked", at }],
		};
		const reply: RoomMessage = {
			id: "reply",
			seq: 2,
			root: 1,
			hops: 1,
			at,
			author: "rex",
			name: "Rex",
			text,
			turns: [{ bot: "ada", name: "Ada", state: "asked", at }],
		};
		const writing = writingTo(reply.author, ask, [ask], members, "ada");
		expect(writing(text)).toEqual({ bots: [] });
		const recipients = askedBy(reply, members);
		expect(recipients.everyone).toBeUndefined();
		expect(recipients.bots.map(bot => bot.id)).toEqual(["ada"]);
		expect(amongBots(reply, members)).toBe(false);
		const task = `@Ada check\n${text}`;
		expect(writing(task)).toEqual(recipients);
		expect(amongBots({ ...reply, text: task }, members)).toBe(true);
	},
);
