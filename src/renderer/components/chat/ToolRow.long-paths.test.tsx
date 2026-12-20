import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { useSessionStore } from "../../stores/session";
import { type ToolEntry, toolEntriesState, useToolsStore } from "../../stores/tools";

/**
 * A work run's opened steps never push the conversation sideways (#195): a tool row whose name, path, command or
 * error is longer than the pane clips inside the row, and the whole text stays in the row's tooltip.
 */
const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
Object.assign(window, {
	requestAnimationFrame: () => 0,
	cancelAnimationFrame: () => {},
	omp: { rpc: { command: async () => ({ success: true, data: { messages: [] } }) } },
	matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
});
// React DOM must initialize only after the linkedom browser globals exist.
const { createRoot } = await import("react-dom/client");
const { ToolCard } = await import("../tools/ToolCard");
const { LiveStepPeek } = await import("./LiveStepPeek");

/** The owner's report: a relative path with spaces, deep enough to cross any pane. */
const LONG_PATH =
	"../../../../../../Users/someone/Library/Application Support/momo/accounts/antigravity/acc_3f7d6f226980a2585fb7/.gemini/antigravity-cli/mcp/momo/momo_schedule.json";
const PATH_NAMED_TOOL = `File ${LONG_PATH}`;
const LONG_MCP_TOOL = "mcp__momo_schedule_with_an_extremely_long_server_and_tool_name_that_keeps_going_past_the_edge";

let root: Root;
let container: HTMLElement;

const entry = (toolName: string, args: Record<string, unknown>, patch: Partial<ToolEntry> = {}): ToolEntry => ({
	toolName,
	args,
	streamingArgs: "",
	result: { content: [{ type: "text", text: `Invalid arguments for ${toolName}: ${LONG_PATH}` }] },
	isError: false,
	status: "done",
	startTime: 1,
	endTime: 2,
	...patch,
});

async function show(entries: Array<readonly [string, ToolEntry]>, node: ReactNode) {
	await act(async () => useToolsStore.setState(toolEntriesState(entries)));
	await act(async () => root.render(<I18nProvider>{node}</I18nProvider>));
}

function card(id: string, toolName: string, args: Record<string, unknown>) {
	return <ToolCard key={id} toolCallId={id} toolName={toolName} args={args} />;
}

const classesOf = (element: Element | null | undefined) => element?.getAttribute("class")?.split(/\s+/) ?? [];
const row = (id: string) => container.querySelector(`[data-tool-call-id="${id}"]`);
/** Every text slot of a row clips its own text: it may shrink below its content and hides what does not fit. */
function expectClips(element: Element | null | undefined) {
	expect(element).toBeTruthy();
	expect(classesOf(element)).toEqual(expect.arrayContaining(["min-w-0", "truncate"]));
}

beforeEach(() => {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
});
afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	useToolsStore.getState().reset();
	useSessionStore.getState().reset();
	vi.restoreAllMocks();
});

describe("tool rows with long text", () => {
	it("keeps the row a clipping flex line that may shrink inside the run", async () => {
		await show([["read", entry("read", { path: LONG_PATH })]], card("read", "read", { path: LONG_PATH }));
		const header = row("read")?.querySelector(".omp-tool-header");
		expect(classesOf(row("read"))).toContain("min-w-0");
		expect(classesOf(header)).toEqual(expect.arrayContaining(["flex", "w-full", "min-w-0"]));
		// The time and state never shrink; the words before them do.
		expect(classesOf(header?.querySelector(".omp-tool-meta"))).toContain("shrink-0");
	});

	it("clips a long relative path with spaces and keeps the whole path in its tooltip", async () => {
		await show([["read", entry("read", { path: LONG_PATH })]], card("read", "read", { path: LONG_PATH }));
		const target = row("read")?.querySelector(".omp-tool-summary");
		expectClips(target);
		expect(target?.getAttribute("title")).toBe(LONG_PATH);
		expect(target?.querySelector(".omp-tool-path-name")?.textContent).toBe("momo_schedule.json");
	});

	it("clips a tool whose own name carries the path, its target beside it", async () => {
		await show(
			[["named", entry(PATH_NAMED_TOOL, { path: LONG_PATH }, { isError: true, status: "error" })]],
			card("named", PATH_NAMED_TOOL, { path: LONG_PATH }),
		);
		const name = row("named")?.querySelector(".omp-tool-name");
		expectClips(name);
		// Beside a target the name keeps its width but never takes the whole row.
		expect(classesOf(name)).toEqual(expect.arrayContaining(["shrink-0", "max-w-[60%]"]));
		expect(name?.getAttribute("title")).toBe(PATH_NAMED_TOOL);
		expect(name?.textContent).toBe(PATH_NAMED_TOOL);
	});

	it.each([
		["/Users/someone/work/repo", LONG_PATH, LONG_PATH.slice(LONG_PATH.indexOf("/Users/"))],
		["/Users/someone/work/repo", "/Users/someone/work/repo/src/index.ts", "src/index.ts"],
		["C:\\work\\repo", "..\\repo-other\\file.txt", "C:/work/repo-other/file.txt"],
	])("uses the workspace %s to display a provider file title", async (cwd, path, expected) => {
		useSessionStore.setState({ cwd });
		const name = `File ${path}`;
		await show([["file", entry(name, {})]], card("file", name, {}));
		expect(row("file")?.querySelector(".omp-tool-name")?.textContent).toBe("File");
		expect(row("file")?.querySelector(".omp-tool-summary")?.getAttribute("title")).toBe(expected);
	});

	it("clips a long MCP tool name with no target and shows its full name on hover", async () => {
		await show(
			[["mcp", entry(LONG_MCP_TOOL, {}, { isError: true, status: "error" })]],
			card("mcp", LONG_MCP_TOOL, {}),
		);
		const name = row("mcp")?.querySelector(".omp-tool-name");
		expectClips(name);
		// Alone on its row the name may shrink to whatever the state and the time leave it.
		expect(classesOf(name)).not.toContain("shrink-0");
		expect(name?.getAttribute("title")).toBe(
			"momo / schedule_with_an_extremely_long_server_and_tool_name_that_keeps_going_past_the_edge",
		);
	});

	it("clips a long command on the row", async () => {
		const command = `cat "${LONG_PATH}" && ls -la "${LONG_PATH}"`;
		await show([["bash", entry("bash", { command })]], card("bash", "bash", { command }));
		expectClips(row("bash")?.querySelector(".omp-tool-summary"));
	});

	it("shows a provider file title once above the live arguments, retaining the step clock", async () => {
		useSessionStore.setState({ cwd: "C:\\work" });
		const args = { Path: "C:\\work\\MEMORY.md", Replacement: "new\ntext" };
		await show(
			[["file", entry("File MEMORY.md", args, { status: "running", result: undefined, endTime: null })]],
			<LiveStepPeek thinkingLive={false} toolCallIds={["file"]} />,
		);
		expect(container.querySelector(".omp-work-narrative")?.textContent).toBe("File MEMORY.md");
		const heading = container.querySelector(".omp-live-work-heading");
		expect(heading?.textContent).toContain("Arguments");
		expect(heading?.textContent).not.toContain("MEMORY.md");
		expect(heading?.querySelector(".omp-work-clock")).toBeTruthy();
		expect(container.querySelector("[data-path-text]")?.textContent).toBe(args.Path);
	});

	it("clips a long live step heading when the narrative states a distinct intent", async () => {
		await show(
			[
				[
					"live",
					entry(
						PATH_NAMED_TOOL,
						{ path: LONG_PATH },
						{ intent: "Checking settings", status: "running", result: undefined, endTime: null },
					),
				],
			],
			<LiveStepPeek thinkingLive={false} toolCallIds={["live"]} />,
		);
		const heading = container.querySelector(".omp-live-work-heading .omp-live-work-label");
		expectClips(heading);
		expect(heading?.getAttribute("title")).toBe(PATH_NAMED_TOOL);
	});
});
