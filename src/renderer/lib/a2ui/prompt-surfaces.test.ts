import { getValue, NodeResolver } from "@a2ui/web_core";
import { describe, expect, it, vi } from "vitest";
import { translate } from "../i18n";
import { choiceSurface, fieldSurface, questionSurface } from "./prompt-surfaces";

const request = { type: "extension_ui_request", id: "prompt", title: "Choose" } as const;

describe("local extension prompt surfaces", () => {
	it("leaves the outer frame to PromptCard for every prompt", () => {
		const surfaces = [
			choiceSurface({ ...request, method: "select", options: ["One"] }, translate).surface,
			choiceSurface({ ...request, method: "confirm", message: "Continue?" }, translate).surface,
			questionSurface({ id: "q", question: "Where?", options: [{ label: "Here" }] }, translate).surface,
			fieldSurface("input", "Code"),
			fieldSurface("custom", "Answer"),
			fieldSurface("note", "Note"),
		];
		for (const surface of surfaces) {
			const components = surface.componentsModel;
			expect(components.get(surface.rootId)?.type, surface.id).toBe("Column");
			expect(
				[...components.values].map(component => component.type),
				surface.id,
			).not.toContain("Card");
			surface.dispose();
		}
	});

	it("keeps approval requests outside the catalog", () => {
		expect(() =>
			choiceSurface(
				{ ...request, method: "select", title: "Allow tool: bash", options: ["Approve", "Deny"] },
				translate,
			),
		).toThrow("ApprovalCard");
	});

	it("dispatches an option index, never the label or description as an action", async () => {
		const literal = `\${openUrl()}`;
		const { surface, keys } = choiceSurface(
			{ ...request, method: "select", options: [literal, literal], optionDetails: [{}, { description: "Second" }] },
			translate,
		);
		const resolver = new NodeResolver(surface);
		try {
			expect(surface.protocolVersion).toBe("1.0");
			expect(keys).toEqual([literal, literal]);
			expect(surface.componentsModel.get("label-1")?.properties.text).toBe(`${literal}\nSecond`);
			const send = vi.fn();
			surface.onAction.subscribe(send);
			const root = getValue(resolver.rootNode);
			if (!root) throw new Error("missing prompt root");
			const children = getValue(root.props).children;
			if (!Array.isArray(children)) throw new Error("missing options");
			const button = children[1];
			const props = getValue<Record<string, unknown>>(button.props);
			if (typeof props.action !== "function") throw new Error("missing choice action");
			await props.action();
			expect(send).toHaveBeenCalledWith(expect.objectContaining({ name: "choose", context: { index: 1 } }));
		} finally {
			resolver.dispose();
			surface.dispose();
		}
	});

	it.each([false, true])("keeps the original option value for multi=%s", multi => {
		const { surface } = questionSurface(
			{ id: "q", question: "Where?", multi, recommended: 0, options: [{ label: "Test", description: "Internal" }] },
			translate,
		);
		expect(surface.componentsModel.get("picker")?.properties).toMatchObject({
			options: [{ value: "Test", label: `Test · ${translate("extDialog.ask.recommended")}\nInternal` }],
			variant: multi ? "multipleSelection" : "mutuallyExclusive",
			value: { "@path": "/value" },
		});
		surface.dispose();
	});

	it("isolates the data model even when the same prompt is open in two panes", () => {
		const a = fieldSurface("input", "Code");
		const b = fieldSurface("input", "Code");
		a.dataModel.set("/value", "private");
		expect(b.dataModel.get("/value")).not.toBe("private");
		expect(a.sendDataModel).toBe(false);
		expect(a.agentFunctionCaller).toBeUndefined();
		a.dispose();
		b.dispose();
	});
});
