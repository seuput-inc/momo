import { parseHTML } from "linkedom";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../../../lib/i18n";
import { advance, useTimeoutClock } from "../../../test-support/clock";
import { createDomRoot } from "../../../test-support/dom-fixture";
import type * as Details from "./FileCardDetails";

const loadDetails = vi.hoisted(() => vi.fn(() => Promise.resolve()));
vi.mock("./FileCardDetails", async original => {
	await loadDetails();
	return original<typeof Details>();
});

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
const { createRoot } = await import("react-dom/client");

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

it("loads details only for a nearby preview and keeps the file actions while it arrives", async () => {
	const stat = vi.fn(async () => ({ ok: true, size: 32 * 1024 * 1024 }));
	const filePreview = vi.fn(async () => ({ ok: true, size: 1024, title: "Quarterly report" }));
	Object.assign(window, { omp: { fs: { stat, filePreview } } });
	const { root, container } = createDomRoot(document, createRoot);
	const pending = Promise.withResolvers<void>();
	useTimeoutClock();
	try {
		const { FileCard } = await import("./FileCard");
		await act(async () =>
			root.render(
				<I18nProvider>
					<FileCard compact onRemove={vi.fn()} path="draft.pptx" />
					<FileCard row path="row.mp4" />
					<FileCard path="notes.txt" />
					<FileCard path="large.pdf" />
				</I18nProvider>,
			),
		);
		await advance(2000);
		vi.useRealTimers();
		await act(async () => vi.dynamicImportSettled());
		expect(container.querySelector("button[aria-label='Remove draft.pptx']")).not.toBeNull();
		expect(container.querySelectorAll('[data-shape="row"]')).toHaveLength(3);
		expect(filePreview).not.toHaveBeenCalled();
		expect(loadDetails).not.toHaveBeenCalled();

		let show: (() => void) | undefined;
		vi.stubGlobal(
			"IntersectionObserver",
			class {
				constructor(callback: (entries: { isIntersecting: boolean }[]) => void) {
					show = () => callback([{ isIntersecting: true }]);
				}
				observe() {}
				disconnect() {}
			},
		);
		loadDetails.mockReturnValueOnce(pending.promise);
		await act(async () =>
			root.render(
				<I18nProvider>
					<FileCard path="report.pptx" />
				</I18nProvider>,
			),
		);
		expect(filePreview).not.toHaveBeenCalled();
		expect(loadDetails).not.toHaveBeenCalled();
		await act(async () => show?.());
		const name = container.querySelector(".omp-file-card-name");
		expect(name?.textContent).toBe("report.pptx");
		expect(container.querySelector("button[aria-label='More for report.pptx']")).not.toBeNull();
		expect(container.querySelector(".omp-file-card-view")).toBeNull();
		await act(async () => {
			pending.resolve();
			await vi.dynamicImportSettled();
		});
		expect(container.querySelector(".omp-file-card-name")).toBe(name);
		expect(container.querySelector(".omp-file-card-view")?.textContent).toContain("Quarterly report");
		expect(filePreview).toHaveBeenCalledTimes(1);
		expect(loadDetails).toHaveBeenCalledTimes(1);
	} finally {
		pending.resolve();
		await act(async () => root.unmount());
		container.remove();
	}
});
