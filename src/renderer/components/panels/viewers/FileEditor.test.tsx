/**
 * B2 (the review of 1 Dec 2026): the page reloads while the Files editor shows a conflict over an unsaved draft. The
 * draft lived only on a toast of the page that went, so the reloaded page showed the disk's text and nothing to
 * recover. Here the editor runs as the page runs it (its `pagehide`, the page's storage, `window.omp.fs`); the page
 * that goes is unmounted and a new one mounts over the same storage.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { IpcFsMutation } from "../../../../shared/ipc-types";
import { I18nProvider, translate } from "../../../lib/i18n";
import { useToastStore } from "../../../stores/toast";

// CodeMirror is not what this test is about: a button stands in for "the person typed", appending text.
vi.mock("../../common/TextEditor", async () => {
	const { createElement } = await import("react");
	return {
		TextEditor: (props: { value: string; onChange: (value: string) => void; ariaLabel: string }) =>
			createElement(
				"button",
				{ "data-fake-editor": props.value, onClick: () => props.onChange(`${props.value}, mine`), type: "button" },
				props.ariaLabel,
			),
	};
});

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
Object.assign(globals, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

const { createRoot } = await import("react-dom/client");
const { FileEditor } = await import("./FileEditor");

/** The page's storage, which a reload keeps. */
const storage = new Map<string, string>();
const disk = { content: "plan", mtimeMs: 1000 };
const writes: IpcFsMutation[] = [];

beforeEach(() => {
	storage.clear();
	writes.length = 0;
	Object.assign(disk, { content: "plan", mtimeMs: 1000 });
	vi.stubGlobal("localStorage", {
		getItem: (key: string) => storage.get(key) ?? null,
		setItem: (key: string, value: string) => void storage.set(key, value),
		removeItem: (key: string) => void storage.delete(key),
	});
	Object.assign(window, {
		omp: {
			fs: {
				stat: async () => ({ ok: true, mtimeMs: disk.mtimeMs, size: disk.content.length }),
				read: async () => ({
					ok: true,
					content: disk.content,
					truncated: false,
					binary: false,
					size: disk.content.length,
					version: `v:${disk.content}`,
				}),
				mutate: async (mutation: IpcFsMutation) => {
					writes.push(mutation);
					if (mutation.op !== "write") return { ok: false, error: "unexpected" };
					if (!mutation.force && mutation.expectedVersion !== `v:${disk.content}`)
						return { ok: false, code: "changed_on_disk", error: "changed" };
					disk.content = mutation.content;
					disk.mtimeMs += 10;
					return { ok: true, path: mutation.path, mtimeMs: disk.mtimeMs, version: `v:${disk.content}` };
				},
			},
		},
	});
});

afterEach(() => {
	vi.unstubAllGlobals();
	useToastStore.setState({ toasts: [] });
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
});

/** One page showing the editor for `notes.md`; `revision` is the panel's disk watch. */
async function page(): Promise<{ root: Root; container: HTMLElement; rerender(revision: number): Promise<void> }> {
	const container = document.createElement("div");
	document.body.appendChild(container);
	const root = createRoot(container as unknown as globalThis.Element);
	const render = async (revision: number) => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<FileEditor
						diskRevision={revision}
						kind="markdown"
						onDirtyChange={() => {}}
						onSaved={() => {}}
						path="notes.md"
						tabId={undefined}
					/>
				</I18nProvider>,
			),
		);
		await act(async () => {});
	};
	await render(0);
	return { root, container: container as unknown as HTMLElement, rerender: render };
}

const shown = (container: HTMLElement) =>
	container.querySelector("[data-fake-editor]")?.getAttribute("data-fake-editor") ?? null;
const conflictBar = (container: HTMLElement) =>
	container.textContent?.includes(translate("fileViewer.changedOnDisk")) ?? false;

it("brings the conflict's draft and its bar back on the page that loads after a reload", async () => {
	const first = await page();
	expect(shown(first.container)).toBe("plan");
	await act(async () => (first.container.querySelector("[data-fake-editor]") as HTMLElement | null)?.click());
	// Another editor writes the file; the panel's watch sees it.
	Object.assign(disk, { content: "plan, theirs", mtimeMs: 1007 });
	await first.rerender(1);
	expect(conflictBar(first.container)).toBe(true);
	// The page reloads: `pagehide`, then it is gone.
	window.dispatchEvent(new Event("pagehide"));
	await act(async () => first.root.unmount());
	expect(disk.content).toBe("plan, theirs");

	const reloaded = await page();
	expect(shown(reloaded.container)).toBe("plan, mine");
	expect(conflictBar(reloaded.container)).toBe(true);
	// No save went over the outside change on its own.
	expect(writes).toEqual([]);
	await act(async () => reloaded.root.unmount());
});
