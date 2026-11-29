import { parseHTML } from "linkedom";
import { act, useState } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentMessage, AgentProgress, RpcCommand } from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
import { useMessagesStore } from "../../../stores/messages";
import type { SubagentNode } from "../../../stores/subagents";
import { useSubagentsStore } from "../../../stores/subagents";
import { toolEntriesState, useToolsStore } from "../../../stores/tools";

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
const command = vi.fn(async (request: RpcCommand) => ({
	type: "response" as const,
	command: request.type,
	success: true as const,
	data: { messages: [] },
}));
Object.assign(window as unknown as Record<string, unknown>, {
	requestAnimationFrame: (callback: FrameRequestCallback) => setTimeout(() => callback(0), 0),
	cancelAnimationFrame: (id: number) => clearTimeout(id),
	omp: { rpc: { command } },
});
// Load React DOM and the component after linkedom installs the browser globals.
const { createRoot } = await import("react-dom/client");
const { WorkMap } = await import("./WorkMap");
let root: Root;
let container: HTMLElement;

function progress(id: string, overrides: Partial<AgentProgress> = {}): AgentProgress {
	return {
		id,
		index: 0,
		agent: "scout",
		agentSource: "bundled",
		status: "running",
		task: "Raw model prompt",
		recentTools: [],
		recentOutput: [],
		toolCount: 1,
		requests: 1,
		tokens: 12,
		cost: 0,
		durationMs: 2000,
		currentTool: "read",
		currentToolArgs: JSON.stringify({ path: "src/alpha.ts" }),
		currentToolIntent: "Inspecting the implementation",
		...overrides,
	};
}
function node(id: string, index: number, overrides: Partial<SubagentNode> = {}): SubagentNode {
	return {
		id,
		index,
		agent: "scout",
		status: "running",
		description: "Reviewing the component",
		lastUpdate: 0,
		parentToolCallId: "task",
		progress: progress(id),
		...overrides,
	};
}
function Harness({ motion = true, active = true }: { motion?: boolean; active?: boolean }) {
	const [expanded, setExpanded] = useState<string | null>(null);
	return (
		<WorkMap
			toolCallIds={["task"]}
			active={active}
			motion={motion}
			expanded={expanded}
			onExpandedChange={setExpanded}
		/>
	);
}
async function render(motion = true, active = true) {
	await act(async () =>
		root.render(
			<I18nProvider>
				<Harness motion={motion} active={active} />
			</I18nProvider>,
		),
	);
}
function buttons() {
	return [...container.querySelectorAll<HTMLButtonElement>(".omp-work-card-button")];
}
async function click(index: number) {
	await act(async () => buttons()[index]?.click());
}

beforeEach(() => {
	command.mockClear();
	useToolsStore.setState(
		toolEntriesState([
			[
				"task",
				{
					toolName: "task",
					args: {},
					streamingArgs: "",
					result: undefined,
					isError: false,
					endTime: null,
					status: "running",
					startTime: 1,
				},
			],
		]),
	);
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
});
afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	useSubagentsStore.getState().reset();
	useToolsStore.getState().reset();
	useMessagesStore.setState({ messages: [], liveMessages: [] });
	Reflect.deleteProperty(window, "matchMedia");
	vi.unstubAllGlobals();
});

describe("concurrent worker lanes", () => {
	it("keeps all eight lanes in spawn order as activity and progress change without remounting rows", async () => {
		useSubagentsStore
			.getState()
			.setSnapshots(Array.from({ length: 8 }, (_, index) => node(`Worker${7 - index}`, 7 - index)));
		await render();
		expect(buttons().map(button => button.querySelector(".omp-work-card-name")?.textContent)).toEqual(
			Array.from({ length: 8 }, (_, index) => `Worker${index}`),
		);
		const row = buttons()[0];
		const activity = row?.querySelector(".omp-work-card-activity-text");
		expect(row?.textContent).toContain("Inspecting the implementation");
		expect(row?.textContent).toContain("src/alpha.ts");
		expect(row?.textContent).toContain("1 tool · 12 tokens");
		expect(row?.textContent).toContain("2s");
		expect(container.textContent).not.toContain("Raw model prompt");
		useSubagentsStore.getState().setSnapshots(
			Array.from({ length: 8 }, (_, index) =>
				node(`Worker${index}`, index, {
					progress: progress(`Worker${index}`, {
						currentTool: "bash",
						currentToolArgs: JSON.stringify({ command: "bun test" }),
						currentToolIntent: "Running component tests",
						toolCount: 2,
						durationMs: 5000,
					}),
				}),
			),
		);
		await render();
		expect(buttons()[0]).toBe(row);
		expect(row?.querySelector(".omp-work-card-activity-text")).not.toBe(activity);
		expect(row?.textContent).toContain("Running component tests");
		expect(row?.textContent).toContain("2 tools · 12 tokens");
		expect(row?.textContent).toContain("5s");
		const currentActivity = row?.querySelector(".omp-work-card-activity-text");
		useSubagentsStore.getState().setSnapshots([
			node("Worker0", 0, {
				progress: progress("Worker0", {
					currentTool: "bash",
					currentToolArgs: JSON.stringify({ command: "bun test" }),
					currentToolIntent: "Running component tests",
					toolCount: 3,
					durationMs: 6000,
				}),
			}),
		]);
		await render();
		expect(row?.querySelector(".omp-work-card-activity-text")).toBe(currentActivity);
	});

	it("settles into conclusions and uses the shared failure and cancellation marks", async () => {
		useSubagentsStore.getState().setSnapshots([
			node("Complete", 0, {
				status: "completed",
				progress: progress("Complete", {
					extractedToolData: { yield: [{ data: { summary: "Component tests pass." } }] },
				}),
			}),
			node("Failed", 1, { status: "failed", progress: undefined }),
			node("Cancelled", 2, { status: "cancelled", progress: undefined }),
		]);
		await render();
		expect(buttons()[0]?.textContent).toContain("Component tests pass.");
		expect(buttons().map(button => button.querySelector(".omp-work-status")?.getAttribute("data-state"))).toEqual([
			"complete",
			"failed",
			"stopped",
		]);
		expect(buttons()[1]?.querySelector(".omp-work-card-activity")?.textContent).toBe("Work failed");
		expect(buttons()[2]?.querySelector(".omp-work-card-activity")?.textContent).toBe("Work interrupted");
	});

	it.each([
		["en", "Work interrupted", "Interrupted", "no turn"],
		["ko", "작업이 중단됐어요", "중단됨", "턴 없음"],
	])("labels aborted and stale workers as interrupted in %s", async (language, activity, abortedLabel, staleLabel) => {
		vi.stubGlobal("localStorage", { getItem: () => language, setItem: vi.fn() });
		useSubagentsStore
			.getState()
			.setSnapshots([
				node("Aborted", 0, { status: "aborted", progress: undefined }),
				node("Stale", 1, { status: "stale", progress: undefined }),
			]);
		await render();
		expect(buttons().map(button => button.querySelector(".omp-work-card-activity")?.textContent)).toEqual([
			activity,
			activity,
		]);
		expect(buttons().map(button => button.querySelector(".omp-work-status")?.getAttribute("data-state"))).toEqual([
			"stopped",
			"stopped",
		]);
		expect(buttons().map(button => button.querySelector(".omp-work-status")?.getAttribute("aria-label"))).toEqual([
			abortedLabel,
			staleLabel,
		]);
		await click(0);
		expect(useSubagentsStore.getState().eventConsumers).toBe(0);
		expect(command.mock.calls.some(([request]) => request.type === "set_subagent_subscription")).toBe(false);
	});

	it("preserves the queued ring and localizes the pending status label", async () => {
		useSubagentsStore.getState().setSnapshots([node("Queued", 0, { status: "pending", progress: undefined })]);
		await render();
		const mark = buttons()[0]?.querySelector(".omp-work-status");
		expect(mark?.getAttribute("data-state")).toBe("pending");
		expect(mark?.getAttribute("aria-label")).toBe("pending");
		expect(mark?.classList.contains("omp-work-pulse")).toBe(false);
		await click(0);
		expect(useSubagentsStore.getState().eventConsumers).toBe(1);
	});

	it("selects one lane in the stage and releases the unchanged event lease", async () => {
		useSubagentsStore.getState().setSnapshots([node("First", 0), node("Second", 1)]);
		await render();
		expect(command).not.toHaveBeenCalled();
		await click(0);
		expect(buttons()[0]?.getAttribute("aria-current")).toBe("true");
		expect(useSubagentsStore.getState().eventConsumers).toBe(1);
		expect(command).toHaveBeenCalledWith({ type: "set_subagent_subscription", level: "events" }, undefined);
		await click(1);
		expect(buttons().map(button => button.getAttribute("aria-current"))).toEqual([null, "true"]);
		expect(useSubagentsStore.getState().eventConsumers).toBe(1);
		expect(container.querySelector(".omp-work-lane-surface")).toBeNull();
		await click(1);
		expect(useSubagentsStore.getState().eventConsumers).toBe(0);
		expect(command).toHaveBeenLastCalledWith({ type: "set_subagent_subscription", level: "progress" }, undefined);
	});

	it("closes immediately and keeps activity static when reduced motion is requested", async () => {
		Object.assign(window as unknown as Record<string, unknown>, {
			matchMedia: () => ({ matches: true, addEventListener() {}, removeEventListener() {} }),
		});
		useSubagentsStore.getState().setSnapshots([node("First", 0)]);
		await render();
		expect(container.querySelector(".omp-work-card")?.getAttribute("data-motion")).toBe("false");
		await click(0);
		await click(0);
		expect(container.querySelector(".omp-work-lane-surface")).toBeNull();
	});

	it("never leases events for an inactive work map", async () => {
		useSubagentsStore.getState().setSnapshots([node("First", 0)]);
		await render(false, false);
		await click(0);
		expect(useSubagentsStore.getState().eventConsumers).toBe(0);
		expect(command.mock.calls.some(([request]) => request.type === "set_subagent_subscription")).toBe(false);
	});

	it("uses whole-second live lane clocks and precise finished durations", async () => {
		useSubagentsStore.getState().setSnapshots([
			node("Fresh", 0, { progress: progress("Fresh", { durationMs: 300 }) }),
			node("Running", 1, { progress: progress("Running", { durationMs: 3400 }) }),
			node("Finished", 2, {
				status: "completed",
				progress: progress("Finished", { status: "completed", durationMs: 810 }),
			}),
		]);
		await render();
		const elapsed = [...container.querySelectorAll(".omp-work-card-elapsed")].map(element => element.textContent);
		expect(elapsed).toEqual(["", " · 3s", " · 810ms"]);
	});

	it("states no duration for a settled lane whose run recorded none (a reload of a detached agent)", async () => {
		useSubagentsStore.getState().setSnapshots([
			node("Reloaded", 0, { status: "completed", progress: undefined }),
			node("Measured", 1, {
				status: "completed",
				progress: progress("Measured", { status: "completed", toolCount: 0, tokens: 0, durationMs: 1200 }),
			}),
		]);
		await render();
		const elapsed = [...container.querySelectorAll(".omp-work-card-elapsed")].map(element => element.textContent);
		expect(elapsed).toEqual(["", "1.2s"]);
		expect(container.textContent).not.toContain("0ms");
	});

	it("states a starting lane's tokens alone, never 0 tools", async () => {
		useSubagentsStore.getState().setSnapshots([
			node("Starting", 0, {
				progress: progress("Starting", {
					toolCount: 0,
					tokens: 10,
					currentTool: undefined,
					currentToolArgs: undefined,
				}),
			}),
		]);
		await render();
		expect(container.querySelector(".omp-work-card-count")?.textContent).toBe("10 tokens");
		expect(container.textContent).not.toContain("0 tools");
	});
});

// 27 Oct 2026, an update restart: stock revived four background subagents, each one's first request then took
// 1.5-5 minutes, and their lanes said "Work interrupted": the revived registry rows carry no `parentToolCallId` (this
// omp never saw the spawn), so the lane fell back to the transcript, whose task row never settled.
describe("a subagent a restart revived", () => {
	const details = {
		async: { state: "running", jobId: "Probe", type: "task" },
		progress: [{ id: "Probe", index: 0, agent: "task", status: "pending", description: "List the files" }],
	};
	const transcript: AgentMessage[] = [
		{ role: "assistant", timestamp: 1, content: [{ type: "toolCall", id: "task", name: "task", arguments: {} }] },
		{
			role: "toolResult",
			toolCallId: "task",
			toolName: "task",
			timestamp: 2,
			content: [{ type: "text", text: "Started 1 agent" }],
			details,
		},
		{
			role: "assistant",
			timestamp: 3,
			content: [],
			stopReason: "aborted",
			errorMessage: "Previous OMP process exited before completing the turn.",
		},
		{
			role: "custom",
			customType: "momo-restart-subagents",
			timestamp: 4,
			display: true,
			content: "These background agents you started are working again; their results reach you as usual:",
			details: { jobs: [], subagents: [{ id: "Probe", intent: "List the files" }] },
		},
	] as AgentMessage[];
	const revived: SubagentNode = { id: "Probe", index: 0, agent: "task", status: "running", lastUpdate: 5 };

	beforeEach(() => {
		useToolsStore.setState(
			toolEntriesState([
				[
					"task",
					{
						toolName: "task",
						args: {},
						streamingArgs: "",
						result: { content: [{ type: "text", text: "Started 1 agent" }], details },
						isError: false,
						endTime: 2,
						status: "done",
						startTime: 1,
					},
				],
			]),
		);
		useMessagesStore.setState({ messages: transcript, liveMessages: [] });
	});

	it.each([
		["en", "Resuming after the restart"],
		["ko", "재시작 뒤 이어서 진행 중"],
	])(
		"says in %s that it resumes after the restart while its first request runs, never interrupted",
		async (language, text) => {
			vi.stubGlobal("localStorage", { getItem: () => language, setItem: vi.fn() });
			useSubagentsStore.getState().setSnapshots([revived]);
			await render();
			expect(buttons()).toHaveLength(1);
			expect(buttons()[0]?.closest("li")?.getAttribute("data-status")).toBe("running");
			expect(buttons()[0]?.querySelector(".omp-work-status")?.getAttribute("data-state")).toBe("running");
			expect(buttons()[0]?.querySelector(".omp-work-card-activity")?.textContent).toBe(text);
		},
	);

	it("shows its calls once it makes one, and keeps the lane its spawn named", async () => {
		useSubagentsStore.getState().setSnapshots([{ ...revived, progress: progress("Probe") }]);
		await render();
		expect(buttons()).toHaveLength(1);
		expect(buttons()[0]?.querySelector(".omp-work-card-name")?.textContent).toBe("Probe");
		expect(buttons()[0]?.textContent).toContain("Inspecting the implementation");
		expect(container.textContent).not.toContain("Resuming after the restart");
	});

	// 2 Nov 2026, the 0.94.0 → 0.94.1 update restart: each revived subagent ended at once, "failed in 353ms".
	describe("that the revive ended at once", () => {
		const WARNING = "SYSTEM WARNING: Subagent ended without a final message.";
		const delivery = (named: boolean): AgentMessage[] =>
			[
				...transcript.slice(0, 3),
				{
					...transcript[3],
					details: {
						jobs: [],
						subagents: named
							? [{ id: "Probe", intent: "List the files", doing: "bash: probing the stream" }]
							: [],
					},
				},
				{
					role: "custom",
					customType: "async-result",
					timestamp: 6,
					display: true,
					content: `<system-notice>\nBackground job Probe has failed.\n<task-result id="Probe" agent="task" status="failed (exit 1)" duration="353ms">\n<output>\n${WARNING}\n</output>\n</task-result>\n</system-notice>`,
					details: {
						jobs: [{ jobId: "Probe", agentId: "Probe", type: "task", status: "failed", durationMs: 353 }],
					},
				},
			] as AgentMessage[];
		const ended = {
			...revived,
			status: "failed",
			progress: progress("Probe", { status: "failed", durationMs: 353 }),
		};

		it.each([
			["en", "Interrupted by the restart"],
			["ko", "재시작으로 중단됨"],
		])(
			"reads %s as interrupted by the restart: no failed mark, no duration, no stock warning",
			async (language, text) => {
				vi.stubGlobal("localStorage", { getItem: () => language, setItem: vi.fn() });
				useMessagesStore.setState({ messages: delivery(true), liveMessages: [] });
				useSubagentsStore.getState().setSnapshots([ended as SubagentNode]);
				await render();
				expect(buttons()).toHaveLength(1);
				expect(buttons()[0]?.closest("li")?.getAttribute("data-status")).toBe("restart-cut");
				expect(buttons()[0]?.querySelector(".omp-work-status")?.getAttribute("data-state")).toBe("stopped");
				expect(buttons()[0]?.querySelector(".omp-work-card-activity")?.textContent).toBe(text);
				expect(buttons()[0]?.querySelector(".omp-work-card-activity")?.getAttribute("title")).toContain(
					"bash: probing the stream",
				);
				expect(buttons()[0]?.querySelector(".omp-work-card-elapsed")?.textContent).toBe("");
				expect(container.textContent).not.toContain("SYSTEM WARNING");
			},
		);

		it("stays failed when no restart note names it", async () => {
			useMessagesStore.setState({ messages: delivery(false), liveMessages: [] });
			useSubagentsStore.getState().setSnapshots([ended as SubagentNode]);
			await render();
			expect(buttons()[0]?.closest("li")?.getAttribute("data-status")).toBe("failed");
			expect(buttons()[0]?.querySelector(".omp-work-status")?.getAttribute("data-state")).toBe("failed");
		});
	});
});
