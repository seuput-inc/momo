import { describe, expect, it } from "vitest";
import type { ListedItem } from "../../../shared/items-v2";
import { askingItems, nextAfter } from "./bot-questions";

const AT = "2026-12-01T00:00:00Z";
const row = (id: string, extra: Partial<ListedItem> = {}): ListedItem =>
	({
		id,
		number: Number(id.replace(/\D/g, "")) || 1,
		bot: "b",
		session: "/s",
		title: id,
		status: "needs_you",
		version: 1,
		createdAt: AT,
		updatedAt: AT,
		question: { id: 10, text: `${id}?`, options: [] },
		...extra,
	}) as ListedItem;

describe("a bot chat's questions above the composer", () => {
	it("keeps the open items asking a question, without the snoozed, the closed or one whose answer is on its way", () => {
		const items = [
			row("a1"),
			row("a2", { question: undefined }),
			row("a3", { status: "working" }),
			row("a4", { snoozedUntil: "2999-01-01T00:00:00Z" }),
			row("a5", { closedAt: AT }),
			row("a6", { question: { id: 61, text: "?", options: [] } }),
			row("a7", { device: "peer", question: { id: 71, text: "?", options: [] } }),
		];
		const pending = {
			a6: [{ requestId: "r", text: "yes", at: 0, failed: false, question: 61 }],
			"peer\u0000a7": [{ requestId: "r2", text: "yes", at: 0, failed: true, question: 71 }],
		};
		expect(askingItems(items, pending, Date.parse(AT)).map(item => item.id)).toEqual(["a1", "a7"]);
	});

	it("moves to the next question after an answer, else the one before, else folds", () => {
		const asks = [{ id: "a" }, { id: "b" }, { id: "c" }];
		expect(nextAfter(asks, "a")).toBe("b");
		expect(nextAfter(asks, "c")).toBe("b");
		expect(nextAfter([{ id: "a" }], "a")).toBeNull();
		expect(nextAfter(asks, "gone")).toBe("a");
	});
});
