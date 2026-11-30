import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { CardActions, CardFrame, CardStatus } from "./CardFrame";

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

let container: HTMLElement;
let root: Root;

beforeEach(() => {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
});

describe("CardFrame", () => {
	it("renders heading, state, title, body and the action bar", async () => {
		await act(async () => {
			root.render(
				<CardFrame
					data-card-kind="bot-offer"
					footer={
						<CardActions start={<span>1–2 pick</span>}>
							<span>Create bot</span>
						</CardActions>
					}
					heading="New bot suggestion"
					status={<CardStatus tone="success">Ready</CardStatus>}
					title="Design QA Bot"
				>
					<p>Checks theme contrast automatically.</p>
				</CardFrame>,
			);
		});

		const frame = container.querySelector("[data-chat-card-frame]");
		expect(frame?.getAttribute("data-card-kind")).toBe("bot-offer");
		expect(frame?.getAttribute("role")).toBe("group");
		expect(frame?.getAttribute("aria-label")).toBe("Design QA Bot");
		for (const words of [
			"New bot suggestion",
			"Design QA Bot",
			"Checks theme contrast automatically.",
			"Create bot",
			"1–2 pick",
		])
			expect(frame?.textContent).toContain(words);
		expect(container.querySelector('[data-chat-card-status="success"]')?.textContent).toContain("Ready");
	});

	it("omits the action bar when there is no footer", async () => {
		await act(async () => {
			root.render(<CardFrame title="Compact Card" />);
		});
		const frame = container.querySelector("[data-chat-card-frame]");
		expect(frame?.children).toHaveLength(1);
		expect(container.querySelector("[data-chat-card-actions]")).toBeNull();
	});

	it("takes a region's role, name and keys from its caller", async () => {
		await act(async () => {
			root.render(<CardFrame aria-label="Question" role="region" tabIndex={-1} title={<span>Fix</span>} />);
		});
		const frame = container.querySelector("[data-chat-card-frame]");
		expect(frame?.getAttribute("role")).toBe("region");
		expect(frame?.getAttribute("aria-label")).toBe("Question");
		expect(frame?.getAttribute("tabindex")).toBe("-1");
	});
});
