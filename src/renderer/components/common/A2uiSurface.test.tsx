/**
 * Tests for the shared `A2uiSurface` system component (`components/common/A2uiSurface.tsx` +
 * `lib/a2ui/A2uiSurfaceBody.tsx`): display-only rendering, interactive `onAction` callback with
 * resolved `context` and `dataModel`, validation checks, explicit `inert`, input preservation
 * across equivalent re-renders, reactive updates, and malformed-message error reporting.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { A2UI_CATALOG_ID, type A2uiAction } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { A2uiSurfaceBody } from "../../lib/a2ui/A2uiSurfaceBody";
import { I18nProvider, translate } from "../../lib/i18n";
import { A2uiSurface } from "./A2uiSurface";

const { document, window } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, IS_REACT_ACT_ENVIRONMENT: true });

const v = (body: Record<string, unknown>) => ({ version: "1.0", ...body });

const INTERACTIVE_MESSAGES = [
	v({ createSurface: { surfaceId: "panel_form", catalogId: A2UI_CATALOG_ID, sendDataModel: true } }),
	v({
		updateComponents: {
			surfaceId: "panel_form",
			components: [
				{ id: "root", component: "Column", children: ["title", "note", "apply"] },
				{ id: "title", component: "Text", text: "System Settings" },
				{
					id: "note",
					component: "TextField",
					label: "Note",
					value: { "@path": "/note" },
					checks: [
						{ condition: { "@call": "required", args: { value: { "@path": "/note" } } }, message: "Required" },
					],
				},
				{
					id: "apply",
					component: "Button",
					variant: "primary",
					child: "apply_label",
					action: { event: { name: "apply_note", context: { note: { "@path": "/note" } } } },
					checks: [
						{ condition: { "@call": "required", args: { value: { "@path": "/note" } } }, message: "Required" },
					],
				},
				{ id: "apply_label", component: "Text", text: "Apply" },
			],
		},
	}),
	v({ updateDataModel: { surfaceId: "panel_form", value: { note: "" } } }),
];

const DISPLAY_MESSAGES = [
	v({
		createSurface: {
			surfaceId: "status_card",
			catalogId: A2UI_CATALOG_ID,
			components: [
				{ id: "root", component: "Card", child: "body" },
				{ id: "body", component: "Text", text: "All systems operational" },
			],
		},
	}),
];

let root: Root | undefined;

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.innerHTML = "";
});

async function render(node: React.ReactElement): Promise<HTMLElement> {
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root?.render(<I18nProvider>{node}</I18nProvider>);
	});
	return container as unknown as HTMLElement;
}

async function typeInto(input: Element | null, value: string): Promise<void> {
	if (!input) throw new Error("missing input");
	await act(async () => {
		Object.assign(input, { attachEvent() {}, detachEvent() {} });
		input.dispatchEvent(new window.Event("focusin", { bubbles: true }));
		let proto: object | null = Object.getPrototypeOf(input);
		let setter: ((next: string) => void) | undefined;
		while (proto && !setter) {
			setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
			proto = Object.getPrototypeOf(proto);
		}
		setter?.call(input, value);
		input.dispatchEvent(new window.Event("input", { bubbles: true }));
		input.dispatchEvent(new window.Event("keyup", { bubbles: true }));
	});
}

async function click(element: Element | null | undefined): Promise<void> {
	if (!element) throw new Error("missing clickable element");
	await act(async () => {
		element.dispatchEvent(new window.Event("click", { bubbles: true }));
	});
}

describe("A2uiSurface shared system component", () => {
	it("renders a display-only surface inert when no onAction callback is provided", async () => {
		const container = await render(<A2uiSurfaceBody messages={INTERACTIVE_MESSAGES} surfaceTestId="readonly" />);
		expect(container.querySelector("[data-a2ui-system-surface='readonly']")).not.toBeNull();
		expect(container.textContent).toContain("System Settings");
		const input = container.querySelector("input");
		expect(input?.hasAttribute("disabled")).toBe(true);
		const btn = [...container.querySelectorAll("button")].find(b => b.textContent === "Apply");
		expect(btn?.getAttribute("aria-disabled") === "true" || btn?.hasAttribute("disabled")).toBe(true);
	});

	it("delivers interactive onAction payloads with resolved context and dataModel", async () => {
		const actions: A2uiAction[] = [];
		const container = await render(
			<A2uiSurfaceBody messages={INTERACTIVE_MESSAGES} onAction={action => actions.push(action)} />,
		);

		const btn = [...container.querySelectorAll("button")].find(b => b.textContent === "Apply");
		// Blocked by validation check while empty
		expect(btn?.getAttribute("aria-disabled") === "true" || btn?.hasAttribute("disabled")).toBe(true);
		await click(btn);
		expect(actions).toEqual([]);

		// Typing satisfies the check and fires onAction with resolved context & dataModel
		await typeInto(container.querySelector("input"), "Ship v1");
		const enabledBtn = [...container.querySelectorAll("button")].find(b => b.textContent === "Apply");
		await click(enabledBtn);
		expect(actions).toHaveLength(1);
		expect(actions[0]).toMatchObject({
			name: "apply_note",
			surfaceId: "panel_form",
			sourceComponentId: "apply",
			context: { note: "Ship v1" },
			dataModel: { note: "Ship v1" },
		});
	});

	it("honors explicit inert={true} even when onAction is passed", async () => {
		const onAction = vi.fn();
		const container = await render(<A2uiSurfaceBody inert messages={INTERACTIVE_MESSAGES} onAction={onAction} />);
		expect(container.querySelector("input")?.hasAttribute("disabled")).toBe(true);
		const btn = [...container.querySelectorAll("button")].find(b => b.textContent === "Apply");
		await click(btn);
		expect(onAction).not.toHaveBeenCalled();
	});

	it("preserves user input across equivalent re-renders and rebuilds when messages change", async () => {
		const actions: A2uiAction[] = [];
		const container = await render(
			<A2uiSurfaceBody messages={structuredClone(INTERACTIVE_MESSAGES)} onAction={a => actions.push(a)} />,
		);
		await typeInto(container.querySelector("input"), "Draft text");

		// Parent re-renders with a cloned identical messages array -> user input survives
		await act(async () => {
			root?.render(
				<I18nProvider>
					<A2uiSurfaceBody messages={structuredClone(INTERACTIVE_MESSAGES)} onAction={a => actions.push(a)} />
				</I18nProvider>,
			);
		});
		expect((container.querySelector("input") as HTMLInputElement | null)?.value).toBe("Draft text");

		// Parent swaps to a different surface -> rebuilds cleanly
		await act(async () => {
			root?.render(
				<I18nProvider>
					<A2uiSurfaceBody messages={DISPLAY_MESSAGES} />
				</I18nProvider>,
			);
		});
		expect(container.textContent).toContain("All systems operational");
		expect(container.textContent).not.toContain("System Settings");
	});

	it("reports malformed messages via onErrors and renders an inline notice when showErrors is true", async () => {
		const onErrors = vi.fn();
		const container = await render(
			<A2uiSurfaceBody messages={[{ version: "0.8", bad: true }]} onErrors={onErrors} showErrors />,
		);
		expect(onErrors).toHaveBeenCalledTimes(1);
		const notice = container.querySelector("[data-inline-notice]")?.textContent;
		expect(notice).toContain(translate("a2ui.invalidMessage"));
		expect(notice).not.toMatch(/a2ui/i);
	});

	it("loads and renders cleanly through the lazy A2uiSurface wrapper", async () => {
		const container = await render(<A2uiSurface messages={DISPLAY_MESSAGES} surfaceTestId="lazy-wrapper" />);
		// Flush lazy import resolution
		await act(async () => {
			await new Promise(resolve => setTimeout(resolve, 20));
		});
		expect(container.textContent).toContain("All systems operational");
	});
});
