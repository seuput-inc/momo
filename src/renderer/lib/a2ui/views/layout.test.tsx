import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { A2UI_CATALOG_ID } from "../../../../../resources/gui-bridge/modes/a2ui-contracts";
import { I18nProvider } from "../../i18n";
import { A2uiSurfaceBody } from "../A2uiSurfaceBody";
import { click, mounted, sessionOf } from "./views-test-kit";

describe("A2UI containers", () => {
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
			const open = () => document.querySelector("button");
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
