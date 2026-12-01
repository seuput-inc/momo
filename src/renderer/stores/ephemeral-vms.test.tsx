/**
 * The page's copy of the local VMs: read once, replaced by every change's answer and by the core's push, and never
 * reachable from a paired page (no VM channel there: its policy and the core refuse it).
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { VmsRequest, VmsState } from "../../shared/ephemeral-vms";
import { EphemeralVmsSection } from "../components/settings/EphemeralVmsSection";
import { I18nProvider } from "../lib/i18n";
import { setWebRuntime, type WebRuntime } from "../web/runtime";
import { useVms, vmsApi } from "./ephemeral-vms";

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

const state = (owned: number): VmsState => ({ recipes: [], instances: [], owned, maxOwned: 16 });
const command = vi.fn(async (request: VmsRequest) => (request.action === "list" ? state(0) : { state: state(1) }));
Object.assign(window as unknown as Record<string, unknown>, {
	omp: { vms: { command, onChanged: () => () => {} } },
});

afterEach(() => {
	useVms.getState().reset();
	vi.clearAllMocks();
});

describe("useVms", () => {
	it("reads the list and takes each change's answer as the new state", async () => {
		expect((await useVms.getState().load())?.owned).toBe(0);
		const answer = await useVms.getState().change({ action: "create", recipe: "lima" });
		expect(answer.state.owned).toBe(1);
		expect(useVms.getState().state?.owned).toBe(1);
		expect(command).toHaveBeenLastCalledWith({ action: "create", recipe: "lima" });
	});

	// Last: a page becomes a paired web page for good once its runtime is set.
	it("has no VM channel on a paired page and draws nothing there", async () => {
		setWebRuntime({} as WebRuntime);
		expect(vmsApi()).toBeUndefined();
		expect(await useVms.getState().load()).toBeNull();
		await expect(useVms.getState().change({ action: "create", recipe: "lima" })).rejects.toThrow();
		const root = createRoot(document.body as unknown as globalThis.Element);
		await act(async () => {
			root.render(
				<I18nProvider>
					<EphemeralVmsSection />
				</I18nProvider>,
			);
		});
		expect(document.body.textContent).toBe("");
		expect(command).not.toHaveBeenCalled();
		await act(async () => root.unmount());
	});
});
