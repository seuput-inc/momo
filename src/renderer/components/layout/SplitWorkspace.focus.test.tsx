/**
 * Crossing between the split and one pane draws the panes anew (`useComposerKeptAcross` in SplitWorkspace.tsx): the
 * composer the person was typing in gets its focus and selection back in the same tab's new field.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useComposerKeptAcross } from "./SplitWorkspace";

const { document, window, HTMLElement, HTMLTextAreaElement } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.HTMLElement = HTMLElement;
globals.HTMLTextAreaElement = HTMLTextAreaElement;
globals.CSS ??= { escape: (value: string) => value };
globals.IS_REACT_ACT_ENVIRONMENT = true;

let focused: Element | null = null;
Object.defineProperty(document, "activeElement", { configurable: true, get: () => focused });
const focusSpy = vi.fn(function (this: Element) {
	focused = this;
});
const selectSpy = vi.fn();
Object.assign(HTMLTextAreaElement.prototype, { focus: focusSpy, setSelectionRange: selectSpy });

/** The split's panes as two columns, or one pane under a switcher: the field is drawn anew either way. */
function Workspace({ single }: { single: boolean }) {
	useComposerKeptAcross(single, "b");
	const pane = (tabId: string) => (
		<section className="omp-session-pane" data-tab-id={tabId} key={tabId}>
			<textarea data-composer-input="" defaultValue="draft" />
		</section>
	);
	return single ? (
		<main className="omp-split-workspace" data-one>
			<nav />
			{pane("b")}
		</main>
	) : (
		<div className="omp-split-workspace" data-split>
			{pane("a")}
			<div data-divider="" role="separator" tabIndex={0} />
			{pane("b")}
		</div>
	);
}

let root: Root | null = null;
afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	focused = null;
	focusSpy.mockClear();
	selectSpy.mockClear();
});

describe("useComposerKeptAcross", () => {
	it("gives the composer its focus and selection back across 640 → 639 px and back", async () => {
		const host = document.createElement("div");
		document.body.appendChild(host);
		root = createRoot(host as unknown as Element);
		await act(async () => root?.render(<Workspace single={false} />));
		const field = document.querySelector('[data-tab-id="b"] textarea') as unknown as HTMLTextAreaElement;
		focused = field as unknown as Element;
		Object.defineProperties(field, {
			selectionStart: { value: 2 },
			selectionEnd: { value: 4 },
			selectionDirection: { value: "forward" },
		});
		await act(async () => root?.render(<Workspace single />));
		const fresh = document.querySelector('[data-tab-id="b"] textarea');
		expect(fresh).not.toBe(field);
		expect(focused).toBe(fresh);
		expect(selectSpy).toHaveBeenLastCalledWith(2, 4, "forward");
		// And back to the split: the same again.
		Object.defineProperties(fresh as object, {
			selectionStart: { value: 1 },
			selectionEnd: { value: 1 },
			selectionDirection: { value: "none" },
		});
		await act(async () => root?.render(<Workspace single={false} />));
		expect(focused).toBe(document.querySelector('[data-tab-id="b"] textarea'));
		expect(selectSpy).toHaveBeenLastCalledWith(1, 1, "none");
	});

	it("gives the shown tab's composer the focus a divider had when the split folds (the review's 800 px drag)", async () => {
		const host = document.createElement("div");
		document.body.appendChild(host);
		root = createRoot(host as unknown as Element);
		await act(async () => root?.render(<Workspace single={false} />));
		const divider = document.querySelector("[data-divider]");
		focused = divider;
		await act(async () => root?.render(<Workspace single />));
		// The divider is gone with the split: the focus goes to the composer, never to the body.
		expect(focusSpy).toHaveBeenCalled();
		expect(focused).toBe(document.querySelector('[data-tab-id="b"] textarea'));
		expect(selectSpy).not.toHaveBeenCalled();
	});

	it("moves no focus when the composer did not have it", async () => {
		const host = document.createElement("div");
		document.body.appendChild(host);
		root = createRoot(host as unknown as Element);
		await act(async () => root?.render(<Workspace single={false} />));
		await act(async () => root?.render(<Workspace single />));
		expect(focusSpy).not.toHaveBeenCalled();
	});
});
