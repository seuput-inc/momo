/**
 * Plugin UI contributions in the renderer: the consent rows of Settings › Plugins, an approved editor's sandboxed
 * frame and its bounded bridge in the Files viewer, the fall back to Momo's own view (unsaved text kept) when the
 * editor is declined, turned off or removed, and a plugin panel that mounts only while approved. linkedom harness;
 * `window.omp` is a per-test fake.
 */
import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import catalogDocument from "../../../../resources/gui-bridge/modes/a2ui-catalog.json";
import type { IpcFsReadResult } from "../../../shared/ipc-types";
import {
	PLUGIN_FRAME_CSP,
	PLUGIN_FRAME_RATE,
	PLUGIN_FRAME_TAG,
	PLUGIN_FRAME_URL,
	type PluginUiContribution,
} from "../../../shared/plugin-ui";
import { I18nProvider } from "../../lib/i18n";
import { pluginDraftKey, refreshPluginUi, usePluginUiStore } from "../../stores/plugin-ui";
import { useTabsStore } from "../../stores/tabs";
import { FileViewer } from "../panels/viewers/FileViewer";
import { PluginUiConsent } from "../settings/PluginUiConsent";
import { PluginPanelSlot } from "./PluginPanelSlot";

const { document, window, Event, HTMLElement, Element, Node, MutationObserver } = parseHTML(
	'<html data-theme="dark"><body></body></html>',
);
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Element = Element;
globals.Node = Node;
globals.MutationObserver = MutationObserver;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

interface TestElement {
	textContent: string | null;
	remove(): void;
	getAttribute(name: string): string | null;
	querySelector(selector: string): TestElement | null;
	querySelectorAll(selector: string): TestElement[];
	dispatchEvent(event: object): boolean;
}

const ompWindow = window as unknown as { omp?: unknown };
let root: Root | null = null;
let container: TestElement | null = null;

async function flush(times = 4): Promise<void> {
	for (let i = 0; i < times; i++) {
		await act(async () => {
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		});
	}
}

/** Flushes until `done` holds (a lazy chunk's import settles in its own time), at most 200 rounds. */
async function until(done: () => boolean): Promise<void> {
	for (let i = 0; i < 200 && !done(); i++) await flush(1);
}

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root?.render(<I18nProvider>{element}</I18nProvider>);
	});
	await flush();
}

function click(element: TestElement | null | undefined): Promise<void> {
	if (!element) throw new Error("nothing to click");
	const event = new Event("click", { bubbles: true, cancelable: true });
	// linkedom's Event has a getter-only eventPhase React writes to.
	Object.defineProperty(event, "eventPhase", { value: 0, writable: true, configurable: true });
	return act(async () => {
		element.dispatchEvent(event);
	});
}

function button(label: string): TestElement | undefined {
	return (Array.from(document.querySelectorAll("button")) as unknown as TestElement[]).find(
		candidate => candidate.textContent?.trim() === label,
	);
}

afterEach(async () => {
	if (root) {
		const mounted = root;
		await act(async () => mounted.unmount());
	}
	root = null;
	container?.remove();
	container = null;
	delete ompWindow.omp;
	usePluginUiStore.getState().reset();
	useTabsStore.getState().reset();
	vi.restoreAllMocks();
});

function contribution(overrides: Partial<PluginUiContribution> = {}): PluginUiContribution {
	return {
		plugin: "demo",
		version: "1.0.0",
		id: "csvx",
		kind: "editor",
		title: "CSVX editor",
		patterns: ["*.csvx"],
		permissions: ["edit"],
		wildcard: false,
		state: "approved",
		...overrides,
	};
}

const ok = <T,>(data: T) => ({ type: "response" as const, command: "x", success: true as const, data });

describe("Settings › Plugins consent", () => {
	function install(initial: PluginUiContribution[]) {
		let listing = initial;
		const getPluginUi = vi.fn(async () => ok({ contributions: [...listing] }));
		const pluginUiConsent = vi.fn(async (payload: { plugin: string; contribution: string; decision: string }) => {
			listing = listing.map(c =>
				c.id === payload.contribution
					? { ...c, state: payload.decision === "approve" ? ("approved" as const) : ("declined" as const) }
					: c,
			);
			return ok({ contributions: [...listing] });
		});
		ompWindow.omp = { rpc: { getPluginUi, pluginUiConsent } };
		useTabsStore.setState({ activeTabId: "tab-1" });
		return { getPluginUi, pluginUiConsent };
	}

	it("asks before anything mounts and approves exactly the contribution shown", async () => {
		const rpc = install([
			contribution({ state: "pending" }),
			contribution({ id: "board", kind: "panel", title: "Board", patterns: [], permissions: [], state: "pending" }),
		]);
		await mount(<PluginUiConsent visible />);
		expect(rpc.getPluginUi).toHaveBeenCalledOnce();
		const row = container?.querySelector('[data-plugin-ui-row="demo/csvx"]');
		expect(row?.getAttribute("data-plugin-ui-state")).toBe("pending");
		expect(row?.textContent).toContain("Opens *.csvx");
		expect(row?.textContent).toContain("Can hand edited text back");
		await click(row?.querySelector("button") ?? undefined);
		await flush();
		expect(rpc.pluginUiConsent).toHaveBeenCalledWith({
			plugin: "demo",
			contribution: "csvx",
			decision: "approve",
			acknowledgeWildcard: false,
		});
		expect(container?.querySelector('[data-plugin-ui-row="demo/csvx"]')?.getAttribute("data-plugin-ui-state")).toBe(
			"approved",
		);
	});

	it("shows what an update grew and lets it be declined", async () => {
		const rpc = install([
			contribution({
				state: "held",
				patterns: ["*.csvx", "*.tsv"],
				growth: { patterns: ["*.tsv"], permissions: ["edit"], wildcard: false, kind: false },
			}),
		]);
		await mount(<PluginUiConsent visible />);
		expect(document.body.textContent).toContain("The update also asks for: *.tsv, editing");
		expect(document.body.textContent).toContain("Update held");
		await click(button("Decline"));
		await flush();
		expect(rpc.pluginUiConsent).toHaveBeenCalledWith(expect.objectContaining({ decision: "decline" }));
	});

	it("approves an editor for every file only through a confirmation that acknowledges the takeover", async () => {
		const rpc = install([contribution({ state: "pending", patterns: ["*"], wildcard: true })]);
		await mount(<PluginUiConsent visible />);
		await click(button("Approve"));
		await flush();
		expect(rpc.pluginUiConsent).not.toHaveBeenCalled();
		expect(document.body.textContent).toContain("Let this editor open every file?");
		await click(button("Approve for every file"));
		await flush();
		expect(rpc.pluginUiConsent).toHaveBeenCalledWith(expect.objectContaining({ acknowledgeWildcard: true }));
	});

	it("offers nothing to approve for a refused contribution", async () => {
		install([
			contribution({ id: "files", state: "invalid", problem: "`id` names one of Momo's own views", patterns: [] }),
		]);
		await mount(<PluginUiConsent visible />);
		expect(document.body.textContent).toContain("Refused: `id` names one of Momo's own views");
		expect(button("Approve")).toBeUndefined();
	});
});

describe("a plugin editor in the Files viewer", () => {
	const text = "a,b\n1,2\n";
	function install(listing: () => PluginUiContribution[]) {
		const getPluginUi = vi.fn(async () => ok({ contributions: [...listing()] }));
		const readPluginUiSurface = vi.fn(async () =>
			ok({
				plugin: "demo",
				id: "csvx",
				kind: "editor",
				title: "CSVX",
				permissions: ["edit"],
				content: "<script>parent.postMessage('x','*')</script>",
			}),
		);
		const read = vi.fn(
			async (): Promise<IpcFsReadResult> => ({
				ok: true,
				content: text,
				truncated: false,
				binary: false,
				size: text.length,
			}),
		);
		const stat = vi.fn(async () => ({ ok: true, mtimeMs: 1000, size: text.length }));
		const mutate = vi.fn(async () => ({ ok: true, mtimeMs: 2000 }));
		ompWindow.omp = {
			rpc: { getPluginUi, readPluginUiSurface },
			fs: {
				read,
				stat,
				mutate,
				readBinary: vi.fn(() => Promise.withResolvers<never>().promise),
				mediaStream: vi.fn(() => Promise.withResolvers<never>().promise),
				releaseMediaStream: vi.fn(),
				readImage: vi.fn(() => Promise.withResolvers<never>().promise),
			},
			system: { openPath: vi.fn(async () => ({ ok: true })) },
		};
		return { getPluginUi, readPluginUiSurface, mutate, read };
	}

	/** The frame element's load event, as the browser fires it (React listens on the element itself). */
	function frameLoad(frame: TestElement): Promise<void> {
		const event = new Event("load");
		Object.defineProperty(event, "eventPhase", { value: 0, writable: true, configurable: true });
		return act(async () => {
			frame.dispatchEvent(event);
		});
	}

	function frameMessage(source: unknown, data: unknown, timeStamp = 5000): Promise<void> {
		const event = new Event("message");
		Object.defineProperty(event, "data", { value: data });
		Object.defineProperty(event, "source", { value: source });
		Object.defineProperty(event, "timeStamp", { value: timeStamp });
		return act(async () => {
			window.dispatchEvent(event);
		});
	}

	it("mounts only in a script-only sandbox under the no-network policy and keeps to the bridge", async () => {
		install(() => [contribution()]);
		await mount(<FileViewer onInfo={() => {}} path="data/sales.csvx" tabId={undefined} />);
		await until(() => container?.querySelector("iframe[data-plugin-frame]") != null);
		const frame = container?.querySelector("iframe[data-plugin-frame]");
		if (!frame) throw new Error("no plugin frame");
		expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
		// Its own document, served with the frame's policy as a header: never an `about:srcdoc` frame, which would
		// inherit the page's `script-src 'self'` (plugin-frame-csp.test.ts runs it in real browsers).
		expect(frame.getAttribute("src")).toBe(PLUGIN_FRAME_URL);
		expect(frame.getAttribute("srcdoc") ?? frame.getAttribute("srcDoc")).toBeNull();
		const posted: { type?: string; html?: string }[] = [];
		const frameWindow = { postMessage: (message: { type?: string }) => posted.push(message) };
		Object.defineProperty(frame, "contentWindow", { value: frameWindow, configurable: true });

		// The frame's document loads and takes the page, policy first.
		await frameLoad(frame);
		expect(posted.map(message => message.type)).toEqual(["page"]);
		const doc = posted[0]?.html ?? "";
		expect(doc.indexOf(PLUGIN_FRAME_CSP)).toBeGreaterThan(0);
		expect(doc.indexOf(PLUGIN_FRAME_CSP)).toBeLessThan(doc.indexOf("<script>"));
		// The page written in place loads: the file follows, and again at each `ready`.
		await frameLoad(frame);
		await frameMessage(frameWindow, { tag: PLUGIN_FRAME_TAG, v: 1, type: "ready" });
		expect(posted.slice(1)).toEqual([
			expect.objectContaining({ type: "init", name: "sales.csvx", text, readOnly: false, theme: "dark" }),
			expect.objectContaining({ type: "init", name: "sales.csvx", text, readOnly: false, theme: "dark" }),
		]);
		// Another window's message, an unknown type and a message past the rate are dropped.
		await frameMessage({}, { tag: PLUGIN_FRAME_TAG, v: 1, type: "edit", text: "forged" });
		await frameMessage(frameWindow, { tag: PLUGIN_FRAME_TAG, v: 1, type: "invoke", channel: "fs:mutate" });
		expect(usePluginUiStore.getState().drafts).toEqual({});
		await frameMessage(frameWindow, { tag: PLUGIN_FRAME_TAG, v: 1, type: "edit", text: "a,b\n9,9\n" });
		expect(usePluginUiStore.getState().drafts[pluginDraftKey(undefined, "data/sales.csvx")]?.text).toBe("a,b\n9,9\n");
		for (let i = 0; i < PLUGIN_FRAME_RATE + 5; i++)
			await frameMessage(frameWindow, { tag: PLUGIN_FRAME_TAG, v: 1, type: "edit", text: `flood ${i}` }, 7000);
		expect(usePluginUiStore.getState().drafts[pluginDraftKey(undefined, "data/sales.csvx")]?.text).toBe(
			`flood ${PLUGIN_FRAME_RATE - 1}`,
		);

		// Any later load is the frame navigating itself away: it is closed.
		await frameLoad(frame);
		expect(container?.querySelector("iframe")).toBeNull();
		expect(document.body.textContent).toContain("The plugin editor tried to leave its page");
	});

	it("keeps an edit that came while Save was writing, against the new modification time", async () => {
		const rpc = install(() => [contribution()]);
		const write = Promise.withResolvers<{ ok: true; mtimeMs: number }>();
		rpc.mutate.mockImplementationOnce(() => write.promise);
		await mount(<FileViewer onInfo={() => {}} path="data/sales.csvx" tabId={undefined} />);
		await until(() => container?.querySelector("iframe[data-plugin-frame]") != null);
		const frame = container?.querySelector("iframe[data-plugin-frame]");
		if (!frame) throw new Error("no plugin frame");
		const frameWindow = { postMessage: () => {} };
		Object.defineProperty(frame, "contentWindow", { value: frameWindow, configurable: true });
		const key = pluginDraftKey(undefined, "data/sales.csvx");
		await frameMessage(frameWindow, { tag: PLUGIN_FRAME_TAG, v: 1, type: "edit", text: "first" });
		await click(button("Save"));
		await frameMessage(frameWindow, { tag: PLUGIN_FRAME_TAG, v: 1, type: "edit", text: "second" }, 6000);
		await act(async () => write.resolve({ ok: true, mtimeMs: 2000 }));
		await flush();
		expect(rpc.mutate).toHaveBeenCalledWith(
			{ op: "write", path: "data/sales.csvx", content: "first", expectedMtimeMs: 1000 },
			undefined,
		);
		expect(usePluginUiStore.getState().drafts[key]).toEqual({ text: "second", mtimeMs: 2000, title: "CSVX editor" });
	});

	for (const [why, after] of [
		["turned off or declined", [contribution({ state: "declined" })]],
		["removed", []],
		["held by an update", [contribution({ state: "held" })]],
	] as const) {
		it(`falls back to Momo's own viewer at once when the editor is ${why}, keeping unsaved text`, async () => {
			let listing: PluginUiContribution[] = [contribution()];
			const rpc = install(() => listing);
			await mount(<FileViewer onInfo={() => {}} path="data/sales.csvx" tabId={undefined} />);
			await until(() => container?.querySelector("iframe[data-plugin-frame]") != null);
			const frame = container?.querySelector("iframe[data-plugin-frame]");
			if (!frame) throw new Error("no plugin frame");
			const frameWindow = { postMessage: () => {} };
			Object.defineProperty(frame, "contentWindow", { value: frameWindow, configurable: true });
			await frameMessage(frameWindow, { tag: PLUGIN_FRAME_TAG, v: 1, type: "edit", text: "edited" });

			listing = [...after];
			await act(async () => refreshPluginUi());
			await flush(6);
			expect(container?.querySelector("iframe")).toBeNull();
			expect(container?.querySelector('[data-viewer-kind="plugin"]')).toBeNull();
			expect(container?.querySelector("[data-viewer-kind]")?.getAttribute("data-viewer-kind")).not.toBe("plugin");
			expect(container?.querySelector("[data-plugin-draft]")?.textContent).toContain(
				"Unsaved changes from CSVX editor are kept.",
			);
			const reads = rpc.read.mock.calls.length;
			await click(button("Save"));
			await flush();
			expect(rpc.mutate).toHaveBeenCalledWith(
				{ op: "write", path: "data/sales.csvx", content: "edited", expectedMtimeMs: 1000 },
				undefined,
			);
			expect(container?.querySelector("[data-plugin-draft]")).toBeNull();
			// Momo's view under the notice reads the saved file again.
			await until(() => rpc.read.mock.calls.length > reads);
			expect(rpc.read.mock.calls.length).toBeGreaterThan(reads);
		});
	}

	it("switches to Momo's view on request and back, and a refused surface falls back", async () => {
		const listing = [contribution()];
		const rpc = install(() => listing);
		await mount(<FileViewer onInfo={() => {}} path="data/sales.csvx" tabId={undefined} />);
		await until(() => container?.querySelector("iframe[data-plugin-frame]") != null);
		await click(button("Momo's view"));
		await flush();
		expect(container?.querySelector("iframe")).toBeNull();
		await click(button("Open with CSVX editor"));
		await flush(6);
		expect(container?.querySelector("iframe[data-plugin-frame]")).not.toBeNull();

		// The computer no longer approves it (an update held it before this window heard): the listing is read again.
		rpc.readPluginUiSurface.mockResolvedValueOnce({
			type: "response",
			command: "x",
			success: false,
			error: "demo/csvx is not approved",
			code: "not_approved",
		} as never);
		listing[0] = contribution({ state: "held" });
		await act(async () => usePluginUiStore.getState().setBuiltIn("data/sales.csvx", true));
		await flush();
		await act(async () => usePluginUiStore.getState().setBuiltIn("data/sales.csvx", false));
		await flush(8);
		expect(rpc.getPluginUi.mock.calls.length).toBeGreaterThan(1);
		expect(container?.querySelector("iframe")).toBeNull();
	});
});

describe("a plugin panel", () => {
	const panel = { plugin: "demo", id: "board", title: "Board" };
	const surface = [
		{ version: "1.0", createSurface: { surfaceId: "board", catalogId: catalogDocument.catalogId } },
		{
			version: "1.0",
			updateComponents: {
				surfaceId: "board",
				components: [{ id: "root", component: "Text", text: "Weekly totals" }],
			},
		},
	];

	function install(state: PluginUiContribution["state"]) {
		const readPluginUiSurface = vi.fn(async () =>
			ok({ ...panel, kind: "panel", permissions: [], content: JSON.stringify(surface) }),
		);
		ompWindow.omp = {
			rpc: {
				getPluginUi: async () =>
					ok({
						contributions: [
							contribution({ id: "board", kind: "panel", title: "Board", patterns: [], permissions: [], state }),
						],
					}),
				readPluginUiSurface,
			},
		};
		return { readPluginUiSurface };
	}

	it("never reads an unapproved panel's surface", async () => {
		const rpc = install("held");
		await mount(<PluginPanelSlot panel={panel} />);
		await flush(6);
		expect(document.body.textContent).toContain("This plugin panel is not available");
		expect(rpc.readPluginUiSurface).not.toHaveBeenCalled();
	});

	it("draws an approved panel's declarative surface, inert", async () => {
		install("approved");
		await mount(<PluginPanelSlot panel={panel} />);
		await until(() => document.body.textContent?.includes("Weekly totals") === true);
		expect(container?.querySelector('[data-plugin-panel="demo/board"]')).not.toBeNull();
		expect(document.body.textContent).toContain("Weekly totals");
	});
});
