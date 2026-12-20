import { describe, expect, it, vi } from "vitest";
import { install } from "../../resources/gui-bridge/waste-guards";
import {
	createPollTracker,
	GH_BURST_HINT,
	POLL_HINT,
	pollLooks,
	READY_LOG_REASON,
	sentToBackground,
} from "../../resources/gui-bridge/waste-guards-core";

describe("large read and grep results", () => {
	const on = vi.fn();
	install({ on } as unknown as Parameters<typeof install>[0]);
	const handlers = on.mock.calls.filter(([name]) => name === "tool_result");
	const result = handlers[0][1];
	const header = "[notes.txt#abcd]\r\n";
	const rows = Array.from({ length: 400 }, (_, i) => `${i + 1}: ${"한글🌿".repeat(11)}\r\n`).join("");
	const read = header + rows;
	const grep = `notes.txt\n${rows}`;

	function event(toolName: string, text: string) {
		return {
			toolName,
			toolCallId: "large-output",
			input: { path: "notes.txt" },
			content: [{ type: "text", text }],
			isError: false,
			details: { meta: { source: { type: "path", value: "notes.txt" } }, truncated: false },
		};
	}

	it("uses the existing hook and returns only complete hashline rows with their header and a read hint", () => {
		expect(handlers).toHaveLength(1);
		const original = event("read", read);
		const replacement = result(original);
		expect(Object.keys(replacement ?? {})).toEqual(["content"]);
		const text = replacement.content[0].text;
		expect(Buffer.byteLength(text)).toBeLessThanOrEqual(1792);
		expect(text).toContain(`401 lines, ${Buffer.byteLength(read)} bytes`);
		expect(text).toContain("path:N-M");
		const excerpt = text.split("[Momo")[0];
		expect(excerpt.startsWith(`${header}1: `)).toBe(true);
		expect(excerpt.endsWith("\r\n")).toBe(true);
		expect(read.startsWith(excerpt)).toBe(true);
		expect(original).toEqual(event("read", read));
	});

	it("counts grep output lines without a final newline and explains file pagination", () => {
		const text = result(event("grep", grep.trimEnd()))?.content[0].text;
		expect(text).toBeDefined();
		expect(Buffer.byteLength(text)).toBeLessThanOrEqual(1792);
		expect(text).toMatch(/^notes\.txt\n1: /);
		expect(text).toContain(`401 lines, ${Buffer.byteLength(grep.trimEnd())} bytes`);
		expect(text).toMatch(/path.*pattern.*skip.*files/);
	});

	it("uses a strict UTF-8 byte threshold and omits a first line that cannot fit", () => {
		const exact = "🌿".repeat(4096);
		for (const tool of ["read", "grep"]) {
			expect(result(event(tool, exact))).toBeUndefined();
			const text = result(event(tool, `${exact}x`))?.content[0].text;
			expect(text).toMatch(/^\[Momo.*1 line, 16385 bytes/);
			expect(text).not.toMatch(/🌿|�/);
		}
	});

	it.each([
		{ path: "a:1-200" },
		{ path: "a:L2..L90" },
		{ path: "a:3+60,90-" },
		{ path: "a:-400" },
		{ path: "a:raw" },
		{ path: "a:RAW:4-;b" },
		{ path: "a", offset: 0 },
		{ path: "a", limit: 500 },
		{ path: "a", view_range: [1, 400] },
		{ path: "a", raw: true },
		{ path: "a", skip: 1 },
	])("keeps explicit requests %j", input => {
		for (const tool of ["read", "grep"]) expect(result({ ...event(tool, read), input })).toBeUndefined();
	});

	it.each([
		{ raw: true },
		{ summary: { elidedLines: 100 } },
		{ truncation: { truncated: true } },
		{ truncated: true },
		{ linesTruncated: true },
		{ meta: { truncation: { artifactId: "123" } } },
		{ meta: { limits: { columnTruncated: { max: 768 } } } },
		{ artifactId: "123" },
	])("preserves stock metadata and output %j", details => {
		for (const tool of ["read", "grep"]) expect(result({ ...event(tool, read), details })).toBeUndefined();
	});

	it.each([
		"[Showing lines 1-500 of 2000. Use :501- to continue]",
		"[Output truncated. Read local://123.log for full output]",
		"[…30ln elided; re-read needed ranges with a:5-34]",
		"[Some lines truncated to 768 chars]",
		"[raw output: local://123.log:raw]",
		"Read artifact://123 for full output",
		"Showing files 1-20 of 100. Use skip=20 for the next page, or narrow paths/pattern.",
		"More than 50 matches; grep keeps the first 50 in a file.",
	])("keeps a stock notice without metadata: %s", notice => {
		for (const tool of ["read", "grep"]) expect(result(event(tool, read + notice))).toBeUndefined();
	});

	it("leaves errors, mixed media and other tools alone", () => {
		const image = { type: "image", data: "AA==", mimeType: "image/png" };
		for (const tool of ["read", "grep"]) {
			const original = event(tool, read);
			expect(result({ ...original, isError: true })).toBeUndefined();
			expect(result({ ...original, content: [...original.content, image] })).toBeUndefined();
		}
		expect(result(event("bash", read))).toBeUndefined();
	});
});

describe("a bash sent to the background is no poll", () => {
	it("reads a command that ends with `&` as sent to the background (omp 19.4.10 took bash `async` away)", () => {
		expect(sentToBackground("while ! gh run view 1 --json status; do sleep 30; done &")).toBe(true);
		expect(sentToBackground("bun test > out.log 2>&1 &  ")).toBe(true);
		expect(sentToBackground("sleep 5 &\n")).toBe(true);
	});

	it("never reads `&&`, a redirection, an escaped or quoted `&` as the background", () => {
		expect(sentToBackground("gh run view 1 && sleep 5")).toBe(false);
		expect(sentToBackground("make &&")).toBe(false);
		expect(sentToBackground("cmd >&")).toBe(false);
		expect(sentToBackground("echo a \\&")).toBe(false);
		expect(sentToBackground("echo 'a &")).toBe(false);
		expect(sentToBackground("sleep 5 & gh run view 1")).toBe(false);
	});

	it("takes no look from a background command, as from an `async: true` one", () => {
		const loop = "while true; do gh run view 7; sleep 30; done";
		expect(pollLooks("bash", { command: loop }).map(look => look.kind)).toEqual(["sleep", "gh-run"]);
		expect(pollLooks("bash", { command: `${loop} &` })).toEqual([]);
		expect(pollLooks("bash", { command: loop, async: true })).toEqual([]);
		const tracker = createPollTracker();
		expect(tracker.observe("bash", { command: "gh run view 7 &" })).toEqual([]);
		expect(tracker.observe("bash", { command: "gh run view 7 &" })).toEqual([]);
	});
});

describe("waste guard texts", () => {
	it("never point an agent at bash `async: true` as the way out (the tested omp has no such parameter)", () => {
		for (const text of [READY_LOG_REASON, POLL_HINT, GH_BURST_HINT]) {
			expect(text).not.toMatch(/(?:under|with) async/);
			expect(text).not.toContain("async: true and");
		}
		expect(POLL_HINT).toContain("60 s");
		expect(READY_LOG_REASON).toContain("`wait`");
	});
});
