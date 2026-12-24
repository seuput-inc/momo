import { describe, expect, it } from "vitest";
import cases from "../../native/momo/crates/agentctl/src/schedules/quiet_result_cases.json" with { type: "json" };
import { type BotWorker, isQuietResult, linkedWorkerIndex, workerKey } from "./bots";

describe("a quiet result", () => {
	// The core's `quiet_result` checks the same cases.
	it("is an answer that ends in NO_REPLY, Markdown dressing and leftover tokens aside", () => {
		for (const answer of cases.quiet) expect(isQuietResult(answer), JSON.stringify(answer)).toBe(true);
	});

	it("is never an answer that says something after it, quotes it or only mentions it", () => {
		for (const answer of cases.loud) expect(isQuietResult(answer), JSON.stringify(answer)).toBe(false);
	});
});

describe("the worker a session link means (#762)", () => {
	const worker = (session: string, over: Partial<BotWorker> = {}): BotWorker => ({
		session,
		title: session,
		cwd: "/repo",
		branch: null,
		since: "2026-12-01T09:00:00Z",
		state: "idle",
		...over,
	});
	const here = worker("/s/a.jsonl", { tabId: "t-here" });
	const there = worker("/s/a.jsonl", { tabId: "t-there", device: "mini" });

	it("keeps two computers' sessions at one path apart", () => {
		expect(workerKey(here)).not.toBe(workerKey(there));
		expect(workerKey(there)).not.toBe(workerKey({ ...there, device: "studio" }));
		const linked = linkedWorkerIndex([there, here]);
		expect(linked("t-here")).toEqual([here]);
		expect(linked("t-there")).toEqual([there]);
		expect(linked("/s/a.jsonl")).toEqual([here]);
		expect(linked("/s/b.jsonl")).toEqual([]);
	});

	it("is the one that holds the item, for that item alone", () => {
		const holder = { ...there, itemId: "i1", holdsItem: true as const };
		const linked = linkedWorkerIndex([here, holder]);
		expect(linked("/s/a.jsonl", "i1")).toEqual([holder]);
		expect(linked("/s/a.jsonl", "i2")).toEqual([here]);
		expect(linked("/s/a.jsonl")).toEqual([holder]);
	});

	it("is the only one there is, and nobody's when two other computers have it", () => {
		expect(linkedWorkerIndex([there])("/s/a.jsonl", "i1")).toEqual([there]);
		expect(linkedWorkerIndex([there, { ...there, device: "studio" }])("/s/a.jsonl", "i1")).toEqual([]);
	});
});
