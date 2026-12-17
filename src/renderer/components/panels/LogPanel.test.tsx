/**
 * The log toolbar's count says what it counts, and an empty log shows only its
 * waiting state, not a bare "0". An open panel follows the live lines; the
 * window's last panel to close stops them.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, expect, it } from "vitest";
import type { LogBatch } from "../../../shared/ipc-types";
import { I18nProvider } from "../../lib/i18n";
import { LogPanel } from "./LogPanel";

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

let root: Root | null = null;

afterEach(async () => {
	if (root) await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
});

type Follow = { follow?: boolean } | undefined;

async function mount(
	snapshot: LogBatch,
	asked: Follow[] = [],
	listeners: Set<(batch: LogBatch) => void> = new Set(),
	panels = 1,
): Promise<HTMLElement> {
	Object.assign(window, {
		omp: {
			runtime: {
				logSnapshot: async (options?: Follow) => {
					asked.push(options);
					return options?.follow === false ? { lines: [], nextSequence: 0 } : snapshot;
				},
			},
			events: {
				onLogBatch: (listener: (batch: LogBatch) => void) => {
					listeners.add(listener);
					return () => listeners.delete(listener);
				},
			},
		},
	});
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				{Array.from({ length: panels }, (_, index) => (
					<LogPanel key={index} />
				))}
			</I18nProvider>,
		);
	});
	return container as unknown as HTMLElement;
}

it("labels the line count and drops it while the log is empty", async () => {
	const empty = await mount({ lines: [], nextSequence: 0 });
	expect(empty.querySelector("[data-log-count]")).toBeNull();
	expect(empty.textContent).toContain("Waiting for log output…");
	await act(async () => root?.unmount());
	root = null;

	const full = await mount({ lines: ["[info] ready", "[warn] slow"], nextSequence: 2 });
	expect(full.querySelector("[data-log-count]")?.textContent).toBe("2 lines");
});

it("follows the live lines while open and stops them when the window's last panel closes", async () => {
	const asked: Follow[] = [];
	const listeners = new Set<(batch: LogBatch) => void>();
	const panel = await mount({ lines: ["[info] ready"], nextSequence: 1 }, asked, listeners);
	expect(asked).toEqual([{ follow: true }]);
	await act(async () => {
		for (const listener of listeners) listener({ lines: ["[warn] slow"], nextSequence: 2 });
	});
	expect(panel.querySelector("[data-log-count]")?.textContent).toBe("2 lines");

	await act(async () => root?.unmount());
	root = null;
	expect(asked).toEqual([{ follow: true }, { follow: false }]);
	expect(listeners.size).toBe(0);

	// Two panels in one window: only the last one to close stops the lines.
	asked.length = 0;
	await mount({ lines: [], nextSequence: 0 }, asked, listeners, 2);
	expect(asked).toEqual([{ follow: true }, { follow: true }]);
	await act(async () => root?.unmount());
	root = null;
	expect(asked.filter(options => options?.follow === false)).toHaveLength(1);
});
