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

function hooks() {
	const on = vi.fn();
	install({ on } as unknown as Parameters<typeof install>[0]);
	const handlers = on.mock.calls.filter(([name]) => name === "tool_result");
	return {
		handlers,
		result: handlers[0][1],
		emit: (type: string, event = {}) => on.mock.calls.find(([name]) => name === type)?.[1]({ type, ...event }),
	};
}

describe("bash output left whole by stock", () => {
	const rows = Array.from({ length: 300 }, (_, i) => `src/한글🌿/${i}.ts\r\n`).join("");
	const history = "deadbee fix: preserve deprecation warnings and Basic credentials\n".repeat(200);
	function bash(command: string, text = rows) {
		return {
			toolName: "bash",
			toolCallId: "output",
			input: { command },
			content: [{ type: "text", text }],
			details: { exitCode: 0 },
			isError: false,
		};
	}

	it.each([
		["find src -maxdepth 3 | sort", rows],
		["git log --oneline -n 200", history],
		["git log --oneline -n 200 | grep fix", history.trimEnd()],
		["cd 'my dir' && ls -la | head -n 200 | tail -50 | uniq -c | nl -ba", rows],
		["git status --porcelain=v2 | cut -d / -f 1,3-5 | tr a b | wc -l", rows],
		["ls | rg -inFwc fix | grep -ivnEwc 'some text' | sed -n '1,300p'", rows],
		["find src | sort", "src/error-detail.ts\nsrc/preload-failure.ts\n".repeat(150)],
		["ls", "error.ts\nwarning.ts\npanic-handler\nerrors\nwarning\n".repeat(100)],
		["ls -la", "drwxr-xr-x  2 user staff 64 Dec 20 12:00 errors\n".repeat(100)],
		["git status", " M src/error.ts\n?? error.log\nA  failure.ts\n\tmodified:   src/warning.ts\n".repeat(100)],
	])("excerpts complete first and last rows then only reports repeats of %s", (command, original) => {
		const { result } = hooks();
		const event = bash(command, original);
		const reply = result(event);
		expect(Object.keys(reply ?? {})).toEqual(["content"]);
		const text = reply.content[0].text;
		expect(Buffer.byteLength(text)).toBeLessThanOrEqual(1792);
		const count = original.replace(/\n$/, "").split("\n").length;
		expect(text).toContain(`${count} lines, ${Buffer.byteLength(original)} bytes`);
		const [first, last] = text.split(/\[Momo excerpt.*Narrow.*\]\n/);
		expect(first.endsWith("\n") && original.startsWith(first)).toBe(true);
		expect(last && original.endsWith(`\n${last}`)).toBe(true);
		expect(result(event)?.content[0].text).toMatch(/Same output as earlier/);
		expect(event).toEqual(bash(command, original));
	});

	it("keys repeats by producer and exact output, scoped to the current session", () => {
		const { result, emit } = hooks();
		for (const command of [
			"cat a | nl -ba",
			"rg -n word src",
			"grep -ir word src",
			"sed -n '2,400p' a",
			"head -n 500 a",
			"tail -300 a",
			"nl -ba a",
		]) {
			expect(result(bash(command))).toBeUndefined();
			expect(result(bash(command, rows.trimEnd()))).toBeUndefined();
			expect(result(bash(command))?.content[0].text).toMatch(/Same output as earlier in this session.*300 lines/);
		}
		expect(result(bash("cat b"))?.content[0].text).toContain("Same output");
		expect(hooks().result(bash("cat a"))).toBeUndefined();
		emit("session_switch");
		expect(result(bash("cat a"))).toBeUndefined();
	});

	it("compares the exact bash body and preserves stock's current duration on repeats", () => {
		const { result } = hooks();
		const timed = (body: string, seconds: string) => ({
			...bash("cat a", `${body}\n\n[took ${seconds}s]`),
			details: { wallTimeNoticeEmitted: true, wallTimeMs: Number(seconds) * 1000 },
		});
		const repeat = "[Same output as earlier in this session; 300 lines]";
		expect(result(timed(rows, "1.22"))).toBeUndefined();
		expect(result(bash("cat a"))?.content[0].text).toBe(repeat);
		expect(result(timed(rows, "2.50"))?.content[0].text).toBe(`${repeat}\n\n[took 2.50s]`);
		expect(result(timed(rows.trimEnd(), "2.50"))).toBeUndefined();
		// A command can print the same footer itself, even when stock adds one too.
		const printed = `${rows}\n\n[took 1.22s]`;
		expect(result(bash("cat a", printed))).toBeUndefined();
		expect(result(timed(printed, "3.00"))?.content[0].text).toContain("303 lines]");
	});

	it("budgets the duration separately from the listing it describes", () => {
		const { result } = hooks();
		const timing = "\n\n[took 1.23s]";
		const listing = result({
			...bash("ls", rows + timing),
			details: { wallTimeNoticeEmitted: true, wallTimeMs: 1234 },
		}).content[0].text;
		expect(listing).toContain(`[Momo excerpt of 300 lines, ${Buffer.byteLength(rows)} bytes.`);
		expect(listing.endsWith(timing)).toBe(true);
		expect(Buffer.byteLength(listing)).toBeLessThanOrEqual(1792);
		expect(result(bash("ls"))?.content[0].text).toContain("Same output");
	});

	it.each(["session_compact", "session_clear", "auto_compaction_end"])(
		"delivers the full read again after %s removes earlier context",
		type => {
			const { result, emit } = hooks();
			const read = bash("cat a");
			expect(result(read)).toBeUndefined();
			expect(result(read)?.content[0].text).toContain("Same output");
			emit(type);
			expect(result(read)).toBeUndefined();
			expect(result(read)?.content[0].text).toContain("Same output");
		},
	);

	it.each([{ aborted: true }, { aborted: false, skipped: true }])(
		"keeps repeat detection when auto-compaction leaves context intact %j",
		event => {
			const { result, emit } = hooks();
			const read = bash("cat a");
			expect(result(read)).toBeUndefined();
			emit("auto_compaction_end", event);
			expect(result(read)?.content[0].text).toContain("Same output");
		},
	);

	it("evicts the least recently seen of 64 results", () => {
		const { result } = hooks();
		const read = (n: number) => result(bash("cat a", rows + n));
		for (let i = 0; i < 64; i++) expect(read(i)).toBeUndefined();
		// A protected read must not evict even the oldest entry.
		expect(result(bash("cat a", `${rows}MOMO_SESSION_LEASE=fixture`))).toBeUndefined();
		expect(read(0)).toBeDefined();
		expect(read(64)).toBeUndefined();
		expect(read(1)).toBeUndefined();
		expect(read(0)).toBeDefined();
	});

	it("bounds the eligible range by UTF-8 bytes", () => {
		const { result } = hooks();
		for (const bytes of [4096, 4097, 51200, 51201]) {
			const text = "🌿".repeat(Math.floor(bytes / 4)) + "x".repeat(bytes % 4);
			const event = bash("ls", text);
			for (let i = 0; i < 2; i++) expect(!!result(event)).toBe(bytes > 4096 && bytes <= 51200);
		}
	});

	it("leaves failures, mixed media and stock excerpts out of the cache", () => {
		const { result } = hooks();
		const event = bash("find src");
		const image = { type: "image", data: "AA==", mimeType: "image/png" };
		for (const update of [
			{ isError: true },
			{ content: [...event.content, image] },
			{ details: { exitCode: 2 } },
			{ details: { meta: { exitCode: 1 } } },
			{ details: { outputIncomplete: true } },
			{ details: { timedOut: true } },
		])
			expect(result({ ...event, ...update })).toBeUndefined();
		for (const key of ["minimized", "truncated", "artifactId", "limits", "truncation"]) {
			const field = { [key]: true };
			for (const details of [field, { meta: field }]) expect(result({ ...event, details })).toBeUndefined();
		}
		expect(result(event)?.content[0].text).toContain("Momo excerpt");
	});

	it("rejects shell syntax, non-stdin filters, patches and unsafe producers even on repeats", () => {
		const { result } = hooks();
		for (const command of [
			"git diff",
			"git show",
			"git log -p",
			"git log --patch",
			"git log -L1,5:a",
			"git log --output=a",
			"git status -v",
			"git status -vs",
			"git status -sv",
			"git status --ve",
			"find . -delete",
			"find . -execdir cmd +",
			"find . -okdir cmd",
			"find . -fprint0 a",
			"find . -fls a",
			"sed -n 1wout a",
			"rg --pre helper fix",
			"ls > out",
			"ls < in",
			"ls || head",
			"ls; pwd",
			"ls | head $(pwd)",
			"ls | head `pwd`",
			"ls | tee a",
			"ls | sort && pwd",
			"ls | | head",
			"ls | head\npwd",
			...[
				"head -n 5 file",
				"tail -100 file",
				"sort file",
				"sort -uoout",
				"uniq - out",
				"nl -ba file",
				"cut -d: -f1 file",
				"wc -l file",
				"wc --files0-from=file",
				"tr a b file",
				"grep fix file",
				"grep file -e fix",
				"rg file -e fix",
				"rg fix .",
				"grep -r fix",
				"grep -ifpatterns fix",
				"rg --files",
				"rg -f file",
				"sed -n 1p file",
				"sed -n 1e",
			].map(stage => `find src | ${stage} | sort`),
		])
			for (let i = 0; i < 2; i++) expect(result(bash(command)), command).toBeUndefined();
	});

	it("keeps diagnostics, conflicts, stock notices, secrets and patch rows anywhere in output", () => {
		const { result } = hooks();
		for (const command of [
			"git status --short",
			"find src | sort",
			"cat a | nl -ba",
			"git log --oneline | grep fix",
		]) {
			for (const marker of [
				"Permission denied",
				"No such file or directory",
				"find: unknown predicate",
				"fatal: bad ref",
				"error: bad path",
				"warning: unused\n  --> a:1",
				"A failure occurred",
				"? warning",
				"stderr | a.test.ts\n    at foo:1",
				"⚠ obsolete option",
				"\x1b[33mwarning:\x1b[0m bad option",
				"UU src/a",
				"     1\tUU src/a",
				"u AA N...",
				"21:both modified: a",
				"Unmerged paths:",
				"CONFLICT (content): a",
				"diff --git a/x b/x",
				"@@ -2 +2 @@",
				"[output summarized by the git filter]",
				"[Output truncated]",
				"[raw output: local://123.log:raw]",
				"Authorization: Basic Zm9vOmJhcg==",
				"Basic dGVzdDp0ZXN0",
				JSON.stringify(JSON.stringify({ MOMO_SESSION_LEASE: "fixture" })),
				"Bearer fixture",
				"-----BEGIN PRIVATE KEY-----",
				"API_KEY=fixture",
				"password=fixture",
				`sk-${"a".repeat(24)}`,
			])
				for (let i = 0; i < 2; i++)
					expect(result(bash(command, `${rows + marker}\n${rows}`)), `${command}: ${marker}`).toBeUndefined();
		}
	});
});

describe("large read and grep results", () => {
	const { handlers, result } = hooks();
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
