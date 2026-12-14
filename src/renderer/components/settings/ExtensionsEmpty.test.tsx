/**
 * Settings › Tools & extensions › MCP servers with nothing configured and
 * the first preset installed from the catalog.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { resetTabRoute } from "../../lib/tab-routing";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { ExtensionsSection } from "./ExtensionsSection";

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

let root: Root | null = null;

afterEach(async () => {
	if (root) await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useSessionStore.getState().reset();
	useTabsStore.getState().reset();
	resetTabRoute();
	vi.restoreAllMocks();
});

async function openMcpHub() {
	const mcpAdd = vi.fn(async () => ({ success: true }));
	const mcpTest = vi.fn(async () => ({
		success: true,
		data: { ok: true, toolCount: 1, toolNames: ["query-docs"] },
	}));
	const getMcpServers = vi.fn(async () => ({
		type: "response",
		command: "mcp",
		success: true,
		data: {
			servers: mcpAdd.mock.calls.length
				? [{ name: "context7", transport: "http", enabled: true, status: "connected", toolCount: 1 }]
				: [],
		},
	}));
	const prefs = { get: vi.fn(async () => undefined), set: vi.fn(async () => undefined) };
	const controlSocket = { failure: vi.fn(async () => null) };
	Object.assign(window as unknown as Record<string, unknown>, {
		omp: { rpc: { getMcpServers, mcpAdd, mcpTest }, prefs, controlSocket },
	});
	useSessionStore.setState({ status: "ready", cwd: "/repo" });
	useTabsStore.setState({
		activeTabId: "tab-1",
		tabs: [{ id: "tab-1", cwd: "/repo", status: "ready", kind: "agent", unreadDone: false }],
		bundles: new Map(),
	});
	resetTabRoute();
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<ExtensionsSection onTabChange={() => {}} query="" tab="mcp" />
			</I18nProvider>,
		);
	});
	await act(async () => {
		await Promise.resolve();
		await Promise.resolve();
	});

	return { getMcpServers, mcpAdd, mcpTest };
}

it("an empty MCP list shows one Add server action and no zero count", async () => {
	const { getMcpServers } = await openMcpHub();
	expect(getMcpServers).toHaveBeenCalledTimes(1);
	const text = document.body.textContent ?? "";
	expect(text).toContain("No MCP servers configured.");
	const add = Array.from(document.querySelectorAll("button")).filter(
		button => (button.textContent ?? "").trim() === "Add server",
	);
	expect(add).toHaveLength(1);
	expect(text).not.toContain("0 servers");
});

it("one click installs a native preset, tests it by name and shows the tools and installed badge", async () => {
	const { mcpAdd, mcpTest } = await openMcpHub();
	const card = '[data-mcp-preset="context7"]';
	const button = document.querySelector(`${card} button`);
	expect(button).toBeTruthy();
	await act(async () => {
		button?.dispatchEvent(new Event("click", { bubbles: true }));
	});
	expect(mcpAdd).toHaveBeenCalledWith("context7", { preset: "context7" }, "user");
	expect(mcpTest).toHaveBeenCalledWith({ name: "context7" });
	expect(document.querySelector(card)?.textContent).toContain("Installed");
	expect(document.querySelector('[data-mcp-row="context7"]')?.textContent).toContain("query-docs");
});
