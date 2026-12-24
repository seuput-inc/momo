import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider, loadLocale, setLanguageOverride } from "../../lib/i18n";
import { type ToolEntry, toolEntriesState, useToolsStore } from "../../stores/tools";
import { useUiStore } from "../../stores/ui";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
Object.assign(window, { requestAnimationFrame: () => 0, cancelAnimationFrame: () => {} });
const writeText = vi.fn(async (_text: string) => {});
Object.defineProperty(globalThis.navigator, "clipboard", { configurable: true, value: { writeText } });

// React DOM must initialize after linkedom globals; static imports initialize it too early.
const { createRoot } = await import("react-dom/client");
const { ExecutionGroup } = await import("./ExecutionGroup");
const { ToolCard } = await import("../tools/ToolCard");

let container: HTMLElement;
let root: Root | undefined;

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	root = undefined;
	setLanguageOverride(null);
	useToolsStore.getState().reset();
	useUiStore.setState({ panelVisible: false, panelTab: "terminal" });
	writeText.mockClear();
});

/** A stock bash result: its text and `details.exitCode`. */
function bash(command: string, text: string, exitCode: number, at: number): ToolEntry {
	return {
		toolName: "bash",
		args: { command },
		status: exitCode ? "error" : "done",
		streamingArgs: "",
		result: { content: [{ type: "text", text }], details: { exitCode } },
		isError: exitCode !== 0,
		startTime: at,
		endTime: at + 1_000,
	};
}

const edit: ToolEntry = {
	toolName: "edit",
	args: { path: "src/a.ts" },
	status: "done",
	streamingArgs: "",
	result: { content: [{ type: "text", text: "ok" }], details: { diff: "+1 one\n+2 two\n-3 three" } },
	isError: false,
	startTime: 0,
	endTime: 500,
};

async function mount(entries: [string, ToolEntry][], onExpand: (next: boolean) => void = () => {}, expanded = false) {
	useToolsStore.setState(toolEntriesState(entries));
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () =>
		root?.render(
			<I18nProvider>
				<ExecutionGroup
					expanded={expanded}
					onExpandedChange={onExpand}
					stepCount={entries.length}
					toolCallIds={entries.map(([id]) => id)}
				>
					{entries.map(([id, entry]) => (
						<ToolCard args={entry.args} key={id} toolCallId={id} toolName={entry.toolName} />
					))}
				</ExecutionGroup>
			</I18nProvider>,
		),
	);
}

/** Every fact of the run, as the head button's accessible name lists them. */
const facts = () =>
	(container.querySelector(".omp-execution-group-header")?.getAttribute("aria-label") ?? "")
		.replace(/^.*?Steps: /, "")
		.split(" · ");

const finding = (name: string) => container.querySelector(`[data-work-finding="${name}"]`) as unknown as HTMLElement;
const mark = () => container.querySelector(".omp-work-head > .omp-work-status");
const click = (element: HTMLElement) =>
	act(async () => element.dispatchEvent(new Event("click", { bubbles: true }) as never));

/** A type check whose command did not error as a tool call: only its exit code says it failed. */
const typesFailedQuietly: ToolEntry = {
	...bash(
		"bun run check:types",
		"src/a.ts(3,3): error TS2322: Type 'string' is not assignable to type 'boolean'.",
		2,
		0,
	),
	status: "done",
	isError: false,
};

describe("work card findings", () => {
	it("names what the checks did instead of counting commands", async () => {
		await mount([
			["edit-1", edit],
			["test-1", bash("bunx vitest run", " Tests  128 passed (128)", 0, 1_000)],
			["status-1", bash("git status --short", " M src/a.ts", 0, 3_000)],
		]);
		expect(facts()).toContain("128 tests passed");
		expect(facts()).toContain("1 command");
		expect(finding("tests").getAttribute("aria-label")).toBe("128 tests passed");
		expect(container.querySelector('[data-work-finding="error"]')).toBeNull();
	});

	it("says each fact once: the head its steps, the chips files and checks, the command count only the label", async () => {
		await mount([
			["edit-1", edit],
			["test-1", bash("bunx vitest run", " Tests  128 passed (128)", 0, 1_000)],
			["status-1", bash("git status --short", " M src/a.ts", 0, 3_000)],
		]);
		// Orca's run header: what the calls did, in first-use order.
		expect(container.querySelector(".omp-summary-part")?.getAttribute("title")).toBe(
			"3 tools · Edited 1 file and ran 2 commands",
		);
		expect(finding("changes")).not.toBeNull();
		expect(finding("tests")).not.toBeNull();
	});

	it("shows a failed build's cause, which opens the steps", async () => {
		let expanded = false;
		await mount(
			[["build-1", bash("bun run build", "vite v7\nerror during build: Could not resolve './x'\n", 1, 0)]],
			next => {
				expanded = next;
			},
		);
		expect(facts()).toContain("build failed");
		const block = finding("error");
		expect(block.querySelector(".omp-work-verdict-cause")?.textContent).toBe(
			"error during build: Could not resolve './x'",
		);
		// The block is the cause: verdict, exit code and cause in one button.
		expect(block.querySelector(".omp-work-verdict-label")?.textContent).toBe("build failed");
		expect(container.querySelectorAll('[data-work-finding="error"]')).toHaveLength(1);
		const cause = block;
		await click(cause);
		expect(expanded).toBe(true);
	});
});

describe("work card verdict", () => {
	it("marks a passing run done with a tick", async () => {
		await mount([["types-1", bash("bun run check:types", "ok", 0, 0)]]);
		expect(mark()?.getAttribute("data-state")).toBe("complete");
		// Orca's turn status: a settled run reads how long it worked.
		expect(container.querySelector(".omp-work-narrative")?.textContent).toBe("Worked for 1s");
		expect(container.querySelector(".omp-execution-group")?.getAttribute("data-verdict")).toBeNull();
		expect(finding("check-typecheck")?.getAttribute("data-tone")).toBe("ok");
	});

	it("reads a run whose type check failed as failed, though no command errored", async () => {
		let expanded = false;
		await mount([["types-1", typesFailedQuietly]], next => {
			expanded = next;
		});
		expect(mark()?.getAttribute("data-state")).toBe("failed");
		expect(mark()?.getAttribute("aria-label")).toBe("A check failed");
		expect(container.querySelector(".omp-work-narrative")?.textContent).toBe("A check failed");
		expect(container.querySelector(".omp-execution-group")?.getAttribute("data-verdict")).toBe("failed");
		expect(container.querySelector('[data-work-finding^="check-"]')).toBeNull();
		const block = finding("error");
		expect(block.textContent).toContain("type check failed");
		expect(block.querySelector(".omp-work-verdict-meta")?.textContent).toBe("exit 2");
		expect(block.querySelector(".omp-work-verdict-cause")?.textContent).toContain("TS2322");
		await click(block);
		expect(expanded).toBe(true);
	});

	it("keeps an interrupted run interrupted, never a failed check", async () => {
		const aborted: ToolEntry = { ...bash("bun run check:types", "", 0, 0), status: "aborted", result: undefined };
		await mount([["types-1", aborted]]);
		expect(mark()?.getAttribute("data-state")).toBe("stopped");
		expect(container.querySelector(".omp-execution-group")?.getAttribute("data-verdict")).toBeNull();
		expect(container.querySelector('[data-work-finding="error"], [data-work-finding^="check-"]')).toBeNull();
		// A stopped command is never silent: it is its own chip.
		expect(finding("stopped")?.textContent).toContain("1 interrupted");
	});
});

describe("work card failures", () => {
	it("shows one verdict block for what the work ended on: the failing check first, the last step folded into one line", async () => {
		let expanded = false;
		await mount(
			[
				["push-1", bash("git push origin main", "fatal: denied", 128, 0)],
				["types-1", typesFailedQuietly],
				["deploy-1", bash("./deploy.sh", "deploy: no target", 2, 5_000)],
			],
			next => {
				expanded = next;
			},
		);
		const blocks = [...container.querySelectorAll('[data-work-finding="error"]')];
		expect(blocks).toHaveLength(1);
		expect(blocks[0]?.textContent).toContain("type check failed");
		const more = container.querySelector('[data-work-finding="more-failed"]') as unknown as HTMLElement;
		expect(more.textContent).toBe("+1 more failed");
		expect(finding("intermediate")).toBeNull();
		await click(more);
		expect(expanded).toBe(true);
	});

	it("shows the failed command the work ended on, named by the program it ran", async () => {
		await mount([
			["a", bash("cd src && FOO=1 ./first.sh", "first: boom", 1, 0)],
			["b", bash("cd src && FOO=1 env git push origin main", "fatal: denied", 128, 5_000)],
		]);
		const block = finding("error");
		expect(block.querySelector(".omp-work-verdict-label")?.textContent).toBe("git push failed");
		expect(block.querySelector(".omp-work-verdict-cause")?.textContent).toBe("fatal: denied");
		expect(container.querySelector('[data-work-finding="more-failed"]')).toBeNull();
		expect(finding("intermediate")).toBeNull();
	});

	it("never blames the first step of a chain whose exit code any step could have set", async () => {
		const command =
			"git merge --ff-only -q origin/main && git describe --tags && grep -n '\"version\"' package.json && grep -n '0\\.91' README*.md";
		await mount([["a", bash(command, 'v0.91.0\n3:  "version": "0.92.0",', 1, 0)]]);
		const block = finding("error");
		expect(block.querySelector(".omp-work-verdict-label")?.textContent).toBe("Command failed");
		expect(block.querySelector(".omp-work-verdict-meta")?.textContent).toBe("exit 1");
		// The head reads the lone command as Orca's does; the facts never name its first step as the failure.
		expect(container.querySelector(".omp-summary-part")?.getAttribute("title")).toBe(`1 tool · ${command}`);
		expect(facts().join(" · ")).not.toContain("git merge");
	});

	it("names a failed pipeline after its last stage, whose exit code the block shows", async () => {
		await mount([["a", bash("./deploy.sh 2>&1 | grep -v warning", "", 1, 0)]]);
		const block = finding("error");
		expect(block.querySelector(".omp-work-verdict-label")?.textContent).toBe("grep failed");
		expect(block.querySelector(".omp-work-verdict-meta")?.textContent).toBe("exit 1");
	});

	it("names no stage of a failed pipeline under pipefail: any stage could have set its exit code", async () => {
		await mount([["a", bash("set -o pipefail; ./deploy.sh 2>&1 | tee deploy.log", "deploy: no target", 2, 0)]]);
		expect(finding("error").querySelector(".omp-work-verdict-label")?.textContent).toBe("Command failed");
	});

	it("has no folded line for a single failure", async () => {
		await mount([["a", bash("./first.sh", "first: boom", 1, 0)]]);
		expect(container.querySelector('[data-work-finding="more-failed"]')).toBeNull();
	});

	it("opens the steps, with nothing to reveal, for a failed command that has no call of its own", async () => {
		let expanded = false;
		await mount([["a", bash("./first.sh", "first: boom", 1, 0)]], next => {
			expanded = next;
		});
		await click(finding("error"));
		expect(expanded).toBe(true);
	});
});

describe("work card recovery", () => {
	const rejected: ToolEntry = {
		...edit,
		status: "error",
		isError: true,
		result: { content: [{ type: "text", text: "Edit rejected: old text not found in src/a.ts" }] },
	};
	const redone: ToolEntry = { ...edit, startTime: 1_000, endTime: 1_500 };

	it("stays green for a rejected edit redone on the same path, and copies it as fixed", async () => {
		await mount([
			["edit-1", rejected],
			["edit-2", redone],
		]);
		expect(mark()?.getAttribute("data-state")).toBe("complete");
		expect(container.querySelector(".omp-execution-group")?.getAttribute("data-verdict")).toBeNull();
		expect(container.querySelector('[data-work-finding="error"]')).toBeNull();
		await click(container.querySelector(".omp-work-copy") as unknown as HTMLElement);
		expect(writeText.mock.calls[0]?.[0]).toContain("Failed, then fixed by a rerun\n- ✕ → ✓ edit src/a.ts");
	});

	it("keeps the rejected edit marked failed in the opened steps of the green card", async () => {
		await mount(
			[
				["edit-1", rejected],
				["edit-2", redone],
			],
			() => {},
			true,
		);
		expect(mark()?.getAttribute("data-state")).toBe("complete");
		const step = (id: string) => container.querySelector(`.omp-tool-card[data-tool-call-id="${id}"]`);
		expect(step("edit-1")?.getAttribute("data-tool-error")).toBe("true");
		expect(step("edit-1")?.querySelector(".omp-tool-state")?.textContent).toBe("Failed");
		expect(step("edit-2")?.getAttribute("data-tool-error")).toBeNull();
	});

	it("keeps a rejected edit in the copied summary when the next edit changes a different file", async () => {
		await mount([
			["edit-1", rejected],
			["edit-2", { ...redone, args: { path: "src/b.ts" } }],
		]);
		expect(mark()?.getAttribute("data-state")).toBe("complete");
		expect(container.querySelector('[data-work-finding="error"]')).toBeNull();
		expect(finding("intermediate")).toBeNull();
		await click(container.querySelector(".omp-work-copy") as unknown as HTMLElement);
		expect(writeText.mock.calls[0]?.[0]).toContain("Failed along the way, not rerun\n- ✕ edit src/a.ts");
	});

	it("shows the latest passing test run even when an earlier run failed in another package", async () => {
		let expanded = false;
		await mount(
			[
				[
					"test-a",
					{
						...bash("bunx vitest run", " FAIL packages/a/src/x.test.ts > adds\n Tests  1 failed (3)", 1, 0),
						args: { command: "bunx vitest run", cwd: "packages/a" },
					},
				],
				["probe", bash("command -v magick", "", 1, 2_000)],
				[
					"test-b",
					{
						...bash("bunx vitest run", " Tests  4 passed (4)", 0, 4_000),
						args: { command: "bunx vitest run", cwd: "packages/b" },
					},
				],
			],
			next => {
				expanded = next;
			},
		);
		expect(mark()?.getAttribute("data-state")).toBe("complete");
		expect(container.querySelector('[data-work-finding="error"]')).toBeNull();
		expect(finding("tests").getAttribute("aria-label")).toBe("4 tests passed");
		expect(finding("intermediate")).toBeNull();
		await click(finding("tests"));
		expect(expanded).toBe(true);
	});

	it("stays red for a failed test run that is the run's last, whatever came after it", async () => {
		await mount([
			["test-1", bash("bunx vitest run", " FAIL src/a.test.ts > adds\n Tests  1 failed (3)", 1, 0)],
			["status-1", bash("git status", "nothing to commit", 0, 2_000)],
		]);
		expect(mark()?.getAttribute("data-state")).toBe("failed");
		expect(finding("error").querySelector(".omp-work-verdict-label")?.textContent).toBe("1 test failed");
	});

	it.each([
		["en", false],
		["en", true],
		["ko", false],
		["ko", true],
	] as const)("keeps an earlier failed push on its step only (%s, expanded=%s)", async (lang, expanded) => {
		await loadLocale(lang);
		setLanguageOverride(lang);
		await mount(
			[
				["push-1", bash("git push origin main", "fatal: denied", 128, 0)],
				["status-1", bash("git status", "nothing to commit", 0, 2_000)],
			],
			undefined,
			expanded,
		);
		const head = container.querySelector(".omp-execution-group-header");
		expect(head?.getAttribute("aria-expanded")).toBe(String(expanded));
		const intermediate = /중간 오류|errors? along the way/i;
		expect(head?.getAttribute("aria-label")).not.toMatch(intermediate);
		expect(container.textContent).not.toMatch(intermediate);
		expect(container.querySelector(".omp-work-facts")).toBeNull();
		const row = container.querySelector('[data-tool-call-id="push-1"] .omp-tool-state');
		if (expanded) expect(row?.textContent).toBe(lang === "ko" ? "실패" : "Failed");
		else expect(row).toBeNull();
	});

	it("goes green once the same push is retried and passes", async () => {
		await mount([
			["push-1", bash("git push origin main", "fatal: denied", 128, 0)],
			["push-2", bash("git push origin main", "main -> main", 0, 2_000)],
		]);
		expect(mark()?.getAttribute("data-state")).toBe("complete");
		expect(container.querySelector('[data-work-finding="error"]')).toBeNull();
	});

	// 2026-10-19: a piped test run that printed failures under exit 0; read as failed though its exit code was 0.
	it("stays red for tests whose output showed failures under exit 0 when that run is the last test run", async () => {
		await mount([
			["test-1", bash("bunx vitest run src/a.test.ts | tail -5", " × adds\n Tests  3 failed | 1 passed (4)", 0, 0)],
			["push-1", bash("git push origin main", "main -> main", 0, 2_000)],
		]);
		expect(container.querySelector(".omp-execution-group")?.getAttribute("data-verdict")).toBe("failed");
		expect(finding("error").querySelector(".omp-work-verdict-label")?.textContent).toBe("3 tests failed");
	});

	it("says one thing for a check rerun inside a chain of checks: passed in the mark, no block, fixed in Copy summary", async () => {
		await mount([
			["lint-1", bash("node scripts/lint-surfaces.mjs", "✖ raw button in Foo.tsx", 1, 0)],
			["lint-2", bash("node scripts/lint-surfaces.mjs && bunx biome check src", "Checked 9 files", 0, 2_000)],
		]);
		expect(mark()?.getAttribute("data-state")).toBe("complete");
		expect(container.querySelector('[data-work-finding="error"]')).toBeNull();
		await click(container.querySelector(".omp-work-copy") as unknown as HTMLElement);
		const text = writeText.mock.calls[0]?.[0] ?? "";
		expect(text).not.toContain("- ✕ lint failed");
		expect(text).toContain("Failed, then fixed");
	});

	it("stays green for a read that found nothing", async () => {
		await mount([
			[
				"read-1",
				{
					...edit,
					toolName: "read",
					args: { path: "missing.ts" },
					status: "error",
					isError: true,
					result: { content: [{ type: "text", text: "ENOENT" }] },
				},
			],
		]);
		expect(mark()?.getAttribute("data-state")).toBe("complete");
		expect(container.querySelector('[data-work-finding="error"]')).toBeNull();
	});
});

// The owner's report (6 Nov 2026, v0.116.0): a test that failed on one card and passed on the next, after the agent
// wrote a sentence between them, left the first card a ✕ and a red box: a failure the work went on past read as its end.
describe("work card in its turn", () => {
	const failing = bash("bunx vitest run", " FAIL src/a.test.ts > adds\n Tests  1 failed | 3 passed (4)", 1, 0);
	const cards = () => [...container.querySelectorAll(".omp-execution-group")] as unknown as HTMLElement[];
	const markOf = (card: HTMLElement | undefined) => card?.querySelector(".omp-work-head > .omp-work-status");

	/** One turn of cards, each a list of calls, every card given the same turn as the transcript gives it. */
	async function mountTurn(groups: [string, ToolEntry][][], end: { running?: boolean; failedEnd?: boolean } = {}) {
		const entries = groups.flat();
		useToolsStore.setState(toolEntriesState(entries));
		const turn = {
			ids: entries.map(([id]) => id),
			stops: new Map<string, number>(),
			running: end.running ?? false,
			failedEnd: end.failedEnd ?? false,
		};
		container = document.createElement("div") as unknown as HTMLElement;
		document.body.appendChild(container as never);
		root = createRoot(container as unknown as Element);
		await act(async () =>
			root?.render(
				<I18nProvider>
					{groups.map((group, index) => (
						<ExecutionGroup
							endsTurn={index === groups.length - 1}
							expanded={false}
							key={group[0]?.[0]}
							live={end.running === true && index === groups.length - 1}
							onExpandedChange={() => {}}
							stepCount={group.length}
							superseded={index < groups.length - 1}
							toolCallIds={group.map(([id]) => id)}
							turn={turn}
						>
							<div />
						</ExecutionGroup>
					))}
				</I18nProvider>,
			),
		);
	}

	it("copies a failed test as fixed when a later card reran it successfully", async () => {
		await mountTurn([[["test-a", failing]], [["test-b", bash("bunx vitest run", " Tests  4 passed (4)", 0, 5_000)]]]);
		const [first, second] = cards();
		expect(markOf(first)?.getAttribute("data-state")).toBe("complete");
		expect(first?.querySelector('[data-work-finding="error"]')).toBeNull();
		expect(first?.querySelector('[data-work-finding="intermediate"]')).toBeNull();
		expect(second?.querySelector('[data-work-finding="tests"]')?.getAttribute("aria-label")).toBe("4 tests passed");
		await click(first?.querySelector(".omp-work-copy") as unknown as HTMLElement);
		expect(writeText.mock.calls[0]?.[0]).toContain("Failed, then fixed by a rerun\n- ✕ → ✓ bunx vitest run");
	});

	it("is no error while the turn still runs, though nothing fixed the failure yet", async () => {
		const rerun: ToolEntry = { ...bash("bunx vitest run", "", 0, 5_000), status: "running", result: undefined };
		await mountTurn([[["test-a", failing]], [["test-b", rerun]]], { running: true });
		const [first] = cards();
		expect(markOf(first)?.getAttribute("data-state")).toBe("complete");
		expect(first?.querySelector('[data-work-finding="error"]')).toBeNull();
		expect(first?.querySelector('[data-work-finding="intermediate"]')).toBeNull();
	});

	it("is no error on a card whose failure the work went on past to its end", async () => {
		await mountTurn([
			[["checkout", bash("git checkout -- src/missing.ts", "error: pathspec 'src/missing.ts' did not match", 1, 0)]],
			[["status", bash("git status --short", " M src/a.ts", 0, 5_000)]],
		]);
		const [first] = cards();
		expect(markOf(first)?.getAttribute("data-state")).toBe("complete");
		expect(first?.querySelector('[data-work-finding="error"]')).toBeNull();
		expect(first?.querySelector('[data-work-finding="intermediate"]')).toBeNull();
	});

	it("stays red on the card whose failed test run is the turn's last test run", async () => {
		await mountTurn([[["test-a", failing]], [["status", bash("git status --short", " M src/a.ts", 0, 5_000)]]]);
		const [first, second] = cards();
		expect(markOf(first)?.getAttribute("data-state")).toBe("failed");
		expect(first?.querySelector('[data-work-finding="error"]')?.textContent).toContain("1 test failed");
		expect(second?.querySelector('[data-work-finding="error"]')).toBeNull();
	});

	it("stays red on the card whose last step failed with nothing after it", async () => {
		await mountTurn([
			[["status", bash("git status --short", " M src/a.ts", 0, 0)]],
			[["push", bash("git push origin main", "fatal: denied", 128, 5_000)]],
		]);
		const [, second] = cards();
		expect(markOf(second)?.getAttribute("data-state")).toBe("failed");
		expect(second?.querySelector('[data-work-finding="error"]')?.textContent).toContain("git push failed");
	});

	it("stays red for a failure nothing fixed on the card the turn's own error end follows, and only there", async () => {
		await mountTurn(
			[
				[["push-a", bash("git push origin main", "fatal: denied", 128, 0)]],
				[
					["push-b", bash("git push origin dev", "fatal: denied", 128, 5_000)],
					["status", bash("git status --short", " M src/a.ts", 0, 8_000)],
				],
			],
			{ failedEnd: true },
		);
		const [first, second] = cards();
		expect(first?.querySelector('[data-work-finding="error"]')).toBeNull();
		expect(second?.querySelector('[data-work-finding="error"]')?.textContent).toContain("git push failed");
	});
});

describe("work card without output", () => {
	it("says what a run of only reads and searches read and searched in its head", async () => {
		const read = (path: string, at: number): ToolEntry => ({
			...edit,
			toolName: "read",
			args: { path },
			result: { content: [{ type: "text", text: "x" }] },
			startTime: at,
			endTime: at + 100,
		});
		const search: ToolEntry = { ...read("src", 900), toolName: "grep", args: { pattern: "x" } };
		await mount([
			["r1", read("a.ts", 0)],
			["r2", read("b.ts", 200)],
			["s1", search],
		]);
		// Orca's sentence, in first-use order; the facts keep the counts for the button's name and Copy summary.
		expect(container.querySelector(".omp-summary-part")?.getAttribute("title")).toBe(
			"3 tools · Read 2 files and searched 1 time",
		);
		expect(facts()).toEqual(["Read 2 files", "1 search", "1s"]);
		expect(container.querySelector(".omp-execution-group-summary")?.textContent).not.toContain("3 steps");
	});

	it("counts agent-desktop's calls as desktop steps, and an empty find among them leaves the card complete", async () => {
		const desktop = (tool: string, args: Record<string, unknown>, at: number, failed = false): ToolEntry => ({
			...edit,
			toolName: `mcp__agent_desktop_desktop_${tool}`,
			args,
			...(failed ? { status: "error" as const, isError: true } : {}),
			result: {
				content: [
					{
						type: "text",
						text: failed
							? 'Error: {"ok":false,"command":"find","error":{"code":"ELEMENT_NOT_FOUND","message":"no match"}}'
							: '{"ok":true}',
					},
				],
			},
			startTime: at,
			endTime: at + 100,
		});
		await mount([
			[
				"r1",
				{ ...edit, toolName: "read", args: { path: "a.md" }, result: { content: [{ type: "text", text: "x" }] } },
			],
			// The tool's docs, read before its first use (the Windows run, 6 Nov 2026): never a file read.
			[
				"x1",
				{
					...edit,
					toolName: "read",
					args: { path: "xd://mcp__agent_desktop_desktop_find" },
					result: { content: [{ type: "text", text: "schema" }] },
				},
			],
			["d1", desktop("find", { app: "TextEdit", name: "File" }, 200, true)],
			["d2", desktop("click", { ref_id: "@s1:e86" }, 400)],
			["d3", desktop("type", { ref_id: "@s2:e2", text: "hello" }, 600)],
		]);
		expect(mark()?.getAttribute("data-state")).toBe("complete");
		expect(container.querySelector(".omp-summary-part")?.getAttribute("title")).toBe(
			"5 tools · 3 desktop steps · Read 1 file",
		);
	});

	it("shows an agent-desktop look that matched nothing as such, and a refused action as Failed though a retry fixed it", async () => {
		const call = (tool: string, args: Record<string, unknown>, at: number, error?: string): ToolEntry => ({
			...edit,
			toolName: `mcp__agent_desktop_desktop_${tool}`,
			args,
			...(error ? { status: "error" as const, isError: true } : {}),
			result: {
				content: [
					{
						type: "text",
						text: error ? `Error: {"ok":false,"command":"${tool}","error":{"code":"${error}"}}` : '{"ok":true}',
					},
				],
			},
			startTime: at,
			endTime: at + 100,
		});
		await mount(
			[
				["f1", call("find", { app: "TextEdit", name: "File" }, 0, "ELEMENT_NOT_FOUND")],
				["c1", call("click", { ref_id: "@s1:e86" }, 200, "APP_UNRESPONSIVE")],
				["c2", call("click", { ref_id: "@s1:e86" }, 400)],
			],
			() => {},
			true,
		);
		expect(mark()?.getAttribute("data-state")).toBe("complete");
		const state = (id: string) =>
			container.querySelector(`[data-tool-call-id="${id}"] .omp-tool-state`)?.textContent ?? "";
		expect(state("f1")).toBe("Nothing matched");
		expect(state("c1")).toBe("Failed");
	});
});

describe("work card changes", () => {
	it("offers Changes for a run that edited files and opens the diff view", async () => {
		await mount([["edit-1", edit]]);
		const chip = container.querySelector('[data-work-finding="changes"]') as unknown as HTMLElement;
		await act(async () => chip.dispatchEvent(new Event("click", { bubbles: true }) as never));
		expect(useUiStore.getState()).toMatchObject({ panelTab: "diff", panelVisible: true });
	});
});
