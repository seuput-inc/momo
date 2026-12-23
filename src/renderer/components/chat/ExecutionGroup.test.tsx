import { parseHTML } from "linkedom";
import { act, type ReactNode, useState } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { useMessagesStore } from "../../stores/messages";
import { useSubagentsStore } from "../../stores/subagents";
import { type ToolEntry, toolEntriesState, useToolsStore } from "../../stores/tools";
import { resolveWorkGroup } from "./work/WorkStatus";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

let frameId = 0;
const frames = new Map<number, FrameRequestCallback>();
Object.assign(window, {
	requestAnimationFrame: (callback: FrameRequestCallback) => {
		const id = ++frameId;
		frames.set(id, callback);
		return id;
	},
	cancelAnimationFrame: (id: number) => frames.delete(id),
});

async function flushFrame() {
	const pending = [...frames.values()];
	frames.clear();
	await act(async () => {
		for (const callback of pending) callback(0);
	});
}

const { createRoot } = await import("react-dom/client");
const { ExecutionGroup } = await import("./ExecutionGroup");
const { ToolCard } = await import("../tools/ToolCard");
// The edit and write bodies are their own chunk (tools/index.tsx); the app loads them in its first idle moment.
await (await import("../tools")).preloadFileChangeRenderers();

let container: HTMLElement;
let root: Root;

function toolEntry(status: "running" | "error", isError = false): ToolEntry {
	return {
		toolName: "bash",
		args: status === "error" ? { command: "false" } : {},
		status,
		streamingArgs: "",
		result: status === "error" ? { content: [{ type: "text", text: "failed" }], details: { exitCode: 1 } } : null,
		isError,
		startTime: 1,
		endTime: status === "running" ? null : 2,
	};
}

function StatefulExecutionGroup({
	children,
	failureCount,
	live,
	toolCallIds,
}: {
	children: ReactNode;
	failureCount: number;
	live: boolean;
	toolCallIds: string[];
}) {
	const [expanded, setExpanded] = useState(false);
	return (
		<ExecutionGroup
			expanded={expanded}
			failureCount={failureCount}
			live={live}
			onExpandedChange={setExpanded}
			stepCount={2}
			toolCallIds={toolCallIds}
		>
			{children}
		</ExecutionGroup>
	);
}

/** The head button's accessible name: every fact of the run, whether or not the head draws it. */
const headLabel = () => container.querySelector(".omp-execution-group-header")?.getAttribute("aria-label");

async function mount(
	toolCallIds: string[] = [],
	live = false,
	children: ReactNode = <div data-testid="details">tool details</div>,
	failureCount = 0,
): Promise<void> {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<StatefulExecutionGroup failureCount={failureCount} live={live} toolCallIds={toolCallIds}>
					{children}
				</StatefulExecutionGroup>
			</I18nProvider>,
		);
	});
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	useToolsStore.getState().reset();
	useMessagesStore.getState().reset();
	useSubagentsStore.getState().reset();
	frames.clear();
});

async function toggleWork() {
	await act(async () => container.querySelector<HTMLButtonElement>(".omp-execution-group-header")?.click());
}

describe("ExecutionGroup", () => {
	for (const focused of [true, false]) {
		it(`keeps focus on the ${focused ? "disclosure" : "other control"} across the first tool and completion`, async () => {
			await mount([], true);
			const disclosure = () => container.querySelector<HTMLButtonElement>(".omp-execution-group-header");
			const other = document.createElement("button");
			document.body.appendChild(other);
			let active: HTMLElement | null = focused ? disclosure() : other;
			Object.defineProperty(document, "activeElement", {
				configurable: true,
				get: () => (active?.isConnected ? active : document.body),
			});
			const focus = vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
				active = this;
			});
			const render = async (live: boolean) => {
				await act(async () => {
					useToolsStore.setState(
						toolEntriesState([["call", { ...toolEntry("running"), status: live ? "running" : "done" }]]),
					);
					root.render(
						<I18nProvider>
							<StatefulExecutionGroup failureCount={0} live={live} toolCallIds={["call"]}>
								<ToolCard toolCallId="call" toolName="bash" args={{}} />
							</StatefulExecutionGroup>
						</I18nProvider>,
					);
				});
				expect(document.activeElement).toBe(focused ? disclosure() : other);
			};
			try {
				expect(disclosure()).not.toBeNull();
				await render(true);
				expect(disclosure()?.classList.contains("omp-work-steps-toggle")).toBe(true);
				expect(container.querySelector(".omp-live-step > [role=status]")?.textContent).toBe("");
				expect(disclosure()?.getAttribute("aria-label")).toContain("1 running");
				await render(false);
				expect(disclosure()?.classList.contains("omp-work-steps-toggle")).toBe(false);
				if (!focused) expect(focus).not.toHaveBeenCalled();
			} finally {
				focus.mockRestore();
				Reflect.deleteProperty(document, "activeElement");
				other.remove();
			}
		});
	}

	it("previews a running replacement with line counts and mounts the diff only on request", async () => {
		const args = { Path: "/repo/MEMORY.md", Target: "first\nsecond", Replacement: "one\ntwo\nthree" };
		useToolsStore.setState(toolEntriesState([["change", { ...toolEntry("running"), toolName: "edit_file", args }]]));
		await mount(["change"], true, <ToolCard toolCallId="change" toolName="edit_file" args={args} />);
		expect(container.querySelector(".omp-tool-header .omp-tool-diffstat")?.textContent).toContain("+3−2");
		expect(container.querySelector(".omp-work-stage")).toBeNull();
		expect(container.querySelector(".omp-execution-group-body")).not.toBeNull();
		await toggleWork();
		expect(container.querySelector(".omp-work-stage .omp-tool-diff-well")?.textContent).toContain("three");
		expect(container.querySelector(".omp-execution-group-body")).not.toBeNull();
		await toggleWork();
		expect(container.querySelector(".omp-work-stage-shell[data-open=true]")).toBeNull();
		expect(container.querySelector(".omp-live-step[data-compact]")).not.toBeNull();
	});

	it("uses singular English for a one-step running group", async () => {
		useToolsStore.setState(toolEntriesState([["one", toolEntry("running")]]));
		await mount(["one"], true);
		await act(async () => {
			root.render(
				<I18nProvider>
					<ExecutionGroup expanded={false} onExpandedChange={() => {}} stepCount={1} toolCallIds={["one"]} live>
						<div />
					</ExecutionGroup>
				</I18nProvider>,
			);
		});
		expect(container.querySelector(".omp-work-head")).toBeNull();
		const header = container.querySelector(".omp-work-steps-toggle");
		expect(header?.getAttribute("aria-controls")).toBe(container.querySelector(".omp-execution-group-body")?.id);
		expect(header?.getAttribute("aria-label")).toBe("Running 1 command. Steps: 1 running · 1 step");
	});

	it("counts the command a user stop cut short as interrupted, and an earlier failure the work went on past as a note", async () => {
		Object.assign(window, { omp: { rpc: { command: async () => ({ success: true, data: { messages: [] } }) } } });
		const failure = (command: string, endTime: number, details: Record<string, unknown> = {}): ToolEntry => ({
			...toolEntry("error", true),
			args: { command },
			result: { content: [{ type: "text", text: "failed" }], details },
			endTime,
		});
		useToolsStore.setState(
			toolEntriesState([
				["exit", failure("exit 3", 5_000, { exitCode: 3 })],
				["sleep", failure("sleep 40", 20_000)],
			]),
		);
		await mount(["exit", "sleep"]);
		await act(async () => {
			root.render(
				<I18nProvider>
					<ExecutionGroup
						expanded={false}
						onExpandedChange={() => {}}
						stepCount={2}
						stoppedAt={20_000}
						toolCallIds={["exit", "sleep"]}
					>
						<div />
					</ExecutionGroup>
				</I18nProvider>,
			);
		});
		// One run model: the head's label counts the run once; the failure the work went past is a note, the cut one a chip.
		expect(headLabel()).toMatch(/1 error along the way · 2 commands/);
		expect(container.querySelector(".omp-execution-group-summary")?.textContent).toBe("Ran 2 commands");
		expect(container.querySelector('[data-work-finding="error"]')).toBeNull();
		expect(container.querySelector('[data-work-finding="intermediate"]')?.getAttribute("title")).toBe(
			"✕ exit 3: failed",
		);
		expect(container.querySelector('[data-work-finding="stopped"]')?.textContent).toContain("1 interrupted");
		expect(container.querySelector(".omp-work-outcome")).toBeNull();
	});

	it("counts a build that ran and lost its exit status failed, and no call stock refused before running", async () => {
		const thrown = (command: string, text: string): ToolEntry => ({
			...toolEntry("error", true),
			args: { command },
			result: { content: [{ type: "text", text }], details: {} },
		});
		useToolsStore.setState(
			toolEntriesState([
				[
					"refused",
					thrown(
						"NEXT_DIST_DIR=.next-3d pnpm build 2>&1 | tail -40",
						"Service mode does not accept async or timeout; use ready.timeout for readiness.",
					),
				],
				["lost", thrown("pnpm build", "Creating an optimized build…\n\nCommand failed: missing exit status")],
			]),
		);
		await mount(["refused", "lost"]);
		expect(headLabel()).toMatch(/\b1 failed\b/);
		expect(container.querySelector('[data-state="failed"]')).not.toBeNull();
		expect(container.querySelectorAll('[data-work-finding="error"]')).toHaveLength(1);
		expect(container.querySelector('[data-work-finding="error"]')?.textContent).toContain("build failed");
	});

	it("counts a file written and then edited in one group as one edited file", async () => {
		const done = (toolName: string): ToolEntry => ({
			...toolEntry("error"),
			toolName,
			args: { path: "notes.txt", content: "alpha" },
			status: "done",
		});
		useToolsStore.setState(
			toolEntriesState([
				["write", done("write")],
				["edit", done("edit")],
			]),
		);
		await mount(["write", "edit"]);
		expect(headLabel()).toMatch(/\. Steps: 1 file changed \+1 −0/);
		// The head says what the run did (Orca's run header); the files are the chip's.
		expect(container.querySelector(".omp-execution-group-summary")?.textContent).toBe("Edited 2 files");
		expect(container.querySelector('[data-work-finding="changes"]')?.textContent).toContain("1");
	});

	it("mounts a finished timeline only while expanded", async () => {
		await mount();
		expect(container.querySelector(".omp-execution-group-summary")?.textContent).toBe("2 steps");
		const timeline = () => container.querySelector('[data-testid="details"]');
		expect(timeline()).toBeNull();
		const header = container.querySelector(".omp-execution-group-header");
		expect(header?.getAttribute("aria-expanded")).toBe("false");
		await toggleWork();
		expect(header?.getAttribute("aria-expanded")).toBe("true");
		expect(timeline()).not.toBeNull();
		await toggleWork();
		expect(header?.getAttribute("aria-expanded")).toBe("false");
		expect(timeline()).toBeNull();
	});

	it("keeps failed work compact while preserving its error summary and details", async () => {
		useToolsStore.setState(toolEntriesState([["tool-1", toolEntry("error", true)]]));
		await mount(["tool-1"]);

		expect(headLabel()).toContain("1 failed · 1 command");
		expect(container.querySelector(".omp-execution-group-header")?.getAttribute("aria-expanded")).toBe("false");

		await toggleWork();
		expect(container.querySelector(".omp-execution-group-header")?.getAttribute("aria-expanded")).toBe("true");
	});

	it("includes failed completion events in the existing group status", async () => {
		await mount([], false, undefined, 1);
		expect(headLabel()).toContain("1 failed · 2 steps");
		expect(container.querySelector('[data-state="failed"]')).not.toBeNull();
	});

	it("never overrides the user's disclosure while execution activity changes", async () => {
		useToolsStore.setState(toolEntriesState([["tool-1", toolEntry("running")]]));
		await mount(["tool-1"]);
		expect(container.querySelector(".omp-execution-group-header")?.getAttribute("aria-expanded")).toBe("false");

		await toggleWork();
		expect(container.querySelector(".omp-execution-group-header")?.getAttribute("aria-expanded")).toBe("true");

		await act(async () => {
			useToolsStore.setState(toolEntriesState([["tool-1", toolEntry("error", true)]]));
		});

		expect(headLabel()).toContain("1 failed · 1 command");
		expect(container.querySelector(".omp-execution-group-header")?.getAttribute("aria-expanded")).toBe("true");

		await act(async () => {
			(container.querySelector(".omp-execution-group-header") as unknown as { click: () => void }).click();
			useToolsStore.setState(toolEntriesState([["tool-1", toolEntry("running")]]));
		});
		expect(container.querySelector(".omp-execution-group-header")?.getAttribute("aria-expanded")).toBe("false");
	});

	it("shows no clock for a step that has not run a full second yet, then whole seconds", async () => {
		// Frozen clock: the assertions must not depend on how long the runner takes.
		const clock = vi.spyOn(Date, "now").mockReturnValue(1_000_000);
		try {
			const running = (startTime: number) =>
				toolEntriesState([["fresh", { ...toolEntry("running"), args: { command: "sleep 60" }, startTime }]]);
			useToolsStore.setState(running(1_000_000 - 300));
			await mount(["fresh"], true);
			await toggleWork();
			expect(container.querySelector(".omp-work-clock")).toBeNull();
			expect(container.textContent).not.toMatch(/\dms\b/);
			await act(async () => useToolsStore.setState(running(1_000_000 - 3_400)));
			await flushFrame();
			expect(container.querySelector(".omp-work-clock")?.textContent).toBe("3s");
		} finally {
			clock.mockRestore();
		}
	});

	it("lists calls running at the same time, one row each, and opens the one picked", async () => {
		useToolsStore.setState(
			toolEntriesState([
				["lint", { ...toolEntry("running"), args: { command: "bun lint" }, startTime: 1 }],
				["test", { ...toolEntry("running"), args: { command: "bun test" }, startTime: 2 }],
			]),
		);
		await mount(["lint", "test"], true);
		await toggleWork();
		const rows = [...container.querySelectorAll(".omp-work-parallel-row")];
		expect(rows.map(row => row.textContent)).toEqual([
			expect.stringContaining("bun lint"),
			expect.stringContaining("bun test"),
		]);
		expect(container.querySelector(".omp-work-parallel")?.getAttribute("aria-label")).toContain("2 running at once");
		// The newest call is the one on screen until another is picked.
		expect(rows[1]?.getAttribute("aria-current")).toBe("true");
		await act(async () => (rows[0] as unknown as { click(): void }).click());
		expect(container.querySelector(".omp-live-step-scroll")?.textContent).toContain("bun lint");
	});

	it("keeps the step that just finished on screen while the model thinks about the next one", async () => {
		useToolsStore.setState(
			toolEntriesState([["done", { ...toolEntry("running"), args: { command: "bun check" }, status: "done" }]]),
		);
		await mount(["done"], true);
		await act(async () => {
			root.render(
				<I18nProvider>
					<ExecutionGroup
						expanded
						onExpandedChange={() => {}}
						stepCount={2}
						toolCallIds={["done"]}
						live
						thinkingLive
					>
						<div />
					</ExecutionGroup>
				</I18nProvider>,
			);
		});
		expect(container.querySelector(".omp-work-head")).toBeNull();
		expect(container.querySelector('[data-working-arc="turn"]')).not.toBeNull();
		const surface = container.querySelector(".omp-live-step-scroll");
		expect(surface?.getAttribute("data-settled")).toBe("true");
		expect(surface?.textContent).toContain("bun check");
		expect(container.querySelector(".omp-live-work-heading")?.textContent).toContain("Just finished");
	});

	it("keeps the group status on the disclosure while running child steps remain visible", async () => {
		useToolsStore.setState(
			toolEntriesState([
				["tool-1", toolEntry("running")],
				["tool-2", toolEntry("running")],
			]),
		);
		await mount(
			["tool-1", "tool-2"],
			true,
			<>
				<ToolCard toolCallId="tool-1" toolName="edit" args={{}} runningIndicator="dot" />
				<ToolCard toolCallId="tool-2" toolName="bash" args={{ command: "bun check" }} runningIndicator="dot" />
			</>,
		);
		await toggleWork();
		await act(async () => {
			for (const button of container.querySelectorAll(".omp-tool-header")) {
				(button as unknown as { click: () => void }).click();
			}
		});

		// Each parallel tool keeps its own status when the list is open.
		expect(container.querySelectorAll(".animate-spin")).toHaveLength(0);
		expect(container.querySelector(".omp-work-head")).toBeNull();
		expect(container.querySelectorAll('.omp-tool-status-icon[data-step-state="running"]')).toHaveLength(2);
		expect(container.querySelector(".omp-execution-group-header")?.getAttribute("aria-label")).toContain("2 running");
	});

	it("summarizes finished work by what it did, with the elapsed time", async () => {
		const done = (toolName: string, args: Record<string, unknown>, startTime: number, endTime: number) => ({
			...toolEntry("running"),
			toolName,
			args,
			status: "done" as const,
			startTime,
			endTime,
		});
		useToolsStore.setState(
			toolEntriesState([
				["read-1", done("read", { path: "src/a.ts" }, 1_000, 2_000)],
				["read-2", done("read", { path: "src/b.ts" }, 2_000, 3_000)],
				["edit-1", done("edit", { path: "src/a.ts" }, 3_000, 5_000)],
				["bash-1", done("bash", { command: "bun test" }, 5_000, 17_000)],
			]),
		);
		await mount(["read-1", "read-2", "edit-1", "bash-1"]);

		// The same run model as the outcome: what changed and what ran, not one count per tool kind.
		expect(headLabel()).toBe(
			"Read 2 files, edited 1 file, and ran 1 command. Steps: 1 file changed · 1 command · 16s",
		);
		// The head draws Orca's turn status and run header; the file count is a chip's, the command count only the label's.
		expect(container.querySelector(".omp-execution-group-summary")?.textContent).toBe(
			"Read 2 files, edited 1 file, and ran 1 command",
		);
		expect(container.querySelector(".omp-work-narrative")?.textContent).toBe("Worked for 16s");
		expect(container.querySelector('[data-state="complete"]')).not.toBeNull();
	});

	it("switches surfaces, appends streamed bash output, and collapses after completion", async () => {
		useToolsStore.setState(
			toolEntriesState([
				["read-1", { ...toolEntry("running"), toolName: "read", args: { path: "src/a.ts" }, status: "done" }],
			]),
		);
		await mount(["read-1", "bash-1"], true);
		await toggleWork();
		const panel = container.querySelector(".omp-live-step");
		expect(panel?.getAttribute("aria-hidden")).toBeNull();
		expect(panel?.getAttribute("data-surface")).toBe("read");
		expect(panel?.textContent).toContain("a.ts");
		await act(async () => {
			useToolsStore.setState({
				...toolEntriesState([
					["read-1", { ...toolEntry("running"), toolName: "read", args: { path: "src/a.ts" }, status: "done" }],
					["bash-1", { ...toolEntry("running"), args: { command: "bun run check" }, startTime: 5 }],
				]),
				partialResults: new Map([["bash-1", { content: [{ type: "text", text: "step one\nstep two\n" }] }]]),
			});
		});
		await flushFrame();
		expect(panel?.getAttribute("data-surface")).toBe("bash");
		const terminalLines = () =>
			[...(panel?.querySelectorAll(".omp-bash-terminal .omp-bash-line") ?? [])].map(line => line.textContent);
		expect(terminalLines()).toEqual(["step one", "step two"]);
		await act(async () => {
			useToolsStore.setState({
				partialResults: new Map([
					["bash-1", { content: [{ type: "text", text: "step one\nstep two\nstep three\n" }] }],
				]),
			});
		});
		await flushFrame();
		expect(terminalLines()).toEqual(["step one", "step two", "step three"]);
		expect(panel?.querySelector(".omp-live-step-scroll")?.textContent).not.toContain("a.ts");
		await act(async () => {
			root.render(
				<I18nProvider>
					<StatefulExecutionGroup failureCount={0} live={false} toolCallIds={["read-1", "bash-1"]}>
						<div />
					</StatefulExecutionGroup>
				</I18nProvider>,
			);
			useToolsStore.setState(
				toolEntriesState([
					["read-1", { ...toolEntry("running"), toolName: "read", status: "done" }],
					["bash-1", { ...toolEntry("running"), status: "done", endTime: 9 }],
				]),
			);
		});
		expect(container.querySelector(".omp-live-step")?.getAttribute("data-outcome")).toBe("true");
		expect(container.querySelector(".omp-work-stage-shell")?.getAttribute("data-open")).toBe("false");
	});

	it("keeps one wait status for consecutive identical waits, with no strip of steps", async () => {
		useToolsStore.setState(
			toolEntriesState([
				[
					"wait-1",
					{ ...toolEntry("running"), toolName: "wait", args: { i: "background activity" }, status: "done" },
				],
				["wait-2", { ...toolEntry("running"), toolName: "wait", args: { i: "background activity" }, startTime: 5 }],
			]),
		);
		await mount(["wait-1", "wait-2"], true);
		// A calm wait has no output of its own: no empty surface is drawn.
		expect(container.querySelector(".omp-work-surface")).toBeNull();
		expect(container.querySelector(".omp-live-work-strip, [data-step-id]")).toBeNull();
		expect(container.querySelector(".omp-work-sub")?.textContent).toContain("Waiting for background activity");
	});

	it("shows an editor and screenshot surfaces using the shared renderers", async () => {
		useToolsStore.setState(
			toolEntriesState([
				[
					"write",
					{
						...toolEntry("running"),
						toolName: "write",
						args: { path: "src/new.ts", content: "export const live = true;" },
					},
				],
			]),
		);
		await mount(["write", "browser", "computer"], true);
		await toggleWork();
		expect(container.querySelector(".omp-live-step")?.getAttribute("data-surface")).toBe("write");
		expect(container.querySelector(".omp-live-step-scroll")?.textContent).toContain("export const live = true;");
		for (const name of ["browser", "computer"]) {
			await act(async () => {
				useToolsStore.setState(
					toolEntriesState([
						[
							name,
							{
								...toolEntry("running"),
								toolName: name,
								args: { action: "screenshot", url: "https://example.com" },
								status: "done",
								result: { content: [{ type: "image", data: "cG5n", mimeType: "image/png" }] },
							},
						],
					]),
				);
			});
			await flushFrame();
			expect(container.querySelector(".omp-live-step")?.getAttribute("data-surface")).toBe(name);
			expect(container.querySelector(".omp-live-step img")?.getAttribute("src")).toBe("data:image/png;base64,cG5n");
		}
	});

	it("gives agent-desktop's screenshot the same live surface as the built-in computer use", async () => {
		const name = "mcp__agent_desktop_desktop_screenshot";
		useToolsStore.setState(
			toolEntriesState([
				[
					name,
					{
						...toolEntry("running"),
						toolName: name,
						args: { app: "Notes" },
						status: "done",
						result: {
							content: [
								{ type: "text", text: '{"ok":true,"command":"screenshot","data":{"app":"Notes"}}' },
								{ type: "image", data: "cG5n", mimeType: "image/png" },
							],
						},
					},
				],
			]),
		);
		await mount([name], true);
		await toggleWork();
		await flushFrame();
		expect(container.querySelector(".omp-live-step")?.getAttribute("data-surface")).toBe("computer");
		await vi.waitFor(() =>
			expect(container.querySelector(".omp-live-step img")?.getAttribute("src")).toBe("data:image/png;base64,cG5n"),
		);
	});

	it("shows the latest lines of a long live write and streams search results", async () => {
		const lines = Array.from({ length: 700 }, (_, index) => `line ${index}`);
		useToolsStore.setState(
			toolEntriesState([
				[
					"write",
					{ ...toolEntry("running"), toolName: "write", args: { path: "long.txt", content: lines.join("\n") } },
				],
			]),
		);
		await mount(["write", "search"], true);
		await toggleWork();
		expect(container.querySelector(".omp-live-step-scroll")?.textContent).toContain("line 699");
		await act(async () => {
			useToolsStore.setState({
				...toolEntriesState([
					[
						"search",
						{ ...toolEntry("running"), toolName: "web_search", args: { query: "keyboard accessibility" } },
					],
				]),
				partialResults: new Map([["search", { content: [{ type: "text", text: "Live search result" }] }]]),
			});
		});
		await flushFrame();
		expect(container.querySelector(".omp-live-step-scroll")?.textContent).toContain("Live search result");
	});

	it("shows each detached task agent's activity on its lane and counts the group by its agents", async () => {
		useToolsStore.setState(
			toolEntriesState([
				[
					"task",
					// Stock returns a detached task call at once; only its agents keep running.
					{
						...toolEntry("running"),
						toolName: "task",
						args: { tasks: [{ name: "Scout", task: "Find code" }] },
						status: "done",
					},
				],
			]),
		);
		useSubagentsStore.getState().setSnapshots([
			{
				id: "Scout",
				index: 0,
				agent: "scout",
				agentSource: "project",
				status: "running",
				lastUpdate: 1,
				parentToolCallId: "task",
				progress: {
					id: "Scout",
					index: 0,
					agent: "scout",
					agentSource: "project",
					task: "Find code",
					status: "running",
					lastIntent: "Reading source files",
					recentTools: [],
					recentOutput: [],
					toolCount: 1,
					requests: 1,
					tokens: 10,
					cost: 0,
					durationMs: 100,
				},
			},
		]);
		await mount(["task"], true);
		// The agent's lane carries its activity; the task tool's own list would only repeat it.
		expect(container.querySelector(".omp-work-card-button")?.textContent).toContain("Scout");
		expect(container.querySelector(".omp-work-card-button")?.textContent).toContain("Reading source files");
		expect(container.querySelector("[data-agent-work]")).toBeNull();
		expect(container.querySelector(".omp-execution-group-header")?.getAttribute("aria-label")).toBe(
			"Running 1 agent. Steps: 1 agent working",
		);
	});

	it("reports a cancelled task with an agent as interrupted, never as completed work", async () => {
		// A finished agent's transcript is fetched once for the outcome; an empty one is enough here.
		Object.assign(window, { omp: { rpc: { command: async () => ({ success: true, data: { messages: [] } }) } } });
		useToolsStore.setState(
			toolEntriesState([
				[
					"task",
					{
						...toolEntry("running"),
						toolName: "task",
						args: { tasks: [{ name: "Scout", task: "Find code" }] },
						status: "aborted",
						isError: true,
						endTime: 20,
					},
				],
			]),
		);
		useSubagentsStore.getState().setSnapshots([
			{
				id: "Scout",
				index: 0,
				agent: "scout",
				agentSource: "project",
				status: "cancelled",
				lastUpdate: 1,
				parentToolCallId: "task",
			},
		]);
		await mount(["task"]);
		const work = container.querySelector(".omp-live-step");
		expect(work?.getAttribute("data-state")).toBe("stopped");
		expect(work?.querySelector(".omp-work-narrative")?.textContent).toBe("Work interrupted");
		// One name for a user stop: "Interrupted", never stock's "cancelled".
		expect(work?.querySelector(".omp-work-head [role='img']")?.getAttribute("aria-label")).toBe("Interrupted");
		expect(headLabel()).toMatch(/^Ran 1 agent\. Steps: 1 interrupted · /);
		expect(container.querySelector(".omp-execution-group-summary")?.textContent).toBe("Ran 1 agent");
		expect(container.textContent).not.toContain("Work complete");
	});

	it.each([
		// The card's head is Orca's turn status; the agent's own lane keeps how that agent ended.
		["failed", "1 failed · ", "Failed after 0s", "failed", "Work failed"],
		["cancelled", "1 interrupted · ", "Interrupted after 0s", "Interrupted", "Work interrupted"],
	])(
		"ends a detached task by its agent's own %s end, never with a success check",
		async (status, summary, head, label, lane) => {
			Object.assign(window, { omp: { rpc: { command: async () => ({ success: true, data: { messages: [] } }) } } });
			useToolsStore.setState(
				toolEntriesState([
					[
						"task",
						// Stock returned the detached call successfully before the agent ended.
						{ ...toolEntry("running"), toolName: "task", args: {}, status: "done", endTime: 20 },
					],
				]),
			);
			useSubagentsStore.getState().setSnapshots([
				{
					id: "Scout",
					index: 0,
					agent: "scout",
					agentSource: "project",
					status,
					lastUpdate: 1,
					parentToolCallId: "task",
				},
			]);
			await mount(["task"]);
			expect(headLabel()).toContain(`. Steps: ${summary}`);
			expect(container.querySelector(".omp-live-step .omp-work-narrative")?.textContent).toBe(head);
			expect(container.querySelector(".omp-work-head [role='img']")?.getAttribute("aria-label")).toBe(label);
			expect(container.querySelector(".omp-work-card-button")?.textContent).toContain(lane);
		},
	);
});

describe("resolveWorkGroup", () => {
	const base = { live: false, runningTools: 0, failedTools: 0, reportedFailures: 0, interruptedTools: 0, agents: [] };
	it("counts a failure its parent call already reported once", () => {
		expect(
			resolveWorkGroup({ ...base, failedTools: 1, agents: [{ status: "failed", parent: "failed" }] }),
		).toMatchObject({ state: "failed", failed: 1 });
	});
	it("counts an interruption its parent call already reported once, and failure over interruption", () => {
		expect(
			resolveWorkGroup({ ...base, interruptedTools: 1, agents: [{ status: "cancelled", parent: "interrupted" }] }),
		).toMatchObject({ state: "interrupted", interrupted: 1 });
		expect(
			resolveWorkGroup({
				...base,
				agents: [
					{ status: "cancelled", parent: "done" },
					{ status: "failed", parent: "done" },
				],
			}),
		).toMatchObject({ state: "failed", failed: 1, interrupted: 1 });
	});
	it("stays running while any agent runs, and settles complete when all completed", () => {
		expect(resolveWorkGroup({ ...base, agents: [{ status: "pending", parent: "done" }] })).toMatchObject({
			state: "running",
			runningAgents: 1,
		});
		expect(resolveWorkGroup({ ...base, agents: [{ status: "completed", parent: "done" }] }).state).toBe("complete");
	});
	it("leaves an agent's failed end to its lane on a card the work went on past", () => {
		const agents = [{ status: "failed", parent: "done" as const }];
		expect(resolveWorkGroup({ ...base, agents }).state).toBe("failed");
		expect(resolveWorkGroup({ ...base, agents, agentFailures: false })).toMatchObject({
			state: "complete",
			failed: 0,
		});
	});
});
