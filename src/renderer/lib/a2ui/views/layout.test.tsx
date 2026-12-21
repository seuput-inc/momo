import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { A2UI_CATALOG_ID } from "../../../../../resources/gui-bridge/modes/a2ui-contracts";
import { I18nProvider } from "../../i18n";
import { A2uiSurfaceBody } from "../A2uiSurfaceBody";
import { click, mounted, sessionOf } from "./views-test-kit";

describe("A2UI containers", () => {
	it("lets the root Card's table draw its own frame", async () => {
		const session = sessionOf([
			{ id: "root", component: "Card", child: "table" },
			{ id: "table", component: "Table", columns: [{ key: "x", label: "X" }], rows: [{ x: "Value" }] },
		]);
		await mounted(session, true, document => {
			expect(document.querySelector("[data-a2ui-surface] > [data-a2ui-table]")?.textContent).toContain("Value");
			expect(document.querySelectorAll("[data-card]")).toHaveLength(1);
		});
	});

	it.each(["Row", "List"])("keeps individual cards inside a root Card's %s", async component => {
		const session = sessionOf([
			{ id: "root", component: "Card", child: "items" },
			{ id: "items", component, children: ["first", "second"] },
			{ id: "first", component: "Card", child: "a" },
			{ id: "second", component: "Card", child: "b" },
			{ id: "a", component: "Text", text: "One" },
			{ id: "b", component: "Text", text: "Two" },
		]);
		await mounted(session, false, document => {
			expect([...document.querySelectorAll("[data-card]")].map(card => card.textContent)).toEqual(["One", "Two"]);
			expect(document.querySelector("[data-a2ui-surface] > [data-card]")).toBeNull();
		});
	});

	it("bounds the reach of a form and its adjacent Skip and gives both a full touch row", () => {
		const css = readFileSync(new URL("./layout.css", import.meta.url), "utf8");
		const reach = css.split(":is([data-a2ui-surface], [data-a2ui-skip]) {")[1]?.split("}")[0];
		expect(reach).toContain("--hit-gap-y: var(--sc-space-2)");
		expect(reach).toContain("--hit-gap-x: var(--sc-space-2)");
		const actions = css.split(":is([data-a2ui-action], [data-a2ui-skip]) {")[1]?.split("}")[0];
		expect(actions).toContain("min-block-size: var(--sc-row-touch)");
		expect(actions).toContain("min-inline-size: var(--sc-row-touch)");
	});

	it("shares Row space among block children only and honors an explicit weight", async () => {
		const blocks = [
			{ id: "stat", component: "Stat", label: "Count", value: "1" },
			{ id: "a", component: "Model3D", url: "/a.glb", description: "A" },
			{ id: "b", component: "Model3D", url: "/b.glb", description: "The longer caption" },
			{ id: "image", component: "Image", url: "data:image/png;base64,iVBORw0KGgo=" },
			{ id: "note", component: "Callout", body: "Note" },
			{ id: "table", component: "Table", columns: [{ key: "x", label: "X" }], rows: [] },
			{
				id: "chart",
				component: "Chart",
				kind: "bar",
				series: [{ label: "N", values: [1] }],
				labels: ["Count"],
				description: "One",
			},
			{ id: "card", component: "Card", child: "label", weight: 2 },
		];
		const session = sessionOf([
			{ id: "root", component: "Row", justify: "spaceBetween", children: [...blocks.map(b => b.id), "badge"] },
			...blocks,
			{ id: "label", component: "Text", text: "Card" },
			{ id: "badge", component: "Badge", label: "Done" },
		]);
		await mounted(session, true, document => {
			const items = [...document.querySelectorAll<HTMLElement>("[data-a2ui-row] > [data-a2ui-block]")];
			expect(items.map(item => item.dataset.a2uiBlock)).toEqual(blocks.map(block => block.component));
			expect(items.at(-1)?.style.flexGrow).toBe("2");
			expect(items[1]?.textContent).toContain("A");
			expect(items[2]?.textContent).toContain("The longer caption");
		});
	});

	it("leaves headers, small images and button groups at their natural width", async () => {
		const session = sessionOf([
			{ id: "root", component: "Column", children: ["header", "actions"] },
			{ id: "header", component: "Row", justify: "spaceBetween", children: ["avatar", "title", "badge"] },
			{ id: "avatar", component: "Image", variant: "avatar", url: "data:image/png;base64,iVBORw0KGgo=" },
			{ id: "title", component: "Text", text: "Review" },
			{ id: "badge", component: "Badge", label: "Ready" },
			{ id: "actions", component: "Row", justify: "end", children: ["go", "stop"] },
			{ id: "go", component: "Button", child: "yes", action: { event: { name: "yes" } } },
			{ id: "stop", component: "Button", child: "no", action: { event: { name: "no" } } },
			{ id: "yes", component: "Text", text: "Go" },
			{ id: "no", component: "Text", text: "Stop" },
		]);
		await mounted(session, false, document => {
			expect(document.querySelector("[data-a2ui-block]")).toBeNull();
			expect(document.querySelector("[data-a2ui-row].justify-between")?.textContent).toBe("ReviewReady");
			expect(document.querySelectorAll("[data-a2ui-row].justify-end > button[data-a2ui-action]")).toHaveLength(2);
		});
	});

	it("selects the last remaining tab after a shrink and keeps it selected when tabs return", async () => {
		const tabs = ["One", "Two", "Three"].map((title, i) => ({ title, child: `p${i}` }));
		const session = sessionOf([
			{ id: "root", component: "Tabs", tabs },
			...tabs.map(({ title, child }) => ({ id: child, component: "Text", text: title })),
		]);
		const model = session.surface("s")?.componentsModel.get("root");
		if (!model) throw new Error("missing tabs");
		await mounted(session, false, async document => {
			const selected = () => document.querySelector('[role="tab"][aria-selected="true"]')?.textContent;
			const panel = () => document.querySelector('[role="tabpanel"]')?.textContent;
			await click(document.querySelectorAll('[role="tab"]')[2] ?? null);
			expect([selected(), panel()]).toEqual(["Three", "Three"]);
			await act(async () => {
				model.properties = { tabs: tabs.slice(0, 2) };
			});
			expect([selected(), panel()]).toEqual(["Two", "Two"]);
			await act(async () => {
				model.properties = { tabs };
			});
			expect([selected(), panel()]).toEqual(["Two", "Two"]);
		});
	});

	it("keeps the dialog open through a failed submit and closes it when the retry succeeds", async () => {
		const messages = [
			{
				version: "1.0",
				createSurface: {
					surfaceId: "s",
					catalogId: A2UI_CATALOG_ID,
					components: [
						{ id: "root", component: "Modal", trigger: "open", content: "actions" },
						{ id: "open", component: "Text", text: "Review" },
						{ id: "actions", component: "Column", children: ["submit"] },
						{ id: "submit", component: "Button", child: "label", action: { event: { name: "apply" } } },
						{ id: "label", component: "Text", text: "Apply" },
					],
				},
			},
		];
		const { window, document, HTMLElement } = parseHTML("<html><body></body></html>");
		Object.assign(globalThis, { window, document, HTMLElement, IS_REACT_ACT_ENVIRONMENT: true });
		const rejected = new Error("answer was not delivered");
		const retry = Promise.withResolvers<void>();
		const onAction = vi.fn().mockRejectedValueOnce(rejected).mockReturnValueOnce(retry.promise);
		const root = createRoot(document.body as unknown as Element);
		const logged = vi.spyOn(console, "error").mockImplementation(() => {});
		try {
			await act(async () =>
				root.render(
					<I18nProvider>
						<A2uiSurfaceBody messages={messages} onAction={onAction} />
					</I18nProvider>,
				),
			);
			const open = () => document.querySelector("button[data-a2ui-action]");
			await click(open());
			const dialog = () => document.querySelector('[role="dialog"]');
			const submit = () => dialog()?.querySelector("button:not([data-dialog-close])") ?? null;
			await click(submit());
			expect(onAction).toHaveBeenCalledTimes(1);
			expect(logged).toHaveBeenCalledWith("EventEmitter error:", rejected);
			expect(dialog()).not.toBeNull();
			await click(submit());
			expect(dialog()).not.toBeNull();
			await act(async () => retry.resolve());
			expect(dialog()).toBeNull();
			await click(open());
			expect(dialog()).not.toBeNull();
		} finally {
			logged.mockRestore();
			await act(async () => root.unmount());
		}
	});
});
