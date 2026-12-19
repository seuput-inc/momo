/** Run settings and explicitly requested session modes are separate surfaces. */

import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RpcResponse } from "../../../../shared/rpc-types";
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
			getGoal: vi.fn(async () => success({ enabled: true, status: "paused", objective: "Upload files" })),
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
	useUiStore.setState({ modesOpen: false, runSettingsOpen: false });
});

function trigger(): HTMLElement {
	const button = document.querySelector("button[data-run-settings-trigger]") as HTMLElement | null;
	if (!button) throw new Error("Run chip missing");
	return button;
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

	it("opens the paused goal directly and closes it separately from Run settings", async () => {
		installMockOmp();
		useSessionStore.setState({ status: "ready" });
		await mount(
			<>
				<RunChip />
				<ComposerModes />
			</>,
		);
		await act(async () => useUiStore.getState().openModes());
		await act(() => vi.dynamicImportSettled());
		expect(trigger().getAttribute("aria-expanded")).toBe("false");
		expect(document.querySelector("[data-composer-modes-section]")?.textContent).toContain("paused");
		expect(document.querySelector('[role="tab"]')).toBeNull();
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
});
