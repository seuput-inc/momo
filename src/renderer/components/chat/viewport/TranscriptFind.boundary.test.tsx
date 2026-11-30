import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";

vi.mock("./TranscriptFindBar", () => ({
	default: () => {
		throw new Error("the bar failed");
	},
}));

const { document, window, Event, CustomEvent, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	CustomEvent,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

describe("the Find bar's boundary", () => {
	it("closes a bar that throws and leaves the transcript beside it standing", async () => {
		const { TranscriptFind, TRANSCRIPT_FIND_EVENT } = await import("./TranscriptFind");
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
		const error = vi.spyOn(console, "error").mockImplementation(() => {});
		const host = document.createElement("div");
		document.body.append(host);
		const root = createRoot(host as unknown as Element);
		await act(async () =>
			root.render(
				<div data-transcript>
					<p>The conversation</p>
					<TranscriptFind
						firstRowInView={() => 0}
						mountedKey=""
						rowKeys={[]}
						rows={[]}
						scrollBy={() => {}}
						scrollerRef={{ current: null }}
						showRow={() => {}}
						tabId="tab-1"
					/>
				</div>,
			),
		);
		await act(async () => {
			window.dispatchEvent(new CustomEvent(TRANSCRIPT_FIND_EVENT, { detail: { tabId: "tab-1" } }));
			await new Promise(resolve => setTimeout(resolve, 20));
		});
		expect(host.textContent).toContain("The conversation");
		expect(warn).toHaveBeenCalled();
		await act(async () => root.unmount());
		warn.mockRestore();
		error.mockRestore();
	});
});
