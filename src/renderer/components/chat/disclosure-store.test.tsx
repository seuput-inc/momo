import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { type Disclosure, MAX_DISCLOSURES, resetDisclosures, useDisclosure } from "./disclosure-store";

const { document, window, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

let root: Root;
let seen: Disclosure;

function Row({ id, initial, generation }: { id?: string; initial: boolean; generation?: unknown }) {
	seen = useDisclosure(id, initial, generation);
	return null;
}

async function mount(element: React.ReactElement): Promise<void> {
	const container = document.createElement("div");
	root = createRoot(container as unknown as Element);
	await act(async () => root.render(element));
}

afterEach(async () => {
	await act(async () => root.unmount());
	resetDisclosures();
});

describe("useDisclosure (Orca's disclosure store)", () => {
	it("brings a keyed row back as the reader left it after the list remounts it", async () => {
		await mount(<Row id="call-1" initial={false} />);
		await act(async () => seen.setOpen(true));
		await act(async () => root.unmount());
		await mount(<Row id="call-1" initial={false} />);
		expect(seen.open).toBe(true);
	});

	it("keeps an unkeyed row's state its own", async () => {
		await mount(<Row initial={false} />);
		await act(async () => seen.setOpen(true));
		await act(async () => root.unmount());
		await mount(<Row initial={false} />);
		expect(seen.open).toBe(false);
	});

	it("follows a new generation (⌃O, the reasoning preference) until the reader chooses again", async () => {
		const first = { expanded: false, seq: 0 };
		await mount(<Row generation={first} id="call-2" initial={false} />);
		await act(async () => seen.setOpen(true));
		const second = { expanded: false, seq: 1 };
		await act(async () => root.render(<Row generation={second} id="call-2" initial={false} />));
		expect(seen.open).toBe(false);
	});

	it("keeps at most the newest choices", async () => {
		await mount(<Row id="oldest" initial={false} />);
		await act(async () => seen.setOpen(true));
		for (let index = 0; index < MAX_DISCLOSURES; index++) {
			await act(async () => root.render(<Row id={`row-${index}`} initial={false} />));
			await act(async () => seen.setOpen(true));
		}
		await act(async () => root.render(<Row id="oldest" initial={false} />));
		expect(seen.open).toBe(false);
	});
});
