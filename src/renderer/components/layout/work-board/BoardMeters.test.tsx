import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../../lib/i18n";
import { BoardMeters } from "./WorkBoard";

vi.mock("../../usage/UsageStrip", () => ({
	UsageStrip: ({ sidebar }: { sidebar?: boolean }) => <div data-part="usage-strip" data-sidebar={String(sidebar)} />,
}));
vi.mock("../AccountLimit", () => ({
	AccountLimit: () => <div data-part="account-limit" />,
	bareEmail: (label: string) => label,
}));

let root: Root;

beforeEach(() => {
	const { window, document, HTMLElement, Event, Node } = parseHTML("<html><body></body></html>");
	for (const [key, value] of Object.entries({
		window,
		document,
		HTMLElement,
		Event,
		Node,
		IS_REACT_ACT_ENVIRONMENT: true,
	}))
		vi.stubGlobal(key, value);
	root = createRoot(globalThis.document.body);
});

afterEach(async () => {
	await act(async () => root.unmount());
	vi.unstubAllGlobals();
});

async function render(sheet: boolean) {
	await act(async () =>
		root.render(
			<I18nProvider>
				<BoardMeters sheet={sheet} />
			</I18nProvider>,
		),
	);
	return [...globalThis.document.querySelectorAll("[data-part]")].map(part => part.getAttribute("data-part"));
}

describe("the meters line (#242)", () => {
	it("reads the accounts in a phone's work sheet as the sidebar footer's usage line, in place of the board's gauges", async () => {
		expect(await render(true)).toEqual(["usage-strip"]);
		expect(
			globalThis.document.querySelector("[data-work-sheet-usage] [data-part]")?.getAttribute("data-sidebar"),
		).toBe("true");
	});

	it("keeps the board head's own account gauges", async () => {
		expect(await render(false)).toEqual(["account-limit"]);
		expect(globalThis.document.querySelector("[data-work-sheet-usage]")).toBeNull();
	});
});
