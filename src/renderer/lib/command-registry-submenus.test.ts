/**
 * Nativization contract guard: the prompt-passthrough commands that gained
 * native GUI affordances (RPC actions, panels, dialogs) must never regress
 * to kind:"prompt", and the verbs covered by the contract's non-goals must
 * stay prompt. Exercises buildCommandMenu directly — no stores or RPC.
 */
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import { useToastStore } from "../stores/toast";
import { useUiStore } from "../stores/ui";
import {
	buildCommandMenu,
	type CommandAffordance,
	type CommandMenuItem,
	type CommandRegistryContext,
} from "./command-registry";
import { translate } from "./i18n";

const ctx: CommandRegistryContext = {
	t: translate,
	isStreaming: false,
	fastModeEnabled: false,
	autoCompaction: false,
	autoRetry: false,
	prewalkArmed: false,
	availableCommands: [],
	openModelPicker: () => {},
	openSettings: () => {},
	openProviders: () => {},
	openFeedback: () => {},
	openRenameDialog: () => {},
	openSessionPicker: () => {},
	openBranchPicker: () => {},
	openSessionTree: () => {},
	openBenchmark: () => {},
	openHandoffDialog: () => {},
	openThemePicker: () => {},
	openModes: () => {},
	openAgents: () => {},
	openInsights: () => {},
	openImportDialog: () => {},
	openProviderConfig: () => {},
	focusDockCard: () => {},
	retryTurn: async () => {},
	retryLastTurn: async () => {},
	forkSession: async () => {},
	hydrateSession: async () => {},
	rpc: {
		setFastMode: async () => ({ type: "response", command: "set_fast_mode", success: true }),
		setAutoCompaction: async () => ({ type: "response", command: "set_auto_compaction", success: true }),
		setAutoRetry: async () => ({ type: "response", command: "set_auto_retry", success: true }),
		compact: async () => ({ type: "response", command: "compact", success: true }),
		newSession: async () => {},
		setPrewalk: async () => ({ type: "response", command: "set_prewalk", success: true }),
		cycleModel: async () => {},
		cycleThinkingLevel: async () => {},
	},
};

function affordanceOf(name: string): CommandAffordance {
	const items = buildCommandMenu(ctx);
	const [top, sub] = name.split(" ");
	const topItem = items.find(item => item.name === top);
	if (!topItem) throw new Error(`missing menu item: ${top}`);
	if (sub === undefined) return topItem.affordance;
	if (topItem.affordance.kind !== "submenu") throw new Error(`${top} is not a submenu`);
	const subItem = topItem.affordance.items.find((item: CommandMenuItem) => item.name === name);
	if (!subItem) throw new Error(`missing submenu item: ${name}`);
	return subItem.affordance;
}

describe("nativized command affordances", () => {
	it.each([
		["dump", "action"],
		["changelog", "window"],
		["skills", "window"],
		["queue", "action"],
		["prewalk", "toggle"],
		["shake elide", "action"],
		["shake images", "action"],
		["fresh", "action"],
		["force", "picker"],
		["reload-plugins", "action"],
		["advisor on", "action"],
		["advisor off", "action"],
		["computer on", "action"],
		["computer off", "action"],
		["computer status", "action"],
		["browser headless", "action"],
		["browser visible", "action"],
		["todo edit", "action"],
		["todo copy", "action"],
		["todo export", "action"],
		["todo import", "action"],
		["mcp enable", "action"],
		["mcp unauth", "action"],
		["mcp disable", "action"],
		["mcp remove", "action"],
		["mcp reconnect", "action"],
		["mcp add", "window"],
		["mcp test", "window"],
		["mcp reauth", "action"],
		["mcp reload", "action"],
		["marketplace add", "action"],
		["marketplace remove", "action"],
		["marketplace update", "action"],
		["marketplace install", "window"],
		["marketplace uninstall", "action"],
		["marketplace upgrade", "action"],
		["marketplace discover", "window"],
		["plugins enable", "action"],
		["plugins disable", "action"],
	] as const)("%s is %s, never prompt", (name, kind) => {
		const affordance = affordanceOf(name);
		expect(affordance.kind).toBe(kind);
	});

	it.each([
		"advisor status",
		"advisor dump",
		"mcp resources",
		"mcp prompts",
		"mcp notifications",
		"mcp help",
		"marketplace help",
		"plugins list",
		"ssh help",
	] as const)("%s stays prompt per contract non-goals", name => {
		expect(affordanceOf(name).kind).toBe("prompt");
	});
});

describe("nativized action wiring", () => {
	const ok = (data?: unknown) => ({ type: "response" as const, command: "x", success: true as const, data });
	let rpc: Record<string, Mock>;
	let openSettings: Mock;
	let hydrateSession: Mock;
	let wiredCtx: CommandRegistryContext;

	const wired = (name: string): CommandAffordance => {
		const [top, sub] = name.split(" ");
		const topItem = buildCommandMenu(wiredCtx).find(item => item.name === top);
		if (!topItem) throw new Error(`missing menu item: ${top}`);
		if (sub === undefined) return topItem.affordance;
		if (topItem.affordance.kind !== "submenu") throw new Error(`${top} is not a submenu`);
		const item = topItem.affordance.items.find((candidate: CommandMenuItem) => candidate.name === name);
		if (!item) throw new Error(`missing submenu item: ${name}`);
		return item.affordance;
	};

	const lastToast = () => useToastStore.getState().toasts.at(-1);

	beforeEach(() => {
		rpc = {
			setSetting: vi.fn(async () => ok({ advisorEnabled: true, advisorActive: true })),
			getSettings: vi.fn(async () => ok({ values: { "computer.enabled": true } })),
			mcpAction: vi.fn(async () => ok({ name: "srv", action: "enable", status: "connected" })),
			mcpReauth: vi.fn(async () => ok({ ok: true })),
			mcpReload: vi.fn(async () => ok({ servers: [] })),
			marketplaceAction: vi.fn(async () => ok({ ok: true })),
			setPluginEnabled: vi.fn(async () => ok({})),
		};
		(globalThis as Record<string, unknown>).window = { omp: { rpc } };
		openSettings = vi.fn();
		hydrateSession = vi.fn(async () => {});
		wiredCtx = {
			...ctx,
			openSettings,
			hydrateSession,
		};
		useToastStore.setState({ toasts: [] });
	});

	it("skills opens Settings › Extensions › Skills", () => {
		const affordance = wired("skills");
		if (affordance.kind !== "window") throw new Error("expected window");
		affordance.open();
		expect(openSettings).toHaveBeenCalledWith("tools:skills");
	});

	it.each([
		["websearch", "models:setting-providers.webSearch"],
		["connect", "connections:remote"],
		["doctor", "updates:setting-machine-setup"],
	])("%s opens Settings at %s", (name, target) => {
		const affordance = wired(name);
		if (affordance.kind !== "window") throw new Error("expected window");
		affordance.open();
		expect(openSettings).toHaveBeenCalledWith(target);
	});

	it("SSH actions open the native host manager, where selection and confirmation happen", () => {
		for (const name of ["ssh list", "ssh add", "ssh remove"]) {
			const affordance = wired(name);
			if (affordance.kind !== "window") throw new Error("expected native SSH manager");
			affordance.open();
			expect(openSettings).toHaveBeenLastCalledWith("connections:ssh");
		}
	});

	it.each([
		["hooks", "tools:hooks"],
		["commands", "tools:commands"],
		["mcp panel", "tools:mcp"],
		["marketplace panel", "tools:marketplaces"],
		["plugins panel", "tools:plugins"],
		["templates", "tools:templates"],
		["extensions", "tools:skills"],
		["hotkeys", "keyboard"],
		["model-roles", "models:roles"],
		["dirs", "workspace"],
	] as const)("%s deep-links to Settings route %s", (name, route) => {
		const affordance = wired(name);
		if (affordance.kind !== "window") throw new Error("expected window");
		affordance.open();
		expect(openSettings).toHaveBeenCalledWith(route);
	});

	it("memory opens the Memory page in Settings, not the side panel", () => {
		useUiStore.setState({ panelTab: "diff", panelVisible: false });
		const affordance = wired("memory");
		if (affordance.kind !== "window") throw new Error("expected window");
		affordance.open();
		expect(openSettings).toHaveBeenCalledWith("memory");
		expect(useUiStore.getState()).toMatchObject({ panelTab: "diff", panelVisible: false });
	});

	afterEach(() => {
		delete (globalThis as Record<string, unknown>).window;
	});

	it("mcp enable with a name calls mcp_action, toasts, and refreshes", async () => {
		const affordance = wired("mcp enable");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run("srv");
		expect(rpc.mcpAction).toHaveBeenCalledWith("srv", "enable");
		expect(hydrateSession).toHaveBeenCalled();
		expect(lastToast()?.variant).toBe("success");
	});

	it("mcp enable without a name opens the first-class MCP Settings page", async () => {
		const affordance = wired("mcp enable");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.mcpAction).not.toHaveBeenCalled();
		expect(openSettings).toHaveBeenCalledWith("tools:mcp");
	});

	it("mcp reauth with a name signs in through the bridge, toasts the outcome and refreshes", async () => {
		const affordance = wired("mcp reauth");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run("srv");
		expect(rpc.mcpReauth).toHaveBeenCalledExactlyOnceWith("srv");
		expect(hydrateSession).toHaveBeenCalled();
		expect(lastToast()).toMatchObject({ variant: "success", message: translate("mcp.reauth.ok", { name: "srv" }) });

		rpc.mcpReauth.mockResolvedValueOnce(ok({ ok: false, error: "cancelled" }));
		await affordance.run("srv");
		expect(lastToast()).toMatchObject({ variant: "info", message: translate("mcp.reauth.cancelled") });

		rpc.mcpReauth.mockResolvedValueOnce({
			type: "response",
			command: "mcp_reauth",
			success: false,
			error: "busy",
			code: "oauth_busy",
		});
		await affordance.run("srv");
		expect(lastToast()).toMatchObject({ variant: "info", message: translate("mcp.reauth.busy") });

		rpc.mcpReauth.mockResolvedValueOnce({ type: "response", command: "mcp_reauth", success: false, error: "boom" });
		await affordance.run("srv");
		expect(lastToast()).toMatchObject({ variant: "error", title: translate("mcp.reauth.failed") });
	});

	it("mcp reauth without a name opens the MCP Settings page", async () => {
		const affordance = wired("mcp reauth");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.mcpReauth).not.toHaveBeenCalled();
		expect(openSettings).toHaveBeenCalledWith("tools:mcp");
	});

	it("mcp reload reloads every server through the bridge, then refreshes and toasts", async () => {
		const affordance = wired("mcp reload");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.mcpReload).toHaveBeenCalledOnce();
		expect(hydrateSession).toHaveBeenCalled();
		expect(lastToast()).toMatchObject({ variant: "success", message: translate("mcpAction.reload") });
		rpc.mcpReload.mockResolvedValueOnce({
			type: "response",
			command: "mcp_reload",
			success: false,
			error: "no bridge",
		});
		await expect(affordance.run()).rejects.toThrow("no bridge");
	});

	it("advisor on writes advisor.enabled and reports activation state", async () => {
		const affordance = wired("advisor on");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.setSetting).toHaveBeenCalledWith("advisor.enabled", true);
		expect(lastToast()?.variant).toBe("success");
		rpc.setSetting.mockResolvedValueOnce(ok({ advisorEnabled: true, advisorActive: false }));
		await affordance.run();
		const noModel = lastToast();
		expect(noModel?.variant).toBe("info");
		expect(noModel?.message).toBe(translate("advisor.noModel"));
		// The no-model toast offers the model setup assistant instead of a dead end.
		expect(noModel?.action?.label).toBe(translate("modelSetup.open"));
		expect(useUiStore.getState().modelSetupOpen).toBe(false);
		noModel?.action?.run();
		expect(useUiStore.getState().modelSetupOpen).toBe(true);
		useUiStore.getState().closeModelSetup();
	});

	it("marketplace update remains an action while install opens the confirming UI", async () => {
		const update = wired("marketplace update");
		if (update.kind !== "action") throw new Error("expected action");
		await update.run();
		expect(rpc.marketplaceAction).toHaveBeenCalledWith({ action: "update" });
		const install = wired("marketplace install");
		if (install.kind !== "window") throw new Error("expected window");
		install.open();
		expect(rpc.marketplaceAction).not.toHaveBeenCalledWith(expect.objectContaining({ action: "install" }));
		expect(openSettings).toHaveBeenCalledWith("tools:marketplaces");
	});

	it("plugins enable without an id opens the installed-plugins Settings route", async () => {
		const affordance = wired("plugins enable");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.setPluginEnabled).not.toHaveBeenCalled();
		expect(openSettings).toHaveBeenCalledWith("tools:plugins");
	});

	it("computer status toasts the current setting value", async () => {
		const affordance = wired("computer status");
		if (affordance.kind !== "action") throw new Error("expected action");
		await affordance.run();
		expect(rpc.getSettings).toHaveBeenCalledWith(["computer.enabled"]);
		expect(lastToast()?.variant).toBe("info");
		expect(lastToast()?.message).toContain("on");
	});
});
