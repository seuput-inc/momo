import { describe, expect, it } from "vitest";
import type { Item, ItemEvent } from "../../../../shared/bots";
import { botItemsEn } from "../../../locales/bot-items.en";
import { botItemsKo } from "../../../locales/bot-items.ko";
import {
	answersText,
	formatSnooze,
	groupItems,
	isUnseen,
	stepFrom,
	togglePick,
	walkOrder,
	writeAnswer,
} from "./item-model";
import { displayStatus, ITEM_GROUPS, itemReason, statusName } from "./item-status";

const NOW = new Date(2026, 10, 25, 10, 30).getTime(); // a Wednesday, 10:30 local

function event(id: number, actor: ItemEvent["actor"], kind: ItemEvent["kind"] = "commented"): ItemEvent {
	return { id, at: new Date(NOW - 60_000).toISOString(), actor, kind };
}

function item(number: number, patch: Partial<Item> = {}): Item {
	return {
		id: `i${number}`,
		bot: "b",
		number,
		session: "/s.jsonl",
		title: `Item ${number}`,
		status: "planned",
		links: [],
		createdAt: new Date(NOW - 3_600_000).toISOString(),
		updatedAt: new Date(NOW - 3_600_000).toISOString(),
		events: [],
		version: 1,
		...patch,
	};
}

describe("groupItems", () => {
	it("walks questions, live work, other work, review and merge before ordinary waits", () => {
		const groups = groupItems(
			[
				item(1, { status: "waiting" }),
				item(2, { status: "working", stage: "merge" }),
				item(3, { status: "working", stage: "review" }),
				item(4, { status: "working" }),
				item(5, { status: "working", events: [event(7, "bot")] }),
				item(6, { status: "needs_you" }),
				item(7),
				item(8, { status: "done" }),
			],
			() => 5,
			NOW,
			row => (row.number === 4 ? "running" : undefined),
		);
		expect(walkOrder(groups)).toEqual(["i6", "i4", "i5", "i3", "i2", "i1", "i7", "i8"]);
	});

	it("keeps stale and snoozed items in their groups, done last, and puts unseen first within a group", () => {
		const later = new Date(NOW + 3_600_000).toISOString();
		const groups = groupItems(
			[
				item(1, { status: "working", updatedAt: new Date(NOW - 1_000).toISOString() }),
				item(2, { status: "working", events: [event(7, "bot")] }),
				item(3, { status: "planned", snoozedUntil: later }),
				item(4, { status: "planned", stale: true }),
				item(5, { status: "done", snoozedUntil: later }),
				item(6, { status: "needs_you" }),
			],
			() => 5,
			NOW,
		);
		expect(groups.working.map(entry => entry.number)).toEqual([2, 1]);
		expect(groups.planned.filter(row => row.snoozedUntil).map(entry => entry.number)).toEqual([3]);
		expect(groups.planned.filter(row => row.stale).map(entry => entry.number)).toEqual([4]);
		// A closed item is never snoozed, whatever its wake time says.
		expect(groups.done.map(entry => entry.number)).toEqual([5]);
		expect(walkOrder(groups)).toEqual(["i6", "i2", "i1", "i4", "i3", "i5"]);
	});
});

describe("isUnseen", () => {
	it("uses the summary's non-owner watermark independently of its most recent event", () => {
		const { events: _events, links: _links, ...fields } = item(2);
		const row = { ...fields, askedAt: null, sessionLinks: [], touched: NOW, othersLast: 4, lastEvent: 30 };
		expect(isUnseen(row, 4)).toBe(false);
		expect(isUnseen(row, 3)).toBe(true);
	});

	it("counts only what someone but the owner did after the mark", () => {
		expect(isUnseen(item(1, { events: [event(9, "owner")] }), 5)).toBe(false);
		expect(isUnseen(item(1, { events: [event(4, "bot"), event(9, "owner")] }), 5)).toBe(false);
		expect(isUnseen(item(1, { events: [event(6, "bot")] }), 5)).toBe(true);
	});
});

describe("stepFrom", () => {
	it("stops at either end and at an item no longer listed", () => {
		const order = ["a", "b", "c"];
		expect(stepFrom(order, "b", 1)).toBe("c");
		expect(stepFrom(order, "a", -1)).toBeNull();
		expect(stepFrom(order, "c", 1)).toBeNull();
		expect(stepFrom(order, "gone", 1)).toBeNull();
	});
});

describe("answersText", () => {
	it("sends several answers as one line per answered question, in the ask's order", () => {
		const question = {
			id: 3,
			text: "Two things",
			options: [],
			decisions: [
				{ question: "**Which** region?", options: ["eu", "us"] },
				{ question: "Ship today?", options: [] },
				{ question: "Notify whom?", options: [] },
			],
		};
		expect(answersText(question, ["eu", null, " the team "])).toBe("Which region? → eu\nNotify whom? → the team");
		expect(answersText(question, [null, " ", null])).toBeNull();
	});

	it("sends picks together with the words written beside them", () => {
		const question = { id: 1, text: "Checks?", options: ["smoke", "full"] };
		expect(answersText(question, [{ picks: ["smoke", "full"], text: " pairing " }])).toBe("smoke, full, pairing");
	});

	it("sends one question's answer as it is", () => {
		expect(answersText({ id: 1, text: "Go?", options: ["yes", "no"] }, ["yes"])).toBe("yes");
	});
});

describe("togglePick and writeAnswer", () => {
	it("hold one answer where one is allowed, and picks beside the words where several are", () => {
		const one = { question: "Region?", options: ["eu", "us"] };
		expect(togglePick(one, "ap", "eu")).toEqual(["eu"]);
		expect(togglePick(one, ["eu"], "us")).toEqual(["us"]);
		expect(togglePick(one, ["eu"], "eu")).toBeNull();
		expect(writeAnswer(one, ["eu"], "ap")).toBe("ap");
		expect(writeAnswer(one, "ap", "")).toBeNull();

		const many = { ...one, multi: true };
		expect(togglePick(many, "ap", "eu")).toEqual({ picks: ["eu"], text: "ap" });
		expect(writeAnswer(many, ["eu", "us"], "ap")).toEqual({ picks: ["eu", "us"], text: "ap" });
		expect(writeAnswer(many, { picks: ["eu"], text: "ap" }, "")).toEqual(["eu"]);
	});
});

describe("formatSnooze", () => {
	it("says the time today, the weekday within the week, else the date", () => {
		const at = (day: number) => new Date(2026, 10, day, 18).getTime();
		expect(formatSnooze(at(25), NOW)).toMatch(/^6:00\sPM$/);
		expect(formatSnooze(at(27), NOW)).toMatch(/^Fri 6:00\sPM$/);
		expect(formatSnooze(new Date(2026, 11, 20, 18).getTime(), NOW)).toMatch(/^Dec 20, 6:00\sPM$/);
	});
});

it("projects the board groups without changing the assigned status", () => {
	expect(ITEM_GROUPS).toEqual(["needs_you", "working", "review", "merge", "waiting", "planned", "done"]);
	expect(displayStatus("working")).toBe("working");
	expect(displayStatus("working", "running", false, true)).toBe("waiting");
	expect(itemReason({ status: "working" }, "running", true, key => key)).toBe("bots.items.paused");
	expect(displayStatus("working", "review", false, true)).toBe("review");
	expect(displayStatus("working", "reviewing")).toBe("review");
	expect(displayStatus("working", "merge", false, true)).toBe("merge");
	expect(displayStatus("working", "queued")).toBe("waiting");
	expect(displayStatus("working", undefined, true)).toBe("waiting");
	expect(displayStatus("planned", "queued", true, true)).toBe("planned");
	expect(displayStatus("planned", "starting")).toBe("working");
	expect(displayStatus("waiting")).toBe("waiting");
	expect(displayStatus("needs_you")).toBe("waiting");
	expect(displayStatus("done")).toBe("done");
	const before = item(1, { status: "planned", after: "dependency" });
	expect(groupItems([before], () => 0, NOW).planned).toEqual([before]);
});

it("uses only the six localized status names across board groups", () => {
	const names = (locale: Record<string, string>) =>
		ITEM_GROUPS.filter(status => status !== "needs_you").map(status => statusName(status, key => locale[key]));
	expect(names(botItemsKo)).toEqual(["진행중", "검토중", "병합대기", "대기", "예정", "완료"]);
	expect(names(botItemsEn)).toEqual(["In progress", "In review", "Ready to merge", "Waiting", "Planned", "Done"]);
	expect(statusName("needs_you", key => botItemsKo[key])).toBe("대기");
	expect(statusName("canceled", key => botItemsKo[key])).toBe("");
});
