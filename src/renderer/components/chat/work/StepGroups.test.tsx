import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { AgentMessage, MessageContent, ToolCallContent } from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
import { useExtensionUiStore } from "../../../stores/extension-ui";
import { useMessagesStore } from "../../../stores/messages";
import { type ToolEntry, toolEntriesState, useToolsStore } from "../../../stores/tools";
import { useUiStore } from "../../../stores/ui";
import type { StepReveal } from "./reveal-step";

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

// React DOM must initialize after linkedom globals; static imports initialize it too early.
const { createRoot } = await import("react-dom/client");
const { StepGroups } = await import("./StepGroups");
const { StepRevealContext } = await import("./reveal-step");
const { createStageCall, StageCallContext } = await import("../LiveStepPeek");

let container: HTMLElement;
let root: Root | undefined;

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	root = undefined;
	useToolsStore.getState().reset();
	useExtensionUiStore.getState().clearAll();
	useMessagesStore.getState().reset();
	useUiStore.setState({ displayPreferences: {} });
});

function call(id: string, name: string, args: Record<string, unknown>, intent?: string): ToolCallContent {
	return { type: "toolCall", id, name, arguments: args, ...(intent ? { intent } : {}) };
}

function entry(name: string, args: Record<string, unknown>, status: ToolEntry["status"] = "done"): ToolEntry {
	return {
		toolName: name,
		args,
		status,
		streamingArgs: "",
		result: { content: [{ type: "text", text: "out" }] },
		isError: status === "error",
		startTime: 1,
		endTime: 2,
	};
}

let clock = 0;
const assistant = (content: MessageContent[]): AgentMessage =>
	({ role: "assistant", content, timestamp: ++clock }) as AgentMessage;

async function mount(messages: AgentMessage[], entries: [string, ToolEntry][], reveal: StepReveal | null = null) {
	useToolsStore.setState(toolEntriesState(entries));
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () =>
		root?.render(
			<I18nProvider>
				<StepRevealContext.Provider value={reveal}>
					<StepGroups messages={messages} />
				</StepRevealContext.Provider>
			</I18nProvider>,
		),
	);
}

const groups = () => [...container.querySelectorAll("[data-step-group]")] as unknown as HTMLElement[];
const cards = () =>
	[...container.querySelectorAll("[data-tool-call-id]")].map(card => card.getAttribute("data-tool-call-id"));
const toggle = (group: HTMLElement | undefined) =>
	act(async () => group?.querySelector("button")?.dispatchEvent(new Event("click", { bubbles: true }) as never));

const bash = (command: string, status: ToolEntry["status"] = "done") => entry("bash", { command }, status);

/** The calls in the half row above the preview's whole ones, which takes no focus or tap. */
const peek = () => {
	const rows = [...container.querySelectorAll("[data-step-peek]")];
	if (rows.length === 0) return null;
	expect(rows).toEqual([container.querySelector(".omp-process-group")?.firstElementChild]);
	expect(rows[0]?.hasAttribute("inert")).toBe(true);
	return [...(rows[0]?.querySelectorAll("[data-tool-call-id]") ?? [])].map(row =>
		row.getAttribute("data-tool-call-id"),
	);
};

describe("StepGroups", () => {
	it.each([
		[9, 0, false],
		[10, 0, true],
		[8, 2, true],
	])("scrolls an open list of %i steps and %i routed skills inside the card: %s", async (steps, routed, scrolls) => {
		const history = Array.from({ length: steps }, (_, index) =>
			assistant([call(`s${index}`, "bash", { command: `step ${index}` })]),
		);
		await mount(history, []);
		const show = (preview: boolean) =>
			act(async () =>
				root?.render(
					<I18nProvider>
						<StepGroups messages={history} preview={preview} routedSkills={["qa", "release"].slice(0, routed)} />
					</I18nProvider>,
				),
			);
		await show(false);
		expect(container.querySelector(".omp-step-scroll")?.hasAttribute("data-scroll")).toBe(scrolls);
		expect(cards()).toHaveLength(steps);
		expect(container.querySelectorAll(".omp-routed-skill")).toHaveLength(routed);
		if (routed) expect(container.textContent).toContain("Skill applied automatically qa");
		// The live preview never scrolls: it is three and a half rows.
		await show(true);
		expect(container.querySelector("[data-scroll], .omp-routed-skill")).toBeNull();
		expect(cards()).toHaveLength(4);
	});

	it("pins running calls and fills the remaining slots with the latest results in timeline order", async () => {
		const ids = ["a", "b", "c", "d", "e"];
		const history = ids.map(id => assistant([call(id, "bash", { command: id })]));
		await mount(history, []);
		const show = (running: string[], streaming: string[] = []) =>
			act(async () => {
				useToolsStore.setState(
					toolEntriesState(ids.map(id => [id, bash(id, running.includes(id) ? "running" : "done")])),
				);
				root?.render(
					<I18nProvider>
						<StepGroups
							messages={history}
							preview
							appendOnly
							liveCards={streaming.map(id => ({ id, name: "bash", args: { command: id } }))}
						/>
					</I18nProvider>,
				);
			});
		await show(["a"]);
		expect(cards()).toEqual(["c", "a", "d", "e"]);
		expect(peek()).toEqual(["c"]);
		await show(["a", "c"]);
		expect(cards()).toEqual(["d", "a", "c", "e"]);
		expect(peek()).toEqual(["d"]);
		await show(["a", "c"], ["f"]);
		expect(cards()).toEqual(["e", "a", "c", "f"]);
		await show(["a", "b", "c", "d"]);
		expect(cards()).toEqual(["a", "b", "c", "d"]);
		expect(peek()).toEqual(["a"]);
		await show([]);
		expect(cards()).toEqual(["b", "c", "d", "e"]);
		expect(peek()).toEqual(["b"]);
	});

	it("reserves a slot for approval even when newer parallel tools have already finished", async () => {
		const ids = ["a", "b", "c", "d", "e"];
		const history = ids.map(id => assistant([call(id, "bash", { command: id })]));
		await mount(
			history,
			ids.map(id => [id, bash(id, id === "a" ? "pending" : id === "c" ? "running" : "done")]),
		);
		await act(async () =>
			root?.render(
				<I18nProvider>
					<StepGroups messages={history} preview />
				</I18nProvider>,
			),
		);
		expect(cards()).toEqual(["b", "c", "d", "e"]);
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "approve",
				method: "select",
				title: "Allow tool: bash\na",
				options: ["Approve", "Deny"],
			}),
		);
		expect(cards()).toEqual(["d", "a", "c", "e"]);
		// More calls running than whole rows: the one waiting for the person still is no half row.
		await act(async () =>
			useToolsStore.setState(toolEntriesState(ids.map(id => [id, bash(id, id === "a" ? "pending" : "running")]))),
		);
		expect(cards()).toEqual(["c", "a", "d", "e"]);
		expect(peek()).toEqual(["c"]);
	});

	const ask = (title: string) =>
		act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "approve",
				method: "select",
				title,
				options: ["Approve", "Deny"],
			}),
		);

	it("keeps a group whole when one of its calls runs and another waits for approval", async () => {
		const ids = ["c", "d", "e", "f"];
		const history = [
			assistant([call("a", "bash", { command: "a" }, "Checking"), call("b", "bash", { command: "b" }, "Checking")]),
			...ids.map(id => assistant([call(id, "read_file", { path: id })])),
		];
		await mount(history, []);
		const show = (running: string[]) =>
			act(async () => {
				useToolsStore.setState(
					toolEntriesState([
						["a", bash("a", "running")],
						["b", bash("b", "pending")],
						...ids
							.map(id => [id, entry("read_file", {}, running.includes(id) ? "running" : "done")] as const)
							.map(([id, tool]): [string, ToolEntry] => [id, tool]),
					]),
				);
				root?.render(
					<I18nProvider>
						<StepGroups messages={history} preview />
					</I18nProvider>,
				);
			});
		await ask("Allow tool: bash\nb");
		// As many running rows as places: the group is the oldest of them, then one more than fits.
		for (const running of [ids.slice(1), ids]) {
			await show(running);
			expect(groups()).toHaveLength(1);
			expect(groups()[0]?.closest("[inert]")).toBeNull();
			expect(cards()).toEqual(["d", "e", "f"]);
			expect(peek()).toEqual(["d"]);
		}
	});

	it("keeps the call omp already started whole while it asks for approval", async () => {
		const ids = ["a", "b", "c", "d", "e"];
		const history = ids.map(id => assistant([call(id, id === "a" ? "bash" : "read_file", { path: id })]));
		await mount(
			history,
			ids.map(id => [id, entry(id === "a" ? "bash" : "read_file", {}, "running")]),
		);
		await act(async () =>
			root?.render(
				<I18nProvider>
					<StepGroups messages={history} preview />
				</I18nProvider>,
			),
		);
		expect(cards()).toEqual(["b", "c", "d", "e"]);
		await ask("Allow tool: bash\nCommand: a");
		expect(cards()).toEqual(["c", "a", "d", "e"]);
		expect(peek()).toEqual(["c"]);
	});

	it.each<[string, Record<string, string>, string, string?]>([
		["the only started call of its tool", { a: "bash" }, "Allow tool: bash\nCommand: a"],
		["the one of two started calls whose command it shows", { a: "bash", b: "bash" }, "Allow tool: bash\nCommand: a"],
		["the queued call of its tool before a started one", { a: "Bash", c: "bash" }, "Allow tool: bash", "a"],
		["the call whose command it shows under another tool name", { a: "bash" }, "Allow tool: command\na\nin /repo"],
	])("keeps %s whole beside a queued call of another tool", async (_case, tools, title, queued = "f") => {
		const ids = ["a", "b", "c", "d", "e", "f"];
		const name = (id: string) => tools[id] ?? "read_file";
		const input = (id: string) => (name(id) === "read_file" ? { path: id } : { command: id });
		const history = ids.map(id => assistant([call(id, name(id), input(id))]));
		await mount(
			history,
			ids.map(id => [id, entry(name(id), input(id), id === queued ? "pending" : id === "f" ? "done" : "running")]),
		);
		await act(async () =>
			root?.render(
				<I18nProvider>
					<StepGroups messages={history} preview />
				</I18nProvider>,
			),
		);
		await ask(title);
		expect(cards()).toEqual(["c", "a", "d", "e"]);
		expect(peek()).toEqual(["c"]);
	});

	it.each([
		["echo status: pwd", "Command: echo status: pwd"],
		["echo status: pwd", "echo status: pwd\nin /repo"],
		["status: pwd", "status: pwd"],
		["cd src\npwd", "Command: cd src\npwd"],
	])("tells the started %j from a queued pwd before it", async (command, details) => {
		const ids = ["q", "a", "b", "c", "d"];
		const input = (id: string) => (id === "q" ? { command: "pwd" } : id === "a" ? { command } : { path: id });
		const name = (id: string) => (id === "q" || id === "a" ? "bash" : "read_file");
		const history = ids.map(id => assistant([call(id, name(id), input(id))]));
		await mount(history, [
			...ids.map((id): [string, ToolEntry] => [id, entry(name(id), input(id), id === "q" ? "pending" : "running")]),
			// Its arguments have not arrived.
			["d", { ...entry("bash", {}, "running"), args: null as unknown as ToolEntry["args"] }],
		]);
		await act(async () =>
			root?.render(
				<I18nProvider>
					<StepGroups messages={history} preview />
				</I18nProvider>,
			),
		);
		await ask(`Allow tool: bash\n${details}`);
		expect(cards()).toEqual(["b", "a", "c", "d"]);
		expect(peek()).toEqual(["b"]);
	});

	it("falls back to the first queued call when no call fits the request", async () => {
		const ids = ["a", "b", "c", "d", "e"];
		const history = ids.map(id => assistant([call(id, "read_file", { path: id })]));
		await mount(
			history,
			ids.map(id => [id, entry("read_file", { path: id }, id === "a" ? "pending" : "running")]),
		);
		await act(async () =>
			root?.render(
				<I18nProvider>
					<StepGroups messages={history} preview />
				</I18nProvider>,
			),
		);
		await ask("Allow tool: deploy");
		expect(cards()).toEqual(["c", "a", "d", "e"]);
		expect(peek()).toEqual(["c"]);
	});

	it.each([4, 5])("keeps a started call that asks for approval whole among %i arriving ones", async count => {
		const history = [assistant([call("a", "read_file", { path: "a" })])];
		const arriving = ["s", "t", "u", "v", "w"].slice(0, count);
		const name = (id: string) => (id === "s" ? "bash" : "read_file");
		// A saved call of another tool waits its turn: it is not the one asked about.
		await mount(history, [
			["a", entry("read_file", { path: "a" }, "pending")],
			...arriving.map((id): [string, ToolEntry] => [id, entry(name(id), { command: id }, "running")]),
		]);
		await ask("Allow tool: bash\nCommand: s");
		await act(async () =>
			root?.render(
				<I18nProvider>
					<StepGroups
						messages={history}
						preview
						appendOnly
						liveCards={arriving.map(id => ({ id, name: name(id), args: { command: id } }))}
					/>
				</I18nProvider>,
			),
		);
		const rest = arriving.slice(-3);
		expect(cards()).toEqual([rest[0], "s", ...rest.slice(1)]);
		expect(peek()).toEqual([rest[0]]);
	});

	it("never gives the approval's place or its whole row to calls still arriving", async () => {
		const history = [assistant([call("a", "bash", { command: "a" })])];
		const arriving = ["s", "t", "u", "v", "w"];
		await mount(history, []);
		const show = (waiting: string, streaming: string[]) =>
			act(async () => {
				useToolsStore.setState(
					toolEntriesState(
						["a", ...arriving].map(id => [
							id,
							bash(id, id === waiting ? "pending" : id === "a" ? "done" : "running"),
						]),
					),
				);
				root?.render(
					<I18nProvider>
						<StepGroups
							messages={history}
							preview
							appendOnly
							liveCards={streaming.map(id => ({ id, name: "bash", args: { command: id } }))}
						/>
					</I18nProvider>,
				);
			});
		await ask("Allow tool: bash\na");
		await show("a", arriving.slice(0, 3));
		expect(cards()).toEqual(["s", "a", "t", "u"]);
		expect(peek()).toEqual(["s"]);
		await show("a", arriving);
		expect(cards()).toEqual(["u", "a", "v", "w"]);
		expect(peek()).toEqual(["u"]);
		// The one waiting is itself still arriving.
		await show("s", arriving);
		expect(cards()).toEqual(["u", "s", "v", "w"]);
		expect(peek()).toEqual(["u"]);
	});

	it("shows the first pending tool after a message while its start event is in flight", async () => {
		const history = [assistant([{ type: "text", text: "Checking" }, call("a", "bash", {}), call("b", "bash", {})])];
		await mount(history, [
			["a", bash("a", "pending")],
			["b", bash("b", "pending")],
		]);
		await act(async () =>
			root?.render(
				<I18nProvider>
					<StepGroups messages={history} preview appendOnly />
				</I18nProvider>,
			),
		);
		expect(cards()).toEqual(["a"]);
	});

	it("reserves all three preview rows for tools once work starts, keeping reasoning in the open list", async () => {
		const history = ["a", "b", "c"].map(id =>
			assistant([{ type: "thinking", thinking: "Planning" }, call(id, "bash", { command: id })]),
		);
		await mount(history, []);
		const show = (preview: boolean) =>
			act(async () =>
				root?.render(
					<I18nProvider>
						<StepGroups messages={history} timeline preview={preview} appendOnly liveThinking />
					</I18nProvider>,
				),
			);
		await show(true);
		expect(cards()).toEqual(["a", "b", "c"]);
		expect(container.querySelectorAll("[data-flip-key]")).toHaveLength(3);
		await show(false);
		expect(container.querySelectorAll(".omp-thinking-header")).toHaveLength(3);
		await toggle(container.querySelector(".omp-thinking-block") as unknown as HTMLElement);
		expect(container.textContent).toContain("Planning");
		expect(container.querySelectorAll("[data-flip-key]")).toHaveLength(7);
	});

	it("shares the preview between grouped history and in-flight calls", async () => {
		const history = [
			assistant([
				call("a", "bash", { command: "a" }, "Checking"),
				call("b", "bash", { command: "b" }, "Checking"),
				call("c", "bash", { command: "c" }),
			]),
		];
		await mount(history, []);
		const liveCards = ["d", "e", "f", "g", "h"].map(id => ({ id, name: "bash", args: { command: id } }));
		const show = (count: number) =>
			act(async () =>
				root?.render(
					<I18nProvider>
						<StepGroups messages={history} preview appendOnly liveCards={liveCards.slice(0, count)} />
					</I18nProvider>,
				),
			);
		await show(1);
		expect(groups()).toHaveLength(1);
		expect(cards()).toEqual(["c", "d"]);
		expect(peek()).toBeNull();
		await show(2);
		expect(groups()[0]?.closest("[data-step-peek]")).not.toBeNull();
		expect(cards()).toEqual(["c", "d", "e"]);
		await show(3);
		expect(groups()).toHaveLength(0);
		expect(cards()).toEqual(["c", "d", "e", "f"]);
		expect(peek()).toEqual(["c"]);
		await show(5);
		expect(cards()).toEqual(["e", "f", "g", "h"]);
		expect(peek()).toEqual(["e"]);
	});

	it("lines same-intent calls up under one closed row that counts them, and opens to every call's own card", async () => {
		await mount(
			[
				assistant([
					call("a", "bash", { command: "bun run check:types" }, "Checking the types"),
					call("b", "bash", { command: "bun run check:types" }, "Checking the types"),
					call("c", "edit", { path: "src/a.ts" }, "Fixing the type"),
				]),
			],
			[
				["a", bash("bun run check:types")],
				["b", bash("bun run check:types")],
				["c", entry("edit", { path: "src/a.ts" })],
			],
		);
		expect(groups()).toHaveLength(1);
		expect(groups()[0]?.querySelector(".omp-step-group-label")?.textContent).toBe("Checking the types");
		expect(groups()[0]?.textContent).toContain("2 steps");
		expect(groups()[0]?.getAttribute("data-open")).toBe("false");
		expect(cards()).toEqual(["c"]);
		await toggle(groups()[0]);
		expect(groups()[0]?.getAttribute("data-open")).toBe("true");
		expect(cards()).toEqual(["a", "b", "c"]);
	});

	it("opens a group by itself when one of its calls failed", async () => {
		await mount(
			[
				assistant([
					call("a", "bash", { command: "x" }, "Running the tests"),
					call("b", "bash", { command: "x" }, "Running the tests"),
				]),
			],
			[
				["a", bash("x")],
				["b", bash("x", "error")],
			],
		);
		expect(groups()[0]?.getAttribute("data-open")).toBe("true");
		expect(groups()[0]?.getAttribute("data-state")).toBe("error");
		expect(cards()).toEqual(["a", "b"]);
	});

	it("opens the group holding the step a finding asks for, again after the reader closed it", async () => {
		const messages = [
			assistant([call("a", "bash", { command: "x" }, "Same"), call("b", "bash", { command: "x" }, "Same")]),
		];
		const entries: [string, ToolEntry][] = [
			["a", bash("x")],
			["b", bash("x")],
		];
		await mount(messages, entries, { key: "b" });
		expect(groups()[0]?.getAttribute("data-open")).toBe("true");
		await toggle(groups()[0]);
		expect(groups()[0]?.getAttribute("data-open")).toBe("false");
		await act(async () =>
			root?.render(
				<I18nProvider>
					<StepRevealContext.Provider value={{ key: "b" }}>
						<StepGroups messages={messages} />
					</StepRevealContext.Provider>
				</I18nProvider>,
			),
		);
		expect(groups()[0]?.getAttribute("data-open")).toBe("true");
	});

	it("folds consecutive reads into the read group card, one row for the reader", async () => {
		await mount(
			[
				assistant([
					call("r1", "read", { path: "a.ts", __ompReadGroup: { path: "a.ts" } }),
					call("r2", "read", { path: "b.ts", __ompReadGroup: { path: "b.ts" } }),
					call("g", "grep", { pattern: "x" }),
				]),
			],
			[
				["r1", entry("read", { path: "a.ts" })],
				["r2", entry("read", { path: "b.ts" })],
				["g", entry("grep", { pattern: "x" })],
			],
		);
		expect(container.querySelectorAll(".omp-read-group")).toHaveLength(1);
		expect(container.querySelector(".omp-read-group")?.textContent).toContain("a.ts, b.ts");
		expect(cards()).toEqual(["g"]);
	});

	it("opens a folded read group holding a failed read", async () => {
		await mount(
			[
				assistant([
					call("r1", "read", { path: "a.ts", __ompReadGroup: { path: "a.ts" } }),
					call("r2", "read", { path: "b.ts", __ompReadGroup: { path: "b.ts" } }),
				]),
			],
			[
				["r1", entry("read", { path: "a.ts" })],
				["r2", entry("read", { path: "b.ts" }, "error")],
			],
		);
		expect(cards()).toEqual(["r1", "r2"]);
	});

	it("leaves a card with no repeated intent exactly as the messages hold it", async () => {
		await mount(
			[
				assistant([{ type: "text", text: "Looking." }, call("a", "grep", { pattern: "x" }, "Searching")]),
				assistant([call("b", "bash", { command: "ls" }, "Listing")]),
			],
			[
				["a", entry("grep", { pattern: "x" })],
				["b", bash("ls")],
			],
		);
		expect(groups()).toHaveLength(0);
		expect(container.textContent).toContain("Looking.");
		expect(cards()).toEqual(["a", "b"]);
	});

	it("folds the thoughts before a step into its row as a count, shows them first when it opens, and keeps a trailing run one row", async () => {
		const think = (text: string) => assistant([{ type: "thinking", thinking: text }]);
		await mount(
			[
				think("First idea"),
				assistant([{ type: "thinking", thinking: "Second idea" }, call("a", "bash", { command: "ls" }, "Listing")]),
				think("Wrapping up"),
				think("Really done"),
			],
			[["a", { ...bash("ls"), intent: "Listing" }]],
		);
		const card = container.querySelector("[data-tool-call-id='a']");
		const header = card?.querySelector("button");
		expect(header?.textContent).toContain("Listing");
		expect(header?.textContent).toContain("2 thoughts");
		expect(container.querySelectorAll(".omp-thinking-block")).toHaveLength(1);
		await act(async () => header?.dispatchEvent(new Event("click", { bubbles: true }) as never));
		const body = card?.querySelector(".omp-tool-body");
		expect(body?.firstElementChild?.querySelectorAll(".omp-thinking-block")).toHaveLength(2);
		expect(body?.querySelector(".omp-bash-terminal")).not.toBeNull();
	});

	it("still opens a failed group by itself when thoughts folded into its row", async () => {
		await mount(
			[
				assistant([{ type: "thinking", thinking: "Try the suite" }]),
				assistant([
					call("a", "bash", { command: "x" }, "Running the tests"),
					call("b", "bash", { command: "x" }, "Running the tests"),
				]),
			],
			[
				["a", bash("x")],
				["b", bash("x", "error")],
			],
		);
		expect(groups()).toHaveLength(1);
		expect(groups()[0]?.getAttribute("data-open")).toBe("true");
		expect(groups()[0]?.querySelector("button")?.textContent).toContain("1 thought");
		expect(cards()).toEqual(["a", "b"]);
	});

	describe("append-only (a running card)", () => {
		const stage = createStageCall();
		async function show(messages: AgentMessage[], appendOnly: boolean) {
			if (!root) {
				container = document.createElement("div") as unknown as HTMLElement;
				document.body.appendChild(container as never);
				root = createRoot(container as unknown as Element);
			}
			await act(async () =>
				root?.render(
					<I18nProvider>
						<StageCallContext.Provider value={stage}>
							<StepGroups appendOnly={appendOnly} messages={messages} />
						</StageCallContext.Provider>
					</I18nProvider>,
				),
			);
		}
		const rows = () => [...container.querySelectorAll(".omp-process-group > *")];
		const said = (index: number): AgentMessage =>
			assistant([
				call(
					`c${index}`,
					"bash",
					{ command: `step ${index}` },
					index < 10 ? "Reading the board" : "Checking the types",
				),
			]);
		const result = (index: number): AgentMessage =>
			({
				role: "toolResult",
				toolCallId: `c${index}`,
				toolName: "bash",
				content: [],
				timestamp: ++clock,
			}) as AgentMessage;
		const step = (index: number): AgentMessage[] => [said(index), result(index)];
		afterEach(() => stage.setState({ key: null }));

		it("streams 20 calls of two intents and keeps every row it showed, in place, through the finish", async () => {
			const entries: [string, ToolEntry][] = [];
			const messages: AgentMessage[] = [];
			let seen: Element[] = [];
			for (let index = 0; index < 20; index++) {
				// The call arrives and runs on the stage: the list says it only while it is the one step.
				entries.push([`c${index}`, bash(`step ${index}`, "running")]);
				act(() => useToolsStore.setState(toolEntriesState(entries)));
				act(() => stage.setState({ key: `c${index}` }));
				messages.push(said(index));
				await show([...messages], true);
				expect(rows().slice(0, seen.length)).toEqual(seen);
				expect(rows()).toHaveLength(index === 0 ? 1 : seen.length);
				// Its result lands and the stage lets it go: it joins the list after every row shown before.
				entries[index] = [`c${index}`, bash(`step ${index}`)];
				act(() => useToolsStore.setState(toolEntriesState(entries)));
				messages.push(result(index));
				act(() => stage.setState({ key: null }));
				await show([...messages], true);
				const now = rows();
				expect(now.slice(0, seen.length)).toEqual(seen);
				expect(now).toHaveLength(seen.length + 1);
				seen = now;
			}
			await show([...messages], false);
			expect(rows()).toEqual(seen);
			expect(cards()).toEqual(Array.from({ length: 20 }, (_, index) => `c${index}`));
			expect(groups()).toHaveLength(0);
		});

		it("a list mounted on the finished messages (a reload) lines the same calls up by intent", async () => {
			act(() =>
				useToolsStore.setState(
					toolEntriesState(Array.from({ length: 20 }, (_, index) => [`c${index}`, bash(`step ${index}`)])),
				),
			);
			await show(Array.from({ length: 20 }, (_, index) => step(index)).flat(), false);
			expect(groups().map(group => group.querySelector(".omp-step-group-label")?.textContent)).toEqual([
				"Reading the board",
				"Checking the types",
			]);
		});

		it("groups same-intent calls that arrive together, and never pulls a later call into a shown row", async () => {
			const together = assistant([
				call("a", "bash", { command: "a" }, "Reading the board"),
				call("b", "bash", { command: "b" }, "Reading the board"),
			]);
			act(() =>
				useToolsStore.setState(
					toolEntriesState([
						["a", bash("a")],
						["b", bash("b")],
						["c", bash("c")],
					]),
				),
			);
			await show([together], true);
			expect(groups()).toHaveLength(1);
			const group = groups()[0];
			await show([together, assistant([call("c", "bash", { command: "c" }, "Reading the board")])], true);
			expect(groups()).toEqual([group]);
			expect(group?.querySelector("button")?.textContent).toContain("2 steps");
			expect(rows()).toHaveLength(2);
		});

		it("keeps the only tool row when earlier reasoning precedes a staged call", async () => {
			const history = [assistant([{ type: "thinking", thinking: "Preparing" }])];
			await show(history, true);
			await act(async () => {
				stage.setState({ key: "a" });
				root?.render(
					<I18nProvider>
						<StageCallContext.Provider value={stage}>
							<StepGroups
								appendOnly
								timeline
								messages={[...history, assistant([call("a", "bash", { command: "ls" })])]}
							/>
						</StageCallContext.Provider>
					</I18nProvider>,
				);
			});
			expect(cards()).toEqual(["a"]);
			expect(rows()).toHaveLength(2);
			expect(rows()[1]?.querySelector('[data-tool-call-id="a"]')).not.toBeNull();
		});

		it("leaves off its last row while the live stage shows that call running, then lists it there", async () => {
			act(() =>
				useToolsStore.setState(
					toolEntriesState([
						["c9", bash("step 9")],
						["c10", bash("step 10", "running")],
					]),
				),
			);
			const messages = [...step(9), ...step(10)];
			act(() => stage.setState({ key: "c10" }));
			await show(messages, true);
			expect(cards()).toEqual(["c9"]);
			const first = rows()[0];
			act(() => stage.setState({ key: null }));
			await show(messages, true);
			expect(cards()).toEqual(["c9", "c10"]);
			expect(rows()[0]).toBe(first);
		});

		it("keeps a grouped last row whole while the stage shows its last call, and leaves that call out when opened", async () => {
			act(() =>
				useToolsStore.setState(
					toolEntriesState([
						["a", bash("a")],
						["b", bash("b", "running")],
					]),
				),
			);
			const messages = [
				assistant([
					call("a", "bash", { command: "a" }, "Reading the board"),
					call("b", "bash", { command: "b" }, "Reading the board"),
				]),
			];
			act(() => stage.setState({ key: "b" }));
			await show(messages, true);
			const group = groups()[0];
			expect(group?.querySelector("button")?.textContent).toContain("2 steps");
			await act(async () =>
				group?.querySelector("button")?.dispatchEvent(new Event("click", { bubbles: true }) as never),
			);
			expect(cards()).toEqual(["a"]);
			act(() => stage.setState({ key: null }));
			await show(messages, true);
			expect(groups()[0]).toBe(group);
			expect(cards()).toEqual(["a", "b"]);
		});

		it("leaves the stage's read out of an opened read group at the end, and lists it once it ends", async () => {
			act(() =>
				useToolsStore.setState(
					toolEntriesState([
						["r1", entry("read", { path: "a.ts" })],
						["r2", entry("read", { path: "b.ts" }, "running")],
					]),
				),
			);
			const messages = [
				assistant([
					call("r1", "read", { path: "a.ts", __ompReadGroup: { path: "a.ts" } }),
					call("r2", "read", { path: "b.ts", __ompReadGroup: { path: "b.ts" } }),
				]),
			];
			act(() => stage.setState({ key: "r2" }));
			await show(messages, true);
			const readGroup = container.querySelector(".omp-read-group");
			expect(readGroup?.textContent).toContain("a.ts");
			expect(readGroup?.textContent).not.toContain("b.ts");
			act(() => stage.setState({ key: null }));
			await show(messages, true);
			expect(container.querySelector(".omp-read-group")).toBe(readGroup);
			expect(readGroup?.textContent).toContain("b.ts");
		});

		it("keeps two shown reads as they were when their read metadata arrives later", async () => {
			act(() =>
				useToolsStore.setState(
					toolEntriesState([
						["r1", entry("read", { path: "a.ts" })],
						["r2", entry("read", { path: "b.ts" })],
					]),
				),
			);
			const messages = [
				assistant([call("r1", "read", { path: "a.ts" })]),
				assistant([call("r2", "read", { path: "b.ts" })]),
			];
			await show(messages, true);
			const shown = rows();
			expect(cards()).toEqual(["r1", "r2"]);
			act(() =>
				useMessagesStore.setState({
					readTargets: new Map([
						["r1", { path: "a.ts" }],
						["r2", { path: "b.ts" }],
					]),
				}),
			);
			await show(messages, true);
			expect(container.querySelector(".omp-read-group")).toBeNull();
			expect(rows()).toEqual(shown);
		});
	});
});

describe("StepGroups, review fixes", () => {
	const think = (text: string) => assistant([{ type: "thinking", thinking: text }]);
	const open = (button: Element | null | undefined) =>
		act(async () => button?.dispatchEvent(new Event("click", { bubbles: true }) as never));

	it("neither counts nor opens to thoughts while thinking is hidden", async () => {
		useUiStore.setState({ displayPreferences: { hideThinkingBlock: true } });
		await mount(
			[
				think("First idea"),
				assistant([call("a", "bash", { command: "ls" }, "Listing")]),
				think("Group idea"),
				assistant([call("b", "bash", { command: "x" }, "Same"), call("c", "bash", { command: "x" }, "Same")]),
			],
			[
				["a", bash("ls")],
				["b", bash("x")],
				["c", bash("x")],
			],
		);
		expect(container.textContent).not.toContain("thought");
		await open(container.querySelector("[data-tool-call-id='a'] button"));
		await open(groups()[0]?.querySelector("button"));
		expect(container.querySelectorAll(".omp-step-thoughts-body")).toHaveLength(0);
	});

	it("lets the reads inside an intent group lead with their tool, as the group's other calls do", async () => {
		const read = (path: string) => ({ ...entry("read", { path }), intent: "Looking around" });
		await mount(
			[
				assistant([
					call("r1", "read", { path: "a.ts", __ompReadGroup: { path: "a.ts" } }, "Looking around"),
					call("r2", "read", { path: "b.ts", __ompReadGroup: { path: "b.ts" } }, "Looking around"),
					call("g", "grep", { pattern: "x" }, "Looking around"),
				]),
			],
			[
				["r1", read("a.ts")],
				["r2", read("b.ts")],
				["g", { ...entry("grep", { pattern: "x" }), intent: "Looking around" }],
			],
		);
		await open(groups()[0]?.querySelector("button"));
		await open(container.querySelector(".omp-read-group-header"));
		const body = container.querySelector(".omp-step-group-body");
		expect(body?.textContent).not.toContain("Looking around");
		expect([...(body?.querySelectorAll(".omp-tool-name") ?? [])].map(node => node.textContent)).toEqual([
			"Read",
			"Read",
			"Search",
		]);
	});

	it("says in words that a group's calls were interrupted or still run", async () => {
		await mount(
			[assistant([call("a", "bash", { command: "x" }, "Same"), call("b", "bash", { command: "x" }, "Same")])],
			[
				["a", bash("x")],
				["b", bash("x", "aborted")],
			],
		);
		expect(groups()[0]?.querySelector("button")?.textContent).toContain("Interrupted");
		useToolsStore.setState(toolEntriesState([["b", bash("x", "running")]]));
		await act(async () => {});
		expect(groups()[0]?.querySelector("button")?.textContent).toContain("Running");
	});
});
