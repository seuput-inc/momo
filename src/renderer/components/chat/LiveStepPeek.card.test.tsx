import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useMessagesStore } from "../../stores/messages";
import { useSettingsStore } from "../../stores/settings";
import { type SubagentNode, useSubagentsStore } from "../../stores/subagents";
import { type ToolEntry, toolEntriesState, useToolsStore } from "../../stores/tools";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
let sequence = 0;
const frames = new Map<number, FrameRequestCallback>();
Object.assign(window, {
	requestAnimationFrame: (callback: FrameRequestCallback) => {
		const id = ++sequence;
		frames.set(id, callback);
		return id;
	},
	cancelAnimationFrame: (id: number) => frames.delete(id),
	omp: { rpc: { command: async () => ({ success: true, data: { messages: [] } }) } },
	matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
});
// React DOM must initialize only after the linkedom browser globals exist.
const { createRoot } = await import("react-dom/client");
const { createStageCall, LiveStepPeek, StageCallContext } = await import("./LiveStepPeek");
const { ExecutionGroup } = await import("./ExecutionGroup");
const { ProcessGroup, STREAMING_WORK_ROW } = await import("./ChatStream");
let root: Root;
let container: HTMLElement;

const call = (toolName: string, args: Record<string, unknown>, patch: Partial<ToolEntry> = {}): ToolEntry => ({
	toolName,
	args,
	streamingArgs: "",
	result: undefined,
	isError: false,
	status: "running",
	startTime: 1,
	endTime: null,
	...patch,
});
const agent = (id: string, index: number, parentToolCallId: string): SubagentNode => ({
	id,
	index,
	lastUpdate: 1,
	status: "running",
	agent: "scout",
	parentToolCallId,
});
async function flush() {
	const pending = [...frames.values()];
	frames.clear();
	await act(async () => {
		for (const callback of pending) callback(0);
		vi.advanceTimersToNextFrame();
	});
}
async function show(node: ReactNode) {
	await act(async () => root.render(<I18nProvider>{node}</I18nProvider>));
	await flush();
}
async function tools(entries: Array<readonly [string, ToolEntry]>) {
	await act(async () => useToolsStore.setState(toolEntriesState(entries)));
	await flush();
}
const narrative = () => container.querySelector(".omp-work-head [data-incoming] .omp-work-narrative")?.textContent;
const sub = () => container.querySelector(".omp-work-sub")?.textContent;

beforeEach(() => {
	vi.useFakeTimers();
	vi.setSystemTime(10_000);
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
});
afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	useToolsStore.getState().reset();
	useMessagesStore.getState().reset();
	useSubagentsStore.getState().reset();
	frames.clear();
	vi.useRealTimers();
});

describe("head sub line", () => {
	it("never repeats the agents the narrative already names", async () => {
		await tools([["task", call("task", { tasks: [{ name: "Scout" }, { name: "Review" }] })]]);
		await act(async () =>
			useSubagentsStore.getState().setSnapshots([agent("Scout", 0, "task"), agent("Review", 1, "task")]),
		);
		await show(<LiveStepPeek thinkingLive={false} toolCallIds={["task"]} />);
		expect(narrative()).toBe("Running Scout, Review");
		// Seen as "Running Scout, Review" over "Waiting for Scout, Review".
		expect(sub()).toBe("2 agents working");
	});

	it("never repeats a wait's own intent naming the agent", async () => {
		await tools([
			["task", call("task", { tasks: [{ name: "Sleeper" }] }, { status: "done", endTime: 2 })],
			["wait", call("wait", { i: "Waiting for Sleeper" }, { startTime: 3 })],
		]);
		await act(async () => useSubagentsStore.getState().setSnapshots([agent("Sleeper", 0, "task")]));
		await show(<LiveStepPeek thinkingLive={false} toolCallIds={["task", "wait"]} />);
		expect(narrative()).toBe("Waiting for Sleeper");
		expect(sub()).toBe("1 agent working");
	});

	it("still names the agents a wait does not", async () => {
		await tools([
			["task", call("task", { tasks: [{ name: "Alpha" }, { name: "Beta" }] }, { status: "done", endTime: 2 })],
			["wait", call("wait", { i: "Waiting for counters" }, { startTime: 3 })],
		]);
		await act(async () =>
			useSubagentsStore.getState().setSnapshots([agent("Alpha", 0, "task"), agent("Beta", 1, "task")]),
		);
		await show(<LiveStepPeek thinkingLive={false} toolCallIds={["task", "wait"]} />);
		expect(sub()).toBe("Waiting for Alpha, Beta");
	});

	it("names an untitled code cell's language, not its wire token", async () => {
		await tools([["eval", call("eval", { code: "1 + 1", language: "js" })]]);
		await show(<LiveStepPeek thinkingLive={false} toolCallIds={["eval"]} />);
		expect(narrative()).toBe("Run JavaScript");
		// The stage heading calls the step by the head's own words; the card draws no strip of icon chips.
		const heading = () => container.querySelector(".omp-live-work-heading > span.shrink-0")?.textContent;
		expect(heading()).toBe("Run JavaScript");
		expect(container.querySelector(".omp-live-work-chip[data-step-id]")).toBeNull();
		// Its sub line never repeats the language or title the narrative already states.
		expect(sub()).not.toContain("js");
		await tools([["eval", call("eval", { code: "1 + 1", language: "py", title: "Count rows" })]]);
		expect(narrative()).toBe("Count rows");
		expect(heading()).toBe("Run Python");
		expect(sub()).not.toContain("Count rows");
	});
});

describe("silent command", () => {
	it("keeps the compact stall warning visible alongside parallel activity", async () => {
		await tools([
			["first", call("bash", { command: "bun test" }, { startTime: 7_000 })],
			["second", call("bash", { command: "bun run build" }, { startTime: 8_000 })],
		]);
		await show(<LiveStepPeek compact thinkingLive={false} toolCallIds={["first", "second"]} />);
		expect(sub()).toContain("2 running at once");
		await act(async () => vi.advanceTimersByTime(12_000));
		expect(sub()).toContain("No output for 12s");
		expect(sub()).toContain("2 running at once");
		expect(container.querySelector(".omp-work-stage")).toBeNull();
	});

	const silent = () => container.querySelector(".omp-work-stage .omp-work-silent");
	it("rests its command line and clock at the stage centre until it prints, never an empty terminal", async () => {
		await tools([["sleep", call("bash", { command: "sleep 60" }, { startTime: 8_000 })]]);
		await show(<LiveStepPeek thinkingLive={false} toolCallIds={["sleep"]} />);
		expect(silent()?.querySelector(".omp-bash-prompt")?.textContent).toContain("sleep 60");
		expect(silent()?.querySelector(".omp-bash-terminal")?.children).toHaveLength(1);
		// One clock for the step, beside its command line, not again on the heading.
		expect(silent()?.querySelector(".omp-work-clock")?.textContent).toBe("2s");
		expect(container.querySelector(".omp-live-work-heading .omp-work-clock")).toBeNull();
		await act(async () => vi.advanceTimersByTime(12_000));
		expect(silent()?.querySelector(".omp-work-clock")?.textContent).toBe("No output for 12s");
		// The first output ends the silent state: the terminal fills the stage again.
		await act(async () =>
			useToolsStore.setState({
				...toolEntriesState([["sleep", call("bash", { command: "sleep 60" }, { startTime: 8_000 })]]),
				partialResults: new Map([["sleep", { content: [{ type: "text", text: "tick" }] }]]),
			}),
		);
		await flush();
		expect(silent()).toBeNull();
		expect(container.querySelector(".omp-live-work-heading .omp-work-clock")?.textContent).toBe("14s");
	});

	it("states a finished silent command by its exit, never stock's (no output) stand-in", async () => {
		const result = {
			content: [{ type: "text", text: "(no output)\n\nCommand exited with code 3" }],
			details: { exitCode: 3, wallTimeMs: 16 },
		};
		await tools([
			["exit", call("bash", { command: "exit 3" }, { status: "error", isError: true, endTime: 2, result })],
		]);
		await show(<LiveStepPeek thinkingLive={false} toolCallIds={["exit"]} />);
		expect(silent()?.textContent).toContain("exit 3");
		expect(silent()?.querySelector(".omp-bash-badge")?.textContent).toBe("exit 3");
		expect(container.querySelector(".omp-work-stage")?.textContent).not.toContain("(no output)");
		expect(silent()?.querySelector(".omp-work-clock")).toBeNull();
	});
});

describe("stop between steps", () => {
	it("reads as interrupted when the user stopped the run while no call was running", async () => {
		// Seen in a real run: stock backgrounded the command, it returned OK, and the user stopped
		// the model's next request. Stock's empty aborted reply is the stop; nothing was cut mid-call.
		await tools([["bash", call("bash", { command: "sleep 40" }, { status: "done", endTime: 5_000 })]]);
		await show(
			<ExecutionGroup
				expanded={false}
				onExpandedChange={() => {}}
				stepCount={1}
				toolCallIds={["bash"]}
				stoppedAt={9_000}
			>
				<div />
			</ExecutionGroup>,
		);
		expect(container.querySelector(".omp-execution-group")?.getAttribute("data-state")).toBe("interrupted");
		expect(container.querySelector(".omp-work-head [role='img']")?.getAttribute("data-state")).toBe("stopped");
		expect(narrative()).toBe("Interrupted after 4s");
	});
});

describe("streaming row to history row", () => {
	const props = { expanded: false, live: true, onExpandedChange: () => {}, rowKey: "message-live" };
	async function startThinking() {
		const reply: AgentMessage = { role: "assistant", content: [], timestamp: Date.now() };
		useMessagesStore.setState({ streamingMessage: reply, streamingThinking: "Planning." });
		await show(<ProcessGroup {...props} row={STREAMING_WORK_ROW} streaming />);
		return reply;
	}

	it("keeps the open reasoning control mounted when a reply starts without a tool", async () => {
		await startThinking();
		const thought = container.querySelector<HTMLButtonElement>(".omp-thinking-header");
		if (!thought) throw new Error("Missing reasoning control");
		thought.focus();
		await act(async () => thought.click());
		expect(thought.getAttribute("aria-expanded")).toBe("true");

		await act(async () => useMessagesStore.setState({ streamingText: "Here is the answer." }));
		await flush();
		expect(container.querySelector(".omp-streaming")?.textContent).toContain("Here is the answer.");
		expect(container.querySelector(".omp-work-head, .omp-execution-group-header")).toBeNull();
		// Recreating even an open disclosure would drop keyboard focus.
		expect(container.querySelector(".omp-thinking-header")).toBe(thought);
		expect(thought.getAttribute("aria-expanded")).toBe("true");
		expect(container.querySelector(".omp-thinking-body")?.textContent).toContain("Planning.");
	});

	it("removes the pulse without leaving an empty frame when reasoning is hidden", async () => {
		useSettingsStore.setState({ hideThinkingBlock: true });
		try {
			await startThinking();
			expect(container.querySelector(".omp-thinking-block--pulse")).not.toBeNull();
			await act(async () => useMessagesStore.setState({ streamingText: "Here is the answer." }));
			expect(container.querySelector(".omp-streaming")?.textContent).toContain("Here is the answer.");
			expect(container.querySelector(".omp-execution-group")).toBeNull();
		} finally {
			useSettingsStore.setState({ hideThinkingBlock: false });
		}
	});

	it("keeps one card element when the in-flight reply finalizes into its work row", async () => {
		const reply = await startThinking();
		const card = container.querySelector(".omp-live-step");
		expect(card).not.toBeNull();
		expect(container.querySelector(".omp-work-head, .omp-execution-group-header")).toBeNull();
		expect(container.querySelectorAll(".omp-thinking-state")).toHaveLength(1);
		expect(container.querySelector(".omp-thinking-header")?.textContent).toContain("Thinking");
		// message_end, in one commit: the reply leaves the stream and its call lands in the row
		// the transcript renders at the same key.
		const args = { command: "ls", intent: "Listing files" };
		await tools([["first", call("bash", args)]]);
		const finalized: AgentMessage = {
			...reply,
			content: [{ type: "toolCall", id: "first", name: "bash", arguments: args }],
		};
		const row = { ...STREAMING_WORK_ROW, messages: [finalized], stepCount: 1, toolCallIds: ["first"] };
		await act(async () => {
			useMessagesStore.setState({ streamingMessage: null, streamingThinking: "" });
			root.render(
				<I18nProvider>
					<ProcessGroup {...props} row={{ ...row, toolNames: ["bash"] }} />
				</I18nProvider>,
			);
		});
		await flush();
		expect(container.querySelector(".omp-live-step")).toBe(card);
		expect(container.querySelector(".omp-work-head, .omp-execution-group-header, .omp-thinking-state")).toBeNull();
		expect(container.querySelector(".omp-tool-header")?.textContent).toContain("Listing files");
	});
});

describe("live work summary", () => {
	it("hides the work clock and disclosure even before the first tool", async () => {
		const streaming: AgentMessage = { role: "assistant", content: [], timestamp: 4_000 };
		await act(async () => useMessagesStore.setState({ streamingMessage: streaming, streamingThinking: "Planning." }));
		await show(
			<ExecutionGroup expanded={false} live onExpandedChange={() => {}} stepCount={0} thinkingLive toolCallIds={[]}>
				<div />
			</ExecutionGroup>,
		);
		expect(container.querySelector(".omp-work-head, .omp-work-head-clock, .omp-execution-group-header")).toBeNull();
	});
});

describe("screen reader outcome", () => {
	const status = () => container.querySelector(".omp-live-step > [role='status']")?.textContent;
	it("announces how a watched run ended, in the head's own words", async () => {
		await tools([["one", call("bash", { command: "ls" })]]);
		await show(<LiveStepPeek thinkingLive={false} toolCallIds={["one"]} state="running" />);
		expect(status()).toBe("");
		await tools([["one", call("bash", { command: "ls" }, { status: "done", endTime: 2 })]]);
		await show(<LiveStepPeek thinkingLive={false} toolCallIds={["one"]} state="interrupted" />);
		expect(status()).toBe(narrative());
		expect(status()).toBeTruthy();
	});
	it("stays silent for a card that mounts finished", async () => {
		await tools([["one", call("bash", { command: "ls" }, { status: "done", endTime: 2 })]]);
		await show(<LiveStepPeek thinkingLive={false} toolCallIds={["one"]} state="complete" />);
		expect(status()).toBe("");
	});
});

describe("the live card with a saved expanded state", () => {
	const said = (id: string, command: string, intent?: string): AgentMessage[] => [
		{
			role: "assistant",
			content: [{ type: "toolCall", id, name: "bash", arguments: { command }, ...(intent ? { intent } : {}) }],
			timestamp: 1,
		},
		{ role: "toolResult", toolCallId: id, toolName: "bash", content: [], isError: false, timestamp: 2 },
	];
	const live = (messages: AgentMessage[], ids: string[]) => (
		<ProcessGroup
			expanded
			live
			onExpandedChange={() => {}}
			row={{
				...STREAMING_WORK_ROW,
				messages,
				stepCount: ids.length,
				toolCallIds: ids,
				toolNames: ids.map(() => "bash"),
			}}
			rowKey="live"
		/>
	);
	const listed = () =>
		[...container.querySelectorAll(".omp-process-group [data-tool-call-id]")].map(card =>
			card.getAttribute("data-tool-call-id"),
		);

	it("lists the running call once even with a saved expanded state", async () => {
		await tools([
			["ls", call("bash", { command: "ls" }, { status: "done", endTime: 2 })],
			["run", call("bash", { command: "sleep 60" }, { startTime: 3 })],
		]);
		await show(live([...said("ls", "ls"), said("run", "sleep 60")[0]!], ["ls", "run"]));
		expect(listed()).toEqual(["ls", "run"]);
		expect(container.querySelector(".omp-work-stage, .omp-execution-group-header")).toBeNull();
		expect(container.querySelector('[data-tool-call-id="run"] [data-step-state="running"]')).not.toBeNull();
	});

	it("keeps the running call listed while it is the only step, so the opened list is never empty", async () => {
		await tools([["run", call("bash", { command: "sleep 60" })]]);
		await show(live([said("run", "sleep 60")[0]!], ["run"]));
		expect(container.querySelector(".omp-work-stage, .omp-execution-group-header")).toBeNull();
		expect(container.querySelector('[data-tool-call-id="run"] [data-step-state="running"]')).not.toBeNull();
		expect(listed()).toEqual(["run"]);
	});

	it("uses a detached agent lane for progress after its task finishes", async () => {
		const args = { tasks: [{ name: "Scout" }] };
		await tools([["task", call("task", args, { status: "done", endTime: 2 })]]);
		useSubagentsStore.getState().setSnapshots([agent("Scout", 0, "task")]);
		const row = {
			...STREAMING_WORK_ROW,
			messages: [
				{
					role: "assistant",
					timestamp: 1,
					content: [{ type: "toolCall", id: "task", name: "task", arguments: args }],
				},
				{ role: "toolResult", timestamp: 2, toolCallId: "task", toolName: "task", content: [], isError: false },
			] satisfies AgentMessage[],
			stepCount: 1,
			toolCallIds: ["task"],
			toolNames: ["task"],
		};
		await show(<ProcessGroup expanded={false} onExpandedChange={() => {}} row={row} rowKey="detached" />);
		expect(container.querySelector('.omp-execution-group[data-state="running"]')).not.toBeNull();
		expect(container.querySelector('.omp-work-card-button [data-state="running"]')).not.toBeNull();
		expect(container.querySelector('[data-tool-call-id="task"] [data-step-state="done"]')).not.toBeNull();
		expect(container.querySelectorAll(".omp-thinking-state")).toHaveLength(0);
		await act(async () =>
			useSubagentsStore.getState().setSnapshots([{ ...agent("Scout", 0, "task"), status: "completed" }]),
		);
		await flush();
		expect(
			container.querySelector('.omp-execution-group[data-state="complete"] .omp-execution-group-header'),
		).not.toBeNull();
		expect(container.querySelector(".omp-process-group")).toBeNull();
	});

	it("opens only the agent the reader picks while leaving the live row in place", async () => {
		const args = { tasks: [{ name: "Scout" }] };
		await tools([["task", call("task", args)]]);
		useSubagentsStore.getState().setSnapshots([agent("Scout", 0, "task")]);
		useSubagentsStore
			.getState()
			.surface("Scout")
			.setState(toolEntriesState([["child", call("bash", { command: "echo child" })]]));
		await show(
			live(
				[
					{
						role: "assistant",
						timestamp: 1,
						content: [{ type: "toolCall", id: "task", name: "task", arguments: args }],
					},
				],
				["task"],
			),
		);
		const lane = container.querySelector<HTMLButtonElement>(".omp-work-card-button");
		expect(lane?.querySelector('[data-state="running"]')).not.toBeNull();
		expect(container.querySelector(".omp-work-stage")).toBeNull();
		await act(async () => lane?.click());
		expect(container.querySelector(".omp-work-stage")?.textContent).toContain("echo child");
		expect(listed()).toEqual(["task"]);
		await act(async () => lane?.click());
		expect(container.querySelector('.omp-work-stage-shell[data-open="true"]')).toBeNull();
		expect(container.querySelector('[data-tool-call-id="task"] [data-step-state="running"]')).not.toBeNull();
	});

	it("announces a stall once and counts its visible warning toward the preview", async () => {
		const ids = ["a", "b", "c"];
		await tools(ids.map(id => [id, call("bash", { command: id }, id === "c" ? {} : { status: "done", endTime: 2 })]));
		await show(
			live(
				ids.flatMap(id => said(id, id)),
				ids,
			),
		);
		expect(listed()).toEqual(ids);
		const status = () => container.querySelector(".omp-live-step > [role=status]")?.textContent;
		expect(status()).toBe("");
		await act(async () => vi.advanceTimersByTime(12_000));
		expect(sub()).toContain("No output for 12s");
		expect(status()).toContain("No output for 10s");
		expect(listed()).toEqual(["a", "b", "c"]);
		expect(container.querySelector("[data-step-peek] [data-tool-call-id]")?.getAttribute("data-tool-call-id")).toBe(
			"a",
		);
		await act(async () => vi.advanceTimersByTime(1_000));
		expect(status()).toContain("No output for 10s");
		expect(container.querySelector(".omp-thinking-state")).toBeNull();
	});

	it("limits a previously expanded card to three and a half rows, reserving one for a single wait", async () => {
		const ids = ["a", "b", "c", "d", "e"];
		const done = { status: "done" as const, endTime: 2 };
		const history = ids.flatMap(id => said(id, id));
		await tools(ids.map(id => [id, call("bash", { command: id }, id === "a" ? {} : done)]));
		await show(live(history, ids));
		expect(listed()).toEqual(["c", "a", "d", "e"]);
		expect(container.querySelectorAll('[data-step-state="running"]')).toHaveLength(1);
		expect(container.querySelector(".omp-execution-group-header, .omp-thinking-state")).toBeNull();
		const last = container.querySelector('[data-tool-call-id="e"]');
		await tools(ids.map(id => [id, call("bash", { command: id }, done)]));
		await flush();
		expect(listed()).toEqual(["c", "d", "e"]);
		expect(container.querySelectorAll(".omp-thinking-state")).toHaveLength(1);
		await act(async () =>
			useMessagesStore.setState(state => ({
				turnMeter: { ...state.turnMeter, modelWaitSince: Date.now() - 120000 },
			})),
		);
		await flush();
		expect(container.querySelector(".omp-work-sub")?.textContent).toContain("Waiting for the model");
		expect(container.querySelector(".omp-thinking-state")).toBeNull();
		expect(listed()).toEqual(["c", "d", "e"]);
		expect(container.querySelector('[data-tool-call-id="e"]')).toBe(last);
		expect(container.querySelector('[role="status"]')?.textContent).toBe("");
	});

	it("adds a same-intent call after the shown row instead of regrouping it", async () => {
		const done = { status: "done" as const, endTime: 2 };
		await tools([
			["a", call("bash", { command: "a" }, done)],
			["b", call("bash", { command: "b" }, done)],
		]);
		const first = said("a", "a", "Reading the board");
		await show(live(first, ["a"]));
		const row = container.querySelector(".omp-process-group > *");
		await show(live([...first, ...said("b", "b", "Reading the board")], ["a", "b"]));
		expect(container.querySelector("[data-step-group]")).toBeNull();
		expect(container.querySelector(".omp-process-group > *")).toBe(row);
		expect(listed()).toEqual(["a", "b"]);
	});

	it("keeps the stage's call when an agent lane's own card mounts and leaves inside the stage", async () => {
		const stage = createStageCall();
		await tools([["run", call("bash", { command: "sleep 60" })]]);
		const card = (lane: boolean) => (
			<StageCallContext.Provider value={stage}>
				<LiveStepPeek thinkingLive={false} toolCallIds={["run"]} />
				{lane ? <LiveStepPeek nested thinkingLive={false} toolCallIds={["run"]} /> : null}
			</StageCallContext.Provider>
		);
		await show(card(true));
		expect(stage.getState().key).toBe("run");
		// The crossfade's leaving frame unmounts the lane's card a moment after the stage moved on.
		await show(card(false));
		expect(stage.getState().key).toBe("run");
	});
});
