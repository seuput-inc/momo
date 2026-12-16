/**
 * The page's rebuild of a running call's output, against what the core's encoder sends (`PageOutputs` in
 * native/momo/crates/remote/src/remote/events/slim.rs writes the fixture: `MOMO_WRITE_PAGE_OUTPUT_CASES=1 cargo test
 * -p momo-remote slim::tests`).
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { OUTPUT_DELTA, OUTPUT_SEQ, ToolOutputRestorer } from "./tool-output-delta";

interface Batch {
	joined: number;
	in: unknown[];
	out: unknown[];
}

const fixture = JSON.parse(
	readFileSync(join(__dirname, "../../native/momo/crates/remote/src/remote/events/page-output-cases.json"), "utf8"),
) as { streams: Array<{ name: string; batches: Batch[] }> };

const text = (seq: number, value: string) => ({
	type: "tool_execution_update",
	toolCallId: "c1",
	toolName: "bash",
	args: {},
	partialResult: { content: [{ type: "text", text: value }], details: {} },
	[OUTPUT_SEQ]: seq,
});
const delta = (seq: number, base: number, from: number, add: string) => ({
	type: "tool_execution_update",
	toolCallId: "c1",
	toolName: "bash",
	args: {},
	partialResult: { content: { [OUTPUT_DELTA]: { base, from, add } }, details: {} },
	[OUTPUT_SEQ]: seq,
});
const shown = (events: unknown) =>
	(events as Array<{ partialResult?: { content?: Array<{ text?: string }> } }>).map(
		event => event.partialResult?.content?.[0]?.text,
	);

describe("ToolOutputRestorer", () => {
	it("rebuilds every update the core's encoder sends, byte for byte", () => {
		expect(fixture.streams.length).toBeGreaterThan(5);
		for (const stream of fixture.streams) {
			const page = new ToolOutputRestorer();
			for (const batch of stream.batches)
				expect(JSON.stringify(page.restore("tab", batch.out)), stream.name).toBe(JSON.stringify(batch.in));
		}
	});

	it("gives every listener of one push the same rebuild, and a second copy of a push the same output", () => {
		const page = new ToolOutputRestorer();
		const first = [text(1, "a".repeat(300))];
		const second = [delta(2, 1, 0, "b")];
		page.restore("tab", first);
		const once = page.restore("tab", second);
		expect(page.restore("tab", second)).toBe(once);
		// A transport that parsed the push again for another listener: the update's own number is already held.
		expect(page.restore("tab", structuredClone(second))).toEqual(once);
		expect(shown(page.restore("tab", [delta(3, 2, 0, "c")]))).toEqual([`${"a".repeat(300)}bc`]);
	});

	it("leaves out what continues an update this page missed, until the call's next whole update", () => {
		const page = new ToolOutputRestorer();
		const base = "line\n".repeat(60);
		expect(shown(page.restore("tab", [text(5, base)]))).toEqual([base]);
		// Update 6 never arrived (a lost stream): 7 continues it.
		expect(page.restore("tab", [delta(7, 6, 0, "late\n"), { type: "notice" }])).toEqual([{ type: "notice" }]);
		expect(shown(page.restore("tab", [text(8, `${base}x\ny\n`)]))).toEqual([`${base}x\ny\n`]);
		expect(shown(page.restore("tab", [delta(9, 8, 5, "z\n")]))).toEqual([`${base.slice(5)}x\ny\nz\n`]);
		// A page that reloaded holds nothing.
		expect(new ToolOutputRestorer().restore("tab", [delta(10, 9, 0, "w")])).toEqual([]);
	});

	it("keeps each tab's calls apart and forgets a call once it ends", () => {
		const page = new ToolOutputRestorer();
		page.restore("a", [text(1, "a".repeat(300))]);
		page.restore("b", [text(2, "b".repeat(300))]);
		expect(shown(page.restore("b", [delta(3, 2, 0, "!")]))).toEqual([`${"b".repeat(300)}!`]);
		expect(page.restore("a", [delta(4, 3, 0, "!")])).toEqual([]);
		const end = { type: "tool_execution_end", toolCallId: "c1", toolName: "bash", result: {} };
		expect(page.restore("b", [end, delta(5, 3, 0, "?")])).toEqual([end]);
	});

	it("holds nothing of a tab once its last running call ended or its output stopped being text", () => {
		const page = new ToolOutputRestorer();
		const end = (call: string) => ({ type: "tool_execution_end", toolCallId: call, toolName: "bash", result: {} });
		page.restore("a", [text(1, "a".repeat(300)), { ...text(2, "b".repeat(300)), toolCallId: "c2" }]);
		page.restore("b", [text(3, "c".repeat(300))]);
		expect(page.heldTabs()).toEqual(["a", "b"]);
		page.restore("a", [end("c1")]);
		expect(page.heldTabs()).toEqual(["a", "b"]);
		page.restore("a", [end("c2")]);
		expect(page.heldTabs()).toEqual(["b"]);
		// An image instead of text: the core forgets the call too, and its next text comes whole.
		const image = {
			...text(4, ""),
			partialResult: { content: [{ type: "image", data: "", mimeType: "image/png" }] },
		};
		page.restore("b", [image]);
		expect(page.heldTabs()).toEqual([]);
		expect(shown(page.restore("b", [text(5, "d".repeat(300))]))).toEqual(["d".repeat(300)]);
	});

	it("forgets a tab the page closed or its window's list no longer names, and only those", () => {
		const page = new ToolOutputRestorer();
		page.restore("a", [text(1, "a".repeat(300))]);
		page.restore("b", [text(2, "b".repeat(300))]);
		page.restore("c", [text(3, "c".repeat(300))]);
		page.forget("a");
		expect(page.heldTabs()).toEqual(["b", "c"]);
		// A late update of the closed tab builds on nothing.
		expect(page.restore("a", [delta(4, 1, 0, "!")])).toEqual([]);
		page.retain(["c", "d"]);
		expect(page.heldTabs()).toEqual(["c"]);
		expect(page.restore("b", [delta(5, 2, 0, "!")])).toEqual([]);
		expect(shown(page.restore("c", [delta(6, 3, 0, "!")]))).toEqual([`${"c".repeat(300)}!`]);
	});

	it("passes a batch the core numbered nothing in as the same array", () => {
		const page = new ToolOutputRestorer();
		const plain = [
			{ type: "message_update", message: { role: "assistant" } },
			{
				type: "tool_execution_update",
				toolCallId: "c1",
				toolName: "bash",
				args: {},
				partialResult: { content: [] },
			},
		];
		expect(page.restore("tab", plain)).toBe(plain);
		expect(page.restore("tab", "not a batch")).toBe("not a batch");
	});
});
