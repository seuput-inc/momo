/**
 * The work card's head after the review of the Orca port (#69, 823b07c): Orca's run sentence from the calls themselves
 * (a lone finished command reads as itself; a device call is not a file edit), reads and searches in that sentence too,
 * a toggle whose accessible name starts with what it shows, durations floored from zero, and a goal headline kept from
 * the turn it belonged to.
 */
import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { useSubagentsStore } from "../../stores/subagents";
import { type ToolEntry, toolEntriesState, useToolsStore } from "../../stores/tools";
import { ExecutionGroup } from "./ExecutionGroup";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
	cancelAnimationFrame: (id: number) => clearTimeout(id),
});

let container: HTMLElement;
let root: Root;

function done(toolName: string, args: Record<string, unknown>, startTime: number, endTime: number): ToolEntry {
	return {
		toolName,
		args,
		status: "done",
		streamingArgs: "",
		result: { content: [{ type: "text", text: "ok" }] },
		isError: false,
		startTime,
		endTime,
	};
}

function card(ids: string[], live: boolean): ReactNode {
	return (
		<I18nProvider>
			<ExecutionGroup
				expanded={false}
				live={live}
				onExpandedChange={() => {}}
				stepCount={ids.length}
				toolCallIds={ids}
			>
				<div />
			</ExecutionGroup>
		</I18nProvider>
	);
}

async function mount(entries: [string, ToolEntry][], live = false): Promise<void> {
	useToolsStore.setState(toolEntriesState(entries));
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () =>
		root.render(
			card(
				entries.map(([id]) => id),
				live,
			),
		),
	);
}

// The head draws "🔧 N"; what those calls did is the count's tooltip.
const summary = () =>
	container
		.querySelector(".omp-summary-part[title]")
		?.getAttribute("title")
		?.replace(/^\d+ tools? · /, "");
const narrative = () => container.querySelector(".omp-work-narrative")?.textContent;
const label = () => container.querySelector(".omp-execution-group-header")?.getAttribute("aria-label") ?? "";

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	useToolsStore.getState().reset();
	useMessagesStore.getState().reset();
	useSubagentsStore.getState().reset();
	useSessionStore.setState({ goal: null });
});

describe("work card head (review of #69)", () => {
	it("names a lone finished command by its command, as Orca does", async () => {
		await mount([["s", done("bash", { command: "git status --short" }, 1_000, 2_000)]]);
		expect(summary()).toBe("git status --short");
	});

	it("does not count a device call written to xd:// as a file edit", async () => {
		await mount([
			["l", done("write", { path: "xd://lsp", content: '{"action":"references"}' }, 1_000, 2_000)],
			["b", done("bash", { command: "bun test" }, 2_000, 3_000)],
		]);
		expect(summary()).not.toContain("Edited");
		expect(summary()).toBe("Searched 1 time and ran 1 command");
	});

	it("says a run of reads and searches in Orca's sentence, in first-use order", async () => {
		await mount([
			["g", done("grep", { pattern: "x" }, 1_000, 1_100)],
			["r1", done("read", { path: "a.ts" }, 1_200, 1_300)],
			["r2", done("read", { path: "b.ts" }, 1_400, 1_500)],
		]);
		expect(summary()).toBe("Searched 1 time and read 2 files");
	});

	it("starts the toggle's accessible name with the count it shows, then what the calls did", async () => {
		await mount([
			["r", done("read", { path: "a.ts" }, 1_000, 2_000)],
			["b", done("bash", { command: "bun test" }, 2_000, 3_000)],
		]);
		expect(summary()).toBe("Read 1 file and ran 1 command");
		expect(label()).toMatch(/^2 tools · Read 1 file and ran 1 command\. /);
	});

	it("floors a finished run's time from zero, as Orca's turn status does", async () => {
		await mount([["b", done("bash", { command: "true" }, 1_000, 1_100)]]);
		expect(narrative()).toBe("Worked for 0s");
	});

	it("keeps the goal of the turn it worked under once it finishes, and never heads an old card with a later goal", async () => {
		useSessionStore.setState({ goal: { objective: "Ship the release" } });
		await mount(
			[["b", { ...done("bash", { command: "bun run build" }, 1_000, 2_000), status: "running", endTime: null }]],
			true,
		);
		await act(async () => {
			useToolsStore.setState(toolEntriesState([["b", done("bash", { command: "bun run build" }, 1_000, 2_000)]]));
			root.render(card(["b"], false));
		});
		expect(narrative()).toBe("Ship the release");
		await act(async () => root.unmount());
		container.remove();

		await mount([["old", done("bash", { command: "ls" }, 1_000, 2_000)]]);
		expect(narrative()).toBe("Worked for 1s");
	});

	it("uses Orca's words for one browser use, one plan update and listed directories", async () => {
		await mount([
			["b", done("browser", { action: "open", url: "https://example.com" }, 1_000, 1_100)],
			["t", done("todo", { op: "list" }, 1_200, 1_300)],
			["l1", done("ls", { path: "src" }, 1_400, 1_500)],
			["l2", done("ls", { path: "e2e" }, 1_600, 1_700)],
		]);
		expect(summary()).toBe("Used the browser, updated the plan, and listed 2 directories");
	});

	it("heads a reopened card with the goal its transcript says the turn worked under", async () => {
		useToolsStore.setState(toolEntriesState([["p", done("bash", { command: "pwd" }, 1_000, 2_000)]]));
		container = document.createElement("div") as unknown as HTMLElement;
		document.body.appendChild(container as never);
		root = createRoot(container as unknown as Element);
		await act(async () =>
			root.render(
				<I18nProvider>
					<ExecutionGroup
						expanded={false}
						onExpandedChange={() => {}}
						stepCount={1}
						toolCallIds={["p"]}
						turnGoal="Ship release"
					>
						<div />
					</ExecutionGroup>
				</I18nProvider>,
			),
		);
		expect(narrative()).toBe("Ship release");
	});
});
