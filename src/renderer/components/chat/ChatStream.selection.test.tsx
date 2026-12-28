import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { host, hydrateSession, installOmp, mount, resetStream, stream, unmount } from "./ChatStream.stream-fixture";

afterEach(async () => {
	await unmount();
	vi.useRealTimers();
	vi.unstubAllGlobals();
	Reflect.deleteProperty(document, "getSelection");
	resetStream();
});

it("leaves dragged reply text selected without a floating action bar", async () => {
	installOmp();
	stream.served = [{ role: "assistant", content: [{ type: "text", text: "- First line\n- Second line" }] }];
	await mount();
	await act(async () => hydrateSession());

	const transcript = host.querySelector(".omp-transcript-scroll");
	const prose = transcript?.querySelector(".markdown-body");
	if (!transcript || !prose) throw new Error("Missing reply");
	const rect = { left: 0, top: 0, right: 600, bottom: 400 };
	Object.assign(transcript, { getBoundingClientRect: () => rect });
	const range = {
		commonAncestorContainer: prose,
		startContainer: prose.firstChild,
		endContainer: prose.lastChild,
		getClientRects: () => [rect],
		getBoundingClientRect: () => rect,
	};
	const selection = {
		isCollapsed: false,
		anchorNode: prose.firstChild,
		focusNode: prose.lastChild,
		rangeCount: 1,
		getRangeAt: () => range,
		toString: () => prose.textContent,
		removeAllRanges: vi.fn(),
	};
	vi.stubGlobal("getSelection", () => selection);
	Object.assign(document, { getSelection: () => selection });
	vi.useFakeTimers();
	await act(async () => {
		document.dispatchEvent(new Event("selectionchange"));
		window.dispatchEvent(Object.assign(new Event("mouseup"), { button: 0, detail: 1, clientX: 120, clientY: 80 }));
		await vi.advanceTimersByTimeAsync(650);
	});
	expect(selection.removeAllRanges).not.toHaveBeenCalled();
	expect(document.querySelector("[data-selection-actions]")).toBeNull();
});
