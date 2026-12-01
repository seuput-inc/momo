/**
 * The notebook in Edit: a cell runs in the tab's kernel, its outputs replace the old ones and go into the text the
 * editor saves, Interrupt reaches the kernel, and the kernel stops when the view goes. A tab without a kernel (a
 * paired host's) says so and runs nothing.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { FS_WRITE_MAX_BYTES } from "../../../../shared/ipc-types";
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

async function mount(
	tabId: string | undefined,
	onChange = vi.fn(),
	{ text = NOTEBOOK, generation = 1 }: { text?: string; generation?: number } = {},
): Promise<void> {
	root ??= createRoot(document.body as unknown as Element);
	await act(async () =>
		root?.render(
			<I18nProvider>
				<NotebookEditor
					fallback={null}
					generation={generation}
					onChange={onChange}
					onSave={() => {}}
					path="nb/a.ipynb"
					tabId={tabId}
					text={text}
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

	it("writes the notebook's text once for a poll's many frames", async () => {
		const onChange = vi.fn();
		await mount("tab-1", onChange);
		await press("Run cell");
		await answer("ready");
		onChange.mockClear();
		const frames = Array.from({ length: 200 }, (_, i) => ({
			type: "stream",
			run: 1,
			content: { name: "stdout", text: `${i}\n` },
		}));
		await answer("ready", frames);
		expect(onChange).toHaveBeenCalledTimes(1);
		const saved = JSON.parse(onChange.mock.calls[0]?.[0] ?? "{}");
		expect(saved.cells[0].outputs[0].text).toHaveLength(200);
		expect(document.body.querySelector('[data-cell-output="text"]')?.textContent?.endsWith("199\n")).toBe(true);
	});

	it("keeps a cell that prints without end inside what one save can write, and the cells as typed", async () => {
		const onChange = vi.fn();
		await mount("tab-1", onChange);
		await press("Run cell");
		await answer("ready");
		const chunk = (i: number) => ({
			type: "stream",
			run: 1,
			content: { name: "stdout", text: `${i} ${"x".repeat(9_990)}\n` },
		});
		// 2.5 MB of output in one poll, then more after the cut.
		await answer(
			"ready",
			Array.from({ length: 250 }, (_, i) => chunk(i)),
		);
		const text: string = onChange.mock.calls.at(-1)?.[0] ?? "";
		expect(new TextEncoder().encode(text).byteLength).toBeLessThanOrEqual(FS_WRITE_MAX_BYTES);
		const saved = JSON.parse(text);
		expect(saved.cells[0].source).toEqual(["print('old')"]);
		expect(saved.cells[1]).toEqual({ cell_type: "markdown", metadata: {}, source: ["# Notes"] });
		expect(saved.cells[0].outputs.at(-1)).toMatchObject({ output_type: "stream", name: "stderr" });
		onChange.mockClear();
		await answer("ready", [chunk(250), { type: "done", run: 1, status: "ok", execution_count: 2 }]);
		const after = JSON.parse(onChange.mock.calls.at(-1)?.[0] ?? "{}");
		expect(after.cells[0].execution_count).toBe(2);
		expect(after.cells[0].outputs).toEqual(saved.cells[0].outputs);
	});

	it.each([
		["stream", { type: "stream", run: 1, content: { name: "stdout", text: "x".repeat(2_500_000) } }],
		[
			"display_data",
			{ type: "display_data", run: 1, content: { data: { "image/png": "A".repeat(2_500_000) }, metadata: {} } },
		],
		[
			"execute_result",
			{
				type: "execute_result",
				run: 1,
				content: { data: { "text/plain": "한".repeat(800_000) }, metadata: {}, execution_count: 2 },
			},
		],
		["error", { type: "error", run: 1, content: { ename: "E", evalue: "", traceback: ["t".repeat(2_500_000)] } }],
	])("cuts a run's %s past the limit that ends in the same poll", async (_kind, frame) => {
		const onChange = vi.fn();
		await mount("tab-1", onChange);
		await press("Run cell");
		await answer("ready");
		await answer("ready", [frame, { type: "done", run: 1, status: "ok", execution_count: 2 }]);
		const text: string = onChange.mock.calls.at(-1)?.[0] ?? "";
		expect(new TextEncoder().encode(text).byteLength).toBeLessThanOrEqual(FS_WRITE_MAX_BYTES);
		const saved = JSON.parse(text);
		expect(saved.cells[0]).toMatchObject({ source: ["print('old')"], execution_count: 2 });
		expect(saved.cells[0].outputs.at(-1)).toMatchObject({ output_type: "stream", name: "stderr" });
		expect(saved.cells[1]).toEqual({ cell_type: "markdown", metadata: {}, source: ["# Notes"] });
	});

	it("leaves the draft alone when a run's frames come for a cell the disk's version replaced", async () => {
		const onChange = vi.fn();
		await mount("tab-1", onChange);
		await press("Run cell");
		await answer("ready");
		// The disk's version, written as Jupyter's own indent would not be, loads while the cell still runs.
		const disk = JSON.stringify(JSON.parse(NOTEBOOK), null, 2);
		await mount("tab-1", onChange, { text: disk, generation: 2 });
		onChange.mockClear();
		await answer("ready", [
			{ type: "stream", run: 1, content: { name: "stdout", text: "late\n" } },
			{ type: "done", run: 1, status: "ok", execution_count: 2 },
		]);
		expect(onChange).not.toHaveBeenCalled();
		expect(document.body.querySelector('[data-cell-output="text"]')).toBeNull();
	});

	it("takes the disk's version in place and keeps the kernel", async () => {
		await mount("tab-1");
		await press("Run cell");
		await answer("ready");
		await answer("ready", [{ type: "done", run: 1, status: "ok", execution_count: 1 }]);
		const disk = JSON.stringify({
			cells: [{ cell_type: "code", execution_count: null, metadata: {}, source: "print('disk')", outputs: [] }],
			metadata: {},
			nbformat: 4,
			nbformat_minor: 4,
		});
		await mount("tab-1", vi.fn(), { text: disk, generation: 2 });
		expect(document.body.querySelectorAll("[data-cell]")).toHaveLength(1);
		await press("Run cell");
		expect(calls.some(call => call.action === "stop")).toBe(false);
		expect(calls.filter(call => call.action === "start")).toHaveLength(1);
		expect(calls.filter(call => call.action === "execute").at(-1)).toMatchObject({ run: 2, code: "print('disk')" });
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
