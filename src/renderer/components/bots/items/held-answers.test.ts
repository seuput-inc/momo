import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Bot, Item, ItemDecision } from "../../../../shared/bots";

const at = "2026-12-24T00:00:00.000Z";
const DAY = 24 * 60 * 60_000;
const ONE: ItemDecision = { question: "Region?", options: ["eu", "us"] };
const MANY: ItemDecision = { question: "Checks?", options: ["smoke", "full"], multi: true };

const stored = new Map<string, string>();
const storage = {
	get length() {
		return stored.size;
	},
	key: (n: number) => [...stored.keys()][n] ?? null,
	getItem: (key: string) => stored.get(key) ?? null,
	setItem: (key: string, value: string) => stored.set(key, value),
	removeItem: (key: string) => stored.delete(key),
};
const item = (id: string, question: number | null, change: Partial<Item> = {}): Item => ({
	id,
	bot: "b",
	number: 1,
	title: id,
	session: "/chat",
	status: question === null ? "working" : "needs_you",
	...(question === null ? {} : { question: { id: question, text: "?", options: [] } }),
	links: [],
	events: [],
	createdAt: at,
	updatedAt: at,
	version: 1,
	...change,
});

/** A page's fresh modules over the same storage; `live`: this computer's items are fully read. */
async function openPage() {
	vi.resetModules();
	const { useBotsStore } = await import("../../../stores/bots");
	const held = await import("./held-answers");
	const push = (items: Item[], live = true) => useBotsStore.setState({ live, state: { bots: [] as Bot[], items } });
	return { ...held, push };
}

beforeEach(() => {
	vi.stubGlobal("localStorage", storage);
	vi.useFakeTimers({ now: Date.parse(at), toFake: ["Date"] });
});
afterEach(() => {
	stored.clear();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

it("tells picks from words that read the same after a restart", async () => {
	(await openPage()).holdAnswers("i", 1, ["eu", ["us"], { picks: ["smoke"], text: "full" }, null]);
	const { heldAnswers } = await openPage();
	expect(heldAnswers("i", 1, [ONE, ONE, MANY, ONE])).toEqual(["eu", ["us"], { picks: ["smoke"], text: "full" }, null]);
	// An option the bot has since dropped is no pick.
	expect(heldAnswers("i", 1, [ONE, { ...ONE, options: ["eu"] }])).toEqual(["eu", null]);
});

it("reads answers an older version held, where a string that names an option was a pick", async () => {
	stored.set("bot-item-answers:i:1", JSON.stringify(["eu", "smoke, full", ["smoke"], "my own", null]));
	const { heldAnswers } = await openPage();
	expect(heldAnswers("i", 1, [ONE, MANY, MANY, ONE, ONE])).toEqual([
		["eu"],
		["smoke", "full"],
		["smoke"],
		"my own",
		null,
	]);
	stored.set("bot-item-answers:i:1", '{"answers":7}');
	expect(heldAnswers("i", 1, [ONE])).toEqual([null]);
});

it("reads picks held beside words by an older version, without the options since dropped", async () => {
	const both = { picks: ["smoke", "gone"], text: "full" };
	stored.set("bot-item-answers:i:1", JSON.stringify([both, { picks: [], text: "mine" }, { picks: "smoke" }]));
	const { heldAnswers } = await openPage();
	expect(heldAnswers("i", 1, [MANY, MANY, MANY])).toEqual([{ picks: ["smoke"], text: "full" }, "mine", null]);
});

it("never brings back answers older than a month, and drops them as they are read", async () => {
	const { holdAnswers, heldAnswers } = await openPage();
	holdAnswers("i", 1, ["words"]);
	vi.setSystemTime(Date.parse(at) + 30 * DAY);
	expect(heldAnswers("i", 1, [ONE])).toEqual(["words"]);
	vi.setSystemTime(Date.parse(at) + 31 * DAY);
	expect(heldAnswers("i", 1, [ONE])).toEqual([null]);
	expect(stored.size).toBe(0);
});

it("drops the answers of an ask that was answered, replaced, closed or removed, and only those", async () => {
	const { holdAnswers, push } = await openPage();
	for (const id of ["open", "answered", "replaced", "closed", "removed"]) holdAnswers(id, 1, ["words"]);
	holdAnswers("desk\0far", 1, ["words"]);
	push([item("open", 1), item("answered", null), item("replaced", 2), item("closed", 1, { closedAt: at })], false);
	// Still loading: an item not listed yet keeps its answers.
	expect([...stored.keys()].map(key => key.split(":")[1])).toEqual(["open", "removed", "desk\0far"]);
	push([item("open", 1)]);
	// The other computer's list is not read, so its item may be back.
	expect([...stored.keys()].map(key => key.split(":")[1])).toEqual(["open", "desk\0far"]);
});

it("drops answers older than a month and the oldest over fifty asks as another is held", async () => {
	stored.set("bot-item-answers:undated:1", JSON.stringify(["old version"]));
	stored.set("other", "kept");
	const { holdAnswers } = await openPage();
	holdAnswers("stale", 1, ["words"]);
	vi.setSystemTime(Date.parse(at) + 31 * DAY);
	holdAnswers("new-0", 1, ["words"]);
	expect(stored.has("bot-item-answers:stale:1")).toBe(false);
	expect(stored.has("bot-item-answers:undated:1")).toBe(true);
	for (let i = 1; i <= 50; i++) {
		vi.setSystemTime(Date.parse(at) + 31 * DAY + i);
		holdAnswers(`new-${i}`, 1, ["words"]);
	}
	const kept = [...stored.keys()].filter(key => key.startsWith("bot-item-answers:"));
	expect(kept).toHaveLength(50);
	expect(kept).not.toContain("bot-item-answers:undated:1");
	expect(kept).not.toContain("bot-item-answers:new-0:1");
	expect(kept).toContain("bot-item-answers:new-50:1");
	expect(stored.get("other")).toBe("kept");
});
