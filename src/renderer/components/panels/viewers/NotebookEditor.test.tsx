/**
 * The notebook in Edit: a cell runs in the tab's kernel, its outputs replace the old ones and go into the text the
 * editor saves, Interrupt reaches the kernel, and the kernel stops when the view goes. A tab without a kernel (a
 * paired host's) says so and runs nothing.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { NotebookOperation, NotebookResult } from "../../../../shared/notebook-types";
import { I18nProvider } from "../../../lib/i18n";
import { NotebookEditor } from "./NotebookEditor";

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

const ID = "nb-000000000000000000000001";
const NOTEBOOK = JSON.stringify({
	cells: [
		{ cell_type: "code", execution_count: 1, metadata: {}, source: "print('old')", outputs: [] },
		{ cell_type: "markdown", metadata: {}, source: "# Notes" },
	],
	metadata: { language_info: { name: "python" } },
	nbformat: 4,
	nbformat_minor: 4,
});

const calls: NotebookOperation[] = [];
const polls: Array<(result: NotebookResult) => void> = [];
const request = vi.fn(async (_tab: string, operation: NotebookOperation): Promise<NotebookResult> => {
	calls.push(operation);
	if (operation.action === "start") return { ok: true, id: ID, python: "/usr/bin/python3" };
	if (operation.action === "poll") return new Promise(resolve => polls.push(resolve));
	return { ok: true };
});
Object.assign(window as unknown as Record<string, unknown>, {
	omp: { notebook: { request }, prefs: { get: async () => undefined } },
});

let root: Root | null = null;
async function settle(): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}

async function answer(state: string, frames: unknown[] = []): Promise<void> {
	while (polls.length === 0) await settle();
	await act(async () =>
		polls.shift()?.({
			ok: true,
			state: state as never,
			python: "/p",
			frames: frames as never,
			next: frames.length,
			lost: false,
		}),
	);
	await settle();
}

async function mount(tabId: string | undefined, onChange = vi.fn()): Promise<void> {
	root = createRoot(document.body as unknown as Element);
	await act(async () =>
		root?.render(
			<I18nProvider>
				<NotebookEditor
					fallback={null}
					onChange={onChange}
					onSave={() => {}}
					path="nb/a.ipynb"
					tabId={tabId}
					text={NOTEBOOK}
				/>
			</I18nProvider>,
		),
	);
	await settle();
}

async function press(label: string): Promise<void> {
	const button = [...document.body.querySelectorAll("button")].find(
		candidate => candidate.getAttribute("aria-label") === label || candidate.textContent === label,
	);
	if (!button) throw new Error(`no button ${label}`);
	await act(async () => button.dispatchEvent(new Event("click", { bubbles: true })));
	await settle();
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	document.body.innerHTML = "";
	calls.length = 0;
	polls.length = 0;
	request.mockClear();
});

describe("NotebookEditor", () => {
	it("runs a cell, shows its output, writes it into the notebook and stops the kernel on close", async () => {
		const onChange = vi.fn();
		await mount("tab-1", onChange);
		await press("Run cell");
		expect(calls[0]).toEqual({ action: "start", path: "nb/a.ipynb" });
		expect(request.mock.calls[0]?.[0]).toBe("tab-1");
		await answer("ready");
		expect(calls.find(call => call.action === "execute")).toEqual({
			action: "execute",
			id: ID,
			run: 1,
			code: "print('old')",
		});
		expect(document.body.querySelector("[data-cell-count]")?.textContent).toBe("In [*]");
		await answer("ready", [
			{ type: "stream", run: 1, content: { name: "stdout", text: "new\n" } },
			{ type: "done", run: 1, status: "ok", execution_count: 2 },
		]);
		expect(document.body.querySelector('[data-cell-output="text"]')?.textContent).toBe("new\n");
		expect(document.body.querySelector("[data-cell-count]")?.textContent).toBe("In [2]");
		const saved = JSON.parse(onChange.mock.calls.at(-1)?.[0] ?? "{}");
		expect(saved.cells[0]).toMatchObject({
			execution_count: 2,
			outputs: [{ output_type: "stream", name: "stdout", text: ["new\n"] }],
		});

		await act(async () => root?.unmount());
		root = null;
		await settle();
		expect(calls.at(-1)).toEqual({ action: "stop", id: ID });
	});

	it("sends Interrupt to the kernel for the cell running", async () => {
		await mount("tab-1");
		await press("Run cell");
		await answer("ready");
		await press("Interrupt");
		expect(calls.at(-1)).toEqual({ action: "interrupt", id: ID });
	});

	it("runs nothing in a tab with no kernel and says so", async () => {
		await mount(undefined);
		expect(document.body.textContent).toContain("Cells run only in a notebook of a tab on this computer.");
		expect(
			[...document.body.querySelectorAll("button")]
				.find(button => button.getAttribute("aria-label") === "Run cell")
				?.hasAttribute("disabled"),
		).toBe(true);
		expect(request).not.toHaveBeenCalled();
	});
});
