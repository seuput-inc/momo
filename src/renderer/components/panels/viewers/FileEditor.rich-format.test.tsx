/**
 * The Files editor's Rich view and formatter (#77 unit 11): the one draft, save and time check shared by both views;
 * no byte changed by switching views; the formatter's allowance asked before any run; a failed formatter that
 * leaves the draft and the file as they were. linkedom harness; `window.omp.fs` is a per-test fake.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
	IpcFsFormatRequest,
	IpcFsFormatResult,
	IpcFsMutateResult,
	IpcFsMutation,
} from "../../../../shared/ipc-types";
import { I18nProvider } from "../../../lib/i18n";
import { useToastStore } from "../../../stores/toast";
import { FileEditor } from "./FileEditor";

// CodeMirror cannot mount in linkedom: the Source view's field is a plain stand-in that reports edits and takes a
// formatter's text through the same handle.
vi.mock("../../common/TextEditor", () => ({
	TextEditor: ({
		value,
		onChange,
		handle,
	}: {
		value: string;
		onChange: (value: string) => void;
		handle?: { current: { replace(text: string): string } | null };
	}) => {
		if (handle)
			handle.current = {
				replace: text => {
					onChange(text);
					return text;
				},
			};
		return <pre data-source-editor>{value}</pre>;
	},
}));

const { document, window, Event, HTMLElement, Element, Node, MutationObserver } =
	parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Element = Element;
globals.Node = Node;
globals.MutationObserver = MutationObserver;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);
const ompWindow = window as unknown as { omp?: unknown };

/** CRLF, a table with `<br>`, a task list, a fence: what a re-written file would change. */
const FILE =
	"# Notes\r\n\r\n| a | b |\r\n|:--|--:|\r\n| x<br>y |  |\r\n\r\n* [ ] open\r\n+ [X] done\r\n\r\n```js\r\nlet a;\r\n```\r\n";
const MTIME = 1_762_920_000_123.456;
const DIGEST = "d".repeat(64);

let container: HTMLElement;
let root: Root | null = null;

async function settle(): Promise<void> {
	for (let i = 0; i < 4; i++) {
		await act(async () => {
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		});
	}
}

type FormatFn = (request: IpcFsFormatRequest) => Promise<IpcFsFormatResult>;

function install(format: FormatFn) {
	const mutate = vi.fn(
		async (_mutation: IpcFsMutation): Promise<IpcFsMutateResult> => ({
			ok: true,
			path: "README.md",
			mtimeMs: MTIME + 1,
			version: "v2",
		}),
	);
	const formatSpy = vi.fn(format);
	ompWindow.omp = {
		fs: {
			stat: vi.fn(async () => ({ ok: true, mtimeMs: MTIME, size: FILE.length })),
			read: vi.fn(async () => ({
				ok: true,
				content: FILE,
				truncated: false,
				binary: false,
				size: FILE.length,
				version: "v1",
			})),
			mutate,
			format: formatSpy,
		},
	};
	return { mutate, format: formatSpy };
}

const notConfigured: FormatFn = async () => ({
	ok: true,
	action: "inspect",
	configured: false,
	trusted: false,
	onSave: false,
});

async function mount(onDirty = vi.fn()): Promise<{ onDirty: typeof onDirty }> {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container);
	root = createRoot(container);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<FileEditor
					diskRevision={0}
					kind="markdown"
					onDirtyChange={onDirty}
					onSaved={() => {}}
					path="README.md"
					tabId="tab-1"
				/>
			</I18nProvider>,
		);
	});
	await settle();
	return { onDirty };
}

function find(selector: string): HTMLElement {
	const found = container.querySelector(selector) as HTMLElement | null;
	if (!found) throw new Error(`no ${selector} in ${container.innerHTML.slice(0, 400)}`);
	return found;
}

async function click(selector: string): Promise<void> {
	const target = find(selector);
	await act(async () => {
		target.dispatchEvent(new Event("click", { bubbles: true }));
	});
	await settle();
}

/** Opens the Rich view, whose editor is its own lazy chunk: a cold import can outlast `settle`, so wait for it. */
async function showRich(): Promise<void> {
	await click('[data-editor-view="rich"]');
	for (let i = 0; i < 200 && !container.querySelector("[data-rich-markdown]"); i++) await settle();
}

function button(label: string): HTMLElement {
	const found = [...container.querySelectorAll("button")].find(each => each.textContent?.includes(label));
	if (!found) throw new Error(`no button ${label}`);
	return found as HTMLElement;
}

async function press(label: string): Promise<void> {
	const target = button(label);
	await act(async () => {
		target.dispatchEvent(new Event("click", { bubbles: true }));
	});
	await settle();
}

const status = () => find("[data-editor-status]").textContent;

afterEach(async () => {
	if (root) {
		const mounted = root;
		await act(async () => mounted.unmount());
		root = null;
	}
	container?.remove();
	delete ompWindow.omp;
	useToastStore.setState({ toasts: [] });
});

describe("the Files editor's Rich view", () => {
	it("switches between Source and Rich without changing a byte", async () => {
		const fs = install(notConfigured);
		const { onDirty } = await mount();
		await showRich();
		expect(container.querySelector("[data-rich-markdown]")).not.toBeNull();
		expect(container.querySelectorAll("[data-rich-block=table]").length).toBe(1);
		expect(
			container.querySelectorAll('[data-rich-block] [contenteditable="true"], [data-rich-run]').length,
		).toBeGreaterThan(3);
		await click('[data-editor-view="source"]');
		await showRich();
		expect(status()).toBe("Saved");
		expect(onDirty).not.toHaveBeenCalledWith(true);
		expect(fs.mutate).not.toHaveBeenCalled();
	});

	it("saves a Rich edit through the one write with the time the editor loaded", async () => {
		const fs = install(notConfigured);
		await mount();
		await showRich();
		const box = container.querySelector('[data-rich-item] input[type="checkbox"]') as HTMLInputElement;
		await act(async () => {
			box.dispatchEvent(new Event("click", { bubbles: true }));
		});
		await settle();
		expect(status()).toBe("Unsaved");
		await press("Save");
		expect(fs.mutate).toHaveBeenCalledTimes(1);
		expect(fs.mutate.mock.calls[0]?.[0]).toEqual({
			op: "write",
			path: "README.md",
			content: FILE.replace("* [ ] open", "* [x] open"),
			expectedMtimeMs: MTIME,
			expectedVersion: "v1",
		});
		expect(status()).toBe("Saved");
	});
});

describe("the Files editor's formatter", () => {
	it("asks before a repository's command runs, then puts its text in the draft without saving", async () => {
		const asked: IpcFsFormatRequest[] = [];
		let trusted = false;
		const fs = install(async request => {
			asked.push(request);
			if (request.action === "inspect")
				return {
					ok: true,
					action: "inspect",
					configured: true,
					command: ["prettier", "{file}"],
					digest: DIGEST,
					trusted,
					onSave: false,
				};
			if (request.action === "trust") {
				trusted = true;
				return { ok: true, action: "trust" };
			}
			return {
				ok: true,
				action: "format",
				content: request.content.replace("# Notes", "# NOTES"),
				changed: true,
				formatter: "prettier",
			};
		});
		await mount();
		await showRich();
		await click("[data-editor-format]");
		expect(asked.map(each => each.action)).toEqual(["inspect"]);
		expect(find("[data-format-command]").textContent).toBe("prettier {file}");
		await press("Allow and format");
		expect(asked.map(each => each.action)).toEqual(["inspect", "trust", "format"]);
		expect(asked[1]).toEqual({ action: "trust", path: "README.md", digest: DIGEST });
		expect(asked[2]).toEqual({ action: "format", path: "README.md", digest: DIGEST, content: FILE });
		expect(status()).toBe("Unsaved");
		expect(fs.mutate).not.toHaveBeenCalled();
		await press("Save");
		expect(fs.mutate.mock.calls[0]?.[0]).toMatchObject({ content: FILE.replace("# Notes", "# NOTES") });
	});

	it("keeps the draft and the file when the formatter fails or times out", async () => {
		for (const code of ["timeout", "failed", "bad_output", "too_large"] as const) {
			const fs = install(async request =>
				request.action === "inspect"
					? {
							ok: true,
							action: "inspect",
							configured: true,
							command: ["fmt"],
							digest: DIGEST,
							trusted: true,
							onSave: false,
						}
					: { ok: false, code, error: `fmt: ${code}` },
			);
			await mount();
			await click("[data-editor-format]");
			expect(status(), code).toBe("Saved");
			expect(fs.mutate).not.toHaveBeenCalled();
			expect(useToastStore.getState().toasts.at(-1)?.title).toBe("Couldn't format the file");
			await act(async () => root?.unmount());
			root = null;
			container.remove();
			useToastStore.setState({ toasts: [] });
		}
	});

	it("saves the text as it is when format-on-save fails", async () => {
		const fs = install(async request =>
			request.action === "inspect"
				? {
						ok: true,
						action: "inspect",
						configured: true,
						command: ["fmt"],
						digest: DIGEST,
						trusted: true,
						onSave: true,
					}
				: { ok: false, code: "timeout", error: "fmt did not finish in 10 s" },
		);
		await mount();
		await showRich();
		const box = container.querySelector('[data-rich-item] input[type="checkbox"]') as HTMLInputElement;
		await act(async () => {
			box.dispatchEvent(new Event("click", { bubbles: true }));
		});
		await settle();
		await press("Save");
		expect(fs.format.mock.calls.map(call => call[0].action)).toEqual(["inspect", "format"]);
		expect(fs.mutate.mock.calls[0]?.[0]).toMatchObject({ content: FILE.replace("* [ ] open", "* [x] open") });
		expect(useToastStore.getState().toasts.at(-1)?.title).toBe("Saved without formatting");
	});
});
