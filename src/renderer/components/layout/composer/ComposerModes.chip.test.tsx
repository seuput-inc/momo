/** Run settings and explicitly requested session modes are separate surfaces. */

import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RpcResponse } from "../../../../shared/rpc-types";
import { useAutopilotStore } from "../../../stores/autopilot";
import { useSessionStore } from "../../../stores/session";
import { setSidebarDrawerMode, useUiStore } from "../../../stores/ui";
import { createDomRoot, mountWithI18n } from "../../../test-support/dom-fixture";
import { ComposerModes } from "./ComposerModes";
import { RunChip } from "./RunChip";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};

function success(data: unknown): RpcResponse {
	return { type: "response", command: "test", success: true, data };
}

/** The mode configs subscribe to sidecar events while mounted; every subscription is a no-op here. */
function installMockOmp(): void {
	const events = new Proxy({}, { get: () => vi.fn(() => () => {}) });
	(window as unknown as { omp: unknown }).omp = {
		rpc: {
			getSettings: vi.fn(async () => success({ values: {} })),
			getGitStatus: vi.fn(async () => success({ isRepo: true })),
		},
		prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) },
		events,
	};
}

let container: HTMLElement;
let root: Root;

function mount(element: ReactElement): Promise<void> {
	({ root, container } = createDomRoot(document, createRoot));
	return mountWithI18n(root, element);
}

afterEach(async () => {
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
	document.body.innerHTML = "";
	useSessionStore.getState().reset();
	useAutopilotStore.getState().reset();
	useUiStore.setState({ modesOpen: false, modesTab: null, runSettingsOpen: false });
});

function trigger(): HTMLElement {
	const button = document.querySelector("button[data-run-settings-trigger]") as HTMLElement | null;
	if (!button) throw new Error("Run chip missing");
	return button;
}

function tab(name: string): HTMLElement | undefined {
	const tabs = Array.from(document.querySelectorAll('[role="tab"]')) as HTMLElement[];
	return tabs.find(element => element.textContent?.startsWith(name));
}

describe("Session modes", () => {
	it.each(["openRunSettings", "openModes"] as const)(
		"closes the phone drawer on %s and keeps the docked sidebar",
		action => {
			const { sidebarVisible } = useUiStore.getState();
			try {
				setSidebarDrawerMode(true);
				useUiStore.setState({ sidebarVisible: true });
				useUiStore.getState()[action]();
				expect(useUiStore.getState().sidebarVisible).toBe(false);
				useUiStore.setState({ sidebarVisible: true });
				setSidebarDrawerMode(false);
				useUiStore.getState()[action]();
				expect(useUiStore.getState().sidebarVisible).toBe(true);
			} finally {
				setSidebarDrawerMode(true);
				useUiStore.setState({ sidebarVisible });
				setSidebarDrawerMode(false);
			}
		},
	);

	it("focuses the selected Autopilot tab when opened from the keyboard", async () => {
		installMockOmp();
		await mount(<ComposerModes />);
		const focus = vi.spyOn(HTMLElement.prototype, "focus");
		try {
			await act(async () => useUiStore.getState().openModes("autopilot"));
			await act(() => vi.dynamicImportSettled());
			const selected = tab("Autopilot");
			expect(selected?.getAttribute("aria-selected")).toBe("true");
			expect(focus.mock.contexts.at(-1)).toBe(selected);
		} finally {
			focus.mockRestore();
		}
	});

	it("opens the requested mode without expanding Run settings and closes it separately", async () => {
		installMockOmp();
		await mount(
			<>
				<RunChip />
				<ComposerModes />
			</>,
		);
		await act(async () => useUiStore.getState().openModes("goal"));
		await act(() => vi.dynamicImportSettled());
		expect(trigger().getAttribute("aria-expanded")).toBe("false");
		expect(tab("Goal")?.getAttribute("aria-selected")).toBe("true");
		expect(document.querySelector("[data-approval-mode]")).toBeNull();
		await act(async () => (document.querySelector("[data-dialog-close]") as HTMLElement).click());
		expect(useUiStore.getState().modesOpen).toBe(false);
		await act(async () => useUiStore.getState().openRunSettings());
		await act(() => vi.dynamicImportSettled());
		expect(trigger().getAttribute("aria-expanded")).toBe("true");
		expect(document.querySelector("[data-approval-mode]")).not.toBeNull();
		expect(
			document
				.querySelector("[data-approval-mode]")
				?.closest('[role="dialog"]')
				?.querySelector("[data-composer-modes-section]"),
		).toBeNull();
	});

	it("marks a paused goal as active, then follows the owning run when it arrives", async () => {
		installMockOmp();
		useSessionStore.setState({ goalState: { status: "paused" } });
		await mount(<ComposerModes />);
		await act(async () => useUiStore.getState().openModes());
		await act(() => vi.dynamicImportSettled());
		expect(tab("Goal")?.textContent).toBe("Goalon");
		expect(tab("Goal")?.getAttribute("aria-selected")).toBe("true");
		await act(async () => useAutopilotStore.getState().apply({ active: true, state: "running", cycle: 1 }));
		await act(() => vi.dynamicImportSettled());
		expect(tab("Goal")?.textContent).toBe("Goal");
		expect(tab("Autopilot")?.getAttribute("aria-selected")).toBe("true");
		expect(document.querySelector("[data-autopilot-open-screen]")).not.toBeNull();
	});

	it("keeps a manual choice when the run arrives", async () => {
		installMockOmp();
		await mount(<ComposerModes />);
		await act(async () => useUiStore.getState().openModes());
		expect(document.querySelector('[role="tab"][aria-selected="true"]')).toBeNull();
		await act(async () => tab("Goal")?.click());
		await act(async () => useAutopilotStore.getState().apply({ active: true, state: "running", cycle: 1 }));
		await act(() => vi.dynamicImportSettled());
		expect(tab("Goal")?.getAttribute("aria-selected")).toBe("true");
	});
});
