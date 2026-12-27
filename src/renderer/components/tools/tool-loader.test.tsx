import { parseHTML } from "linkedom";
import { act } from "react";
import { expect, it, vi } from "vitest";
import { useToolsStore } from "../../stores/tools";
import { createDomRoot, dispatch, mountWithI18n } from "../../test-support/dom-fixture";
import * as headers from "./tool-header";
import type * as Registry from "./tool-registry";

const registry = vi.hoisted(() => ({
	load: vi.fn(),
	requested: Promise.withResolvers<void>(),
	release: Promise.withResolvers<void>(),
}));
vi.mock("./tool-registry", async original => {
	registry.load();
	registry.requested.resolve();
	await registry.release.promise;
	return original<typeof Registry>();
});

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
const { createRoot } = await import("react-dom/client");
const { ToolCard } = await import("./ToolCard");

it("keeps the registry cold for a folded call and updates only the open body when it arrives", async () => {
	const { root, container } = createDomRoot(document, createRoot);
	const header = vi.spyOn(headers, "getToolHeader");
	const args = { command: "pwd" };
	const result = { content: [{ type: "text", text: "saved working directory" }], details: { exitCode: 0 } };
	useToolsStore.getState().applyEvents([
		{ type: "tool_execution_start", toolCallId: "command", toolName: "bash", args },
		{ type: "tool_execution_end", toolCallId: "command", toolName: "bash", result, isError: false },
	]);
	try {
		await mountWithI18n(root, <ToolCard toolCallId="command" toolName="bash" args={args} />);
		await act(async () => vi.dynamicImportSettled());
		const row = container.querySelector(".omp-tool-header")!;
		expect(row.textContent).toContain("pwd");
		expect(header).toHaveBeenCalled();
		expect(registry.load).not.toHaveBeenCalled();
		await dispatch(row, new Event("click", { bubbles: true }));
		await registry.requested.promise;
		expect(row.getAttribute("aria-expanded")).toBe("true");
		expect(container.textContent).not.toContain("saved working directory");
		header.mockClear();
		await act(async () => {
			registry.release.resolve();
			await vi.dynamicImportSettled();
		});
		expect(container.querySelector(".omp-tool-header")).toBe(row);
		expect(container.textContent).toContain("saved working directory");
		expect(registry.load).toHaveBeenCalledTimes(1);
		expect(header).not.toHaveBeenCalled();
	} finally {
		registry.release.resolve();
		header.mockRestore();
		await act(async () => root.unmount());
		container.remove();
		useToolsStore.getState().reset();
	}
});
