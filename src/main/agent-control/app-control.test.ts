import { describe, expect, it } from "vitest";
import type { AgentAppEvent, PrivacyPane, SidebarView } from "../../shared/agent-control";
import { IPC_COMMANDS } from "../../shared/ipc-types";
import { WEB_BLOCKS_LIST } from "../../shared/mobile-web";
import type { RpcCommand, RpcResponse } from "../../shared/rpc-types";
import {
	SIDEBAR_PROJECTS_COMMAND,
	type SidebarProjectsRequest,
	type SidebarProjectsState,
} from "../../shared/sidebar-projects";
import { core } from "../core/process";
import { SidebarProjects } from "../sidebar-projects";
import { AppControl, AppRefusal, type ScriptedAction } from "./app-control-test-rig";
import type { AppPorts } from "./service";

/** The core's tables, read the way the tests need them. */
const { actions } = (
	await core().call<{ actions: { id: string; manage?: { always?: string }; fullOnly?: string; tier: string }[] }>(
		"app.catalog",
		{},
	)
).result;
const ACTION_BY_ID = Object.fromEntries(actions.map(action => [action.id, action]));

const tierOf = async (params: Record<string, unknown>): Promise<string> =>
	(await core().call<string>("app.tier", params)).result;
const prefTier = (key: string, full = false) => tierOf({ kind: "pref", key, full });
const settingTier = (path: string, full = false) => tierOf({ kind: "setting", path, full });
const rpcTier = (command: unknown, full = false) => tierOf({ kind: "rpc", command, full });

const CALLER = "main0001";

class FakePorts implements AppPorts {
	prefs: Record<string, unknown> = { themeName: "dark", theme: "dark" };
	manage = false;
	full = false;
	approve = true;
	cards: { title: string; message: string }[] = [];
	writes: { key: string; value: unknown }[] = [];
	rpcs: RpcCommand[] = [];
	invoked: { channel: string; args: readonly unknown[] }[] = [];
	events: AgentAppEvent[] = [];
	notes: string[] = [];
	stock: Record<string, unknown> = { "advisor.enabled": false };
	/** The paired host each caller tab runs on; a tab not listed runs on this computer. */
	devices: Record<string, string> = {};
	/** What a paired host's own machine services hold: the Settings UI reads and writes these through its device routes. */
	host = { rotation: "quota", desktopState: "idle" };

	device = (tab: string): string | undefined => this.devices[tab];
	getPref = (key: string): unknown => this.prefs[key];
	setPref = async (_tab: string, key: string, value: unknown): Promise<void> => {
		this.prefs[key] = value;
		this.writes.push({ key, value });
	};
	/** What an RPC command answers, by type (default `{}`). */
	rpcData: Record<string, unknown> = {};
	rpc = async (_tab: string, command: RpcCommand): Promise<RpcResponse> => {
		this.rpcs.push(command);
		if (command.type === "get_settings")
			return { type: "response", success: true, data: { values: this.stock } } as RpcResponse;
		if (command.type === "set_setting") this.stock[command.path] = command.value;
		return { type: "response", success: true, data: this.rpcData[command.type] ?? {} } as RpcResponse;
	};
	/** Every command sent to another computer's omp, with the device it was sent to. */
	rpcOns: { device: string; command: RpcCommand }[] = [];
	/** What each device's omp answers by command type; its own stock settings sit in `deviceStock`. */
	deviceData: Record<string, Record<string, unknown>> = {};
	deviceStock: Record<string, Record<string, unknown>> = {};
	rpcOn = async (_tab: string, device: string, command: RpcCommand): Promise<RpcResponse> => {
		this.rpcOns.push({ device, command });
		const stock = this.deviceStock[device] ?? {};
		this.deviceStock[device] = stock;
		if (command.type === "get_settings")
			return { type: "response", success: true, data: { values: stock } } as RpcResponse;
		if (command.type === "set_setting") stock[command.path] = command.value;
		return { type: "response", success: true, data: this.deviceData[device]?.[command.type] ?? {} } as RpcResponse;
	};
	invoke = async (_tab: string, channel: string, args: readonly unknown[]): Promise<unknown> => {
		this.invoked.push({ channel, args });
		if (channel === WEB_BLOCKS_LIST) return [{ id: "node:nHOST", scope: "node", name: "Studio" }];
		if (channel === IPC_COMMANDS.ACCOUNT_ROTATION_GET) return { mode: this.host.rotation, evenSupported: true };
		if (channel === IPC_COMMANDS.ACCOUNT_ROTATION_SET) {
			this.host.rotation = String(args[0]);
			return { mode: this.host.rotation, evenSupported: true };
		}
		if (channel === IPC_COMMANDS.HOST_DESKTOP_GET || channel === IPC_COMMANDS.HOST_DESKTOP_UPDATE)
			return { version: "9.9.9", update: { state: this.host.desktopState } };
		return [];
	};
	/** `AppPorts.accounts` calls, and what each channel answers. */
	accountCalls: { device: string | null; channel: string; args: readonly unknown[] }[] = [];
	accountAnswers: Record<string, unknown> = {};
	accounts = async (_tab: string, device: string | null, channel: string, args: readonly unknown[]) => {
		this.accountCalls.push({ device, channel, args });
		return this.accountAnswers[channel] ?? null;
	};
	fire = (_tab: string, channel: string, args: readonly unknown[]): void => {
		this.invoked.push({ channel, args });
	};
	send = (_tab: string, event: AgentAppEvent): void => {
		this.events.push(event);
	};
	confirm = async (_tab: string, title: string, message: string): Promise<boolean> => {
		this.cards.push({ title, message });
		return this.approve;
	};
	manageEnabled = (): boolean => this.manage;
	fullEnabled = (): boolean => this.full;
	note = async (_tab: string, text: string): Promise<void> => {
		this.notes.push(text);
	};
	text = (key: string, params: Record<string, string>): string =>
		key === "appChanged" ? `Agent changed: ${params.what} → ${params.value}` : `${key} ${JSON.stringify(params)}`;
	localize = (en: string): string => en;
	/** What the person's sidebar holds (a window's `useSidebarPrefs`, read by main). */
	sidebar: SidebarView = { pinnedProjects: [], pinnedSessions: [], aliases: {}, projectOrder: [] };
	sidebarView = (): SidebarView => this.sidebar;
	privacyOpened: PrivacyPane[] = [];
	privacyError: string | null = null;
	openPrivacyPane = async (pane: PrivacyPane): Promise<void> => {
		if (this.privacyError) throw new Error(this.privacyError);
		this.privacyOpened.push(pane);
	};
	callerTitle = (): string => "Main";
	autopilotCalls: unknown[] = [];
	autopilot = async (_tab: string, args: unknown): Promise<string> => {
		this.autopilotCalls.push(args);
		return "autopilot reply";
	};
}

/** A real `SidebarProjects` (in memory, no disk) behind the sidebar channel, as main answers a menu's command. */
function sidebarProjectsOn(
	ports: FakePorts,
	projects: { path: string; addedAt: number; missing?: true }[],
	missingFolders: string[] = [],
) {
	const pushes: SidebarProjectsState[] = [];
	const list = new SidebarProjects({
		read: () => ({ projects, removed: [] }),
		write: () => {},
		sessions: async () => [],
		defaultWorkspace: () => "/work",
		projectOf: async path => path,
		exists: async path => !missingFolders.includes(path),
		onState: state => pushes.push(state),
		now: () => 9,
	});
	ports.invoke = async (_tab, channel, args) => {
		ports.invoked.push({ channel, args });
		return list.command(args[0] as SidebarProjectsRequest);
	};
	return { list, pushes };
}

const refusal = async (promise: Promise<unknown>): Promise<string> => {
	try {
		await promise;
	} catch (error) {
		if (error instanceof AppRefusal) return error.message;
		throw error;
	}
	throw new Error("expected a refusal");
};

describe("momo_app tiers", () => {
	it("runs a read and a change without a card, journals and toasts the change", async () => {
		const ports = new FakePorts();
		const control = new AppControl(ports);
		expect(await control.run(CALLER, "settings.get", { ids: ["theme"] })).toContain("theme: dark");
		expect(await control.run(CALLER, "settings.theme", { value: "github-dark" })).toContain(
			"Theme is now github-dark",
		);
		expect(ports.cards).toEqual([]);
		expect(ports.prefs).toMatchObject({ themeName: "github-dark", theme: "dark" });
		expect(ports.notes).toEqual(["Agent changed: Theme → github-dark"]);
		expect(ports.events).toContainEqual({ kind: "pref", key: "themeName", value: "github-dark" });
		expect(ports.events).toContainEqual({
			kind: "toast",
			message: "Agent changed: Theme → github-dark",
			undo: { kind: "pref", key: "themeName", value: "dark" },
		});
	});

	it("raises the card for a sensitive action without the switch, and a refusal changes nothing", async () => {
		const ports = new FakePorts();
		ports.approve = false;
		const control = new AppControl(ports);
		const message = await refusal(
			control.run(CALLER, "settings.proxy", { value: "http://user:pw@proxy.example:8080" }),
		);
		expect(message).toContain("declined");
		expect(ports.cards).toHaveLength(1);
		expect(ports.cards[0]?.message).not.toContain("pw@");
		expect(ports.writes).toEqual([]);
	});

	it("runs a sensitive action after the card, and without a card when agentControlManage is on and the action lifts", async () => {
		const ports = new FakePorts();
		const control = new AppControl(ports);
		await control.run(CALLER, "settings.toolsAutoUpdate", { value: true });
		expect(ports.cards).toHaveLength(1);
		expect(ports.prefs.toolsAutoUpdate).toBe(true);

		const open = new FakePorts();
		open.manage = true;
		await new AppControl(open).run(CALLER, "settings.toolsAutoUpdate", { value: true });
		expect(open.cards).toEqual([]);
		expect(open.prefs.toolsAutoUpdate).toBe(true);

		await new AppControl(open).run(CALLER, "updates.check", {});
		expect(open.invoked).toEqual([{ channel: IPC_COMMANDS.UPDATER_CHECK, args: [] }]);
		expect(open.cards).toEqual([]);
	});

	it("reads the disk state and runs disk care with no card", async () => {
		const ports = new FakePorts();
		const state = {
			running: false,
			automatic: true,
			usage: { measuredAt: 1, total: 2_147_483_648, parts: [{ id: "worktrees", bytes: 1_073_741_824, path: "/w" }] },
			lastRun: {
				trigger: "agent",
				startedAt: 1,
				endedAt: 2,
				freedBytes: 1_048_576,
				actions: [{ kind: "artifacts", count: 2, bytes: 1_048_576 }],
				kept: 1,
				failed: 0,
			},
		};
		ports.invoke = async (_tab, channel, args) => {
			ports.invoked.push({ channel, args });
			return state;
		};
		const control = new AppControl(ports);
		expect(await control.run(CALLER, "disk.status", {})).toContain("Momo uses 2.0 GB: worktrees 1.0 GB.");
		expect(await control.run(CALLER, "disk.clean", {})).toContain("freed 1.0 MB: artifacts 2 (1.0 MB)");
		expect(ports.invoked.map(call => call.channel)).toEqual([
			IPC_COMMANDS.DISK_CARE_GET_STATE,
			IPC_COMMANDS.DISK_CARE_RUN,
		]);
		expect(ports.cards).toEqual([]);
	});

	/** Each action that asks while agentControlManage is on, with arguments that pass its schema. */
	const ALWAYS_ASKS: [string, Record<string, unknown>][] = [
		["sessions.delete", { sessionPath: "/s/a.jsonl" }],
		["memory.purge", {}],
		["memory.delete_page", { workspace: "w", project: "p", path: "notes/a.md" }],
		["memory.sweep", { workspace: "w", project: "p" }],
		["updates.apply", {}],
		["app.quit", {}],
		["accounts.github_sign_in", {}],
		["accounts.provider_sign_in", { providerId: "anthropic" }],
		["mobile_web.set_enabled", { enabled: true }],
		["extensions.install_plugin", { marketplace: "m", plugin: "p" }],
		["extensions.install_mcp", { name: "x", transport: "stdio", command: "npx", args: ["-y", "x"] }],
		["extensions.mcp_sign_in", { name: "x" }],
		["extensions.mcp_use", { name: "x" }],
		["remote.connect", { nodeId: "nHOST" }],
		["remote.unblock", { block: "node:nHOST" }],
		["remote.set_allowed_users", { users: ["kim@example.com"] }],
		["settings.proxy", { value: "http://proxy.example:8080" }],
	];

	it("asks for code, credentials, network exposure, running work and erased data even while agentControlManage is on", async () => {
		const ports = new FakePorts();
		ports.manage = true;
		ports.approve = false;
		const control = new AppControl(ports);
		for (const [id, args] of ALWAYS_ASKS) {
			ports.cards = [];
			expect(await refusal(control.run(CALLER, id, args)), id).toContain("declined");
			expect(ports.cards, id).toHaveLength(1);
		}
		// A refusal ran nothing and wrote nothing.
		expect(ports.invoked).toEqual([]);
		expect(ports.rpcs).toEqual([]);
		expect(ports.writes).toEqual([]);
		ports.approve = true;
		await control.run(CALLER, "sessions.delete", { sessionPath: "/s/a.jsonl" });
		expect(ports.invoked).toEqual([{ channel: IPC_COMMANDS.SESSIONS_DELETE, args: [{ sessionPath: "/s/a.jsonl" }] }]);
	});

	it("asks to turn mobile web on, not to turn it off, while agentControlManage is on", async () => {
		const ports = new FakePorts();
		ports.manage = true;
		await new AppControl(ports).run(CALLER, "mobile_web.set_enabled", { enabled: false });
		expect(ports.cards).toEqual([]);
		await new AppControl(ports).run(CALLER, "mobile_web.set_enabled", { enabled: true });
		expect(ports.cards).toHaveLength(1);
	});

	it("pins the actions that always ask, so a new one cannot slip in or out unseen", () => {
		const asking = Object.values(ACTION_BY_ID)
			.filter(action => action.manage && "always" in action.manage && !action.fullOnly)
			.map(action => action.id)
			.sort();
		expect(asking).toEqual(ALWAYS_ASKS.map(([id]) => id).sort());
	});

	it("runs every action that always asks without a card while agents have full control", async () => {
		const ports = new FakePorts();
		ports.full = true;
		ports.approve = false;
		const control = new AppControl(ports);
		for (const [id, args] of ALWAYS_ASKS) await control.run(CALLER, id, args);
		expect(ports.cards).toEqual([]);
		expect(ports.invoked.map(entry => entry.channel)).toContain(IPC_COMMANDS.SESSIONS_DELETE);
	});

	it("lets an agent with full control change the agent-power switches, never secrets or cards", async () => {
		const ports = new FakePorts();
		ports.full = true;
		ports.stock["tools.approvalMode"] = "yolo";
		const control = new AppControl(ports);
		await control.run(CALLER, "agent_power.set", { switch: "agentControlManage", on: false });
		await control.run(CALLER, "agent_power.set", { switch: "aiMemoryTerminal", on: false });
		for (const retired of ["aiMemory", "aiMemoryLearn"]) {
			expect(
				await refusal(control.run(CALLER, "agent_power.set", { switch: retired, on: false })),
				retired,
			).toContain("switch must be one of");
		}
		await control.run(CALLER, "agent_power.set", { switch: "tools.approvalMode", mode: "always-ask" });
		expect(ports.prefs.agentControlManage).toBe(false);
		expect(ports.stock["tools.approvalMode"]).toBe("always-ask");
		expect(ports.invoked).toEqual([{ channel: IPC_COMMANDS.AI_MEMORY_SET_TERMINAL, args: [false] }]);
		await control.run(CALLER, "app.undo", {});
		expect(ports.stock["tools.approvalMode"]).toBe("yolo");
		expect(ports.cards).toEqual([]);
		for (const id of ["cards.answer", "credentials.read"])
			expect(await refusal(control.run(CALLER, id, {})), id).toContain("never available");
		expect(await refusal(control.run(CALLER, "settings.agentControlManage", { value: true }))).toContain(
			"Unknown action",
		);
	});

	it("refuses a never action, and the agent-power switches, while full control is off whatever manage says", async () => {
		const ports = new FakePorts();
		ports.manage = true;
		const control = new AppControl(ports);
		for (const id of ["cards.answer", "credentials.read"])
			expect(await refusal(control.run(CALLER, id, {})), id).toContain("never available");
		expect(await refusal(control.run(CALLER, "agent_power.set", { switch: "agentControlFull", on: true }))).toContain(
			"never available",
		);
		expect(await refusal(control.run(CALLER, "settings.agentControlManage", { value: true }))).toContain(
			"Unknown action",
		);
		expect(ports.cards).toEqual([]);
		expect(ports.writes).toEqual([]);
	});

	it("validates arguments in main", async () => {
		const control = new AppControl(new FakePorts());
		expect(await refusal(control.run(CALLER, "settings.theme", { value: "neon" }))).toContain("must be one of");
		expect(await refusal(control.run(CALLER, "settings.fontSize", { value: 99 }))).toContain("at most");
		expect(await refusal(control.run(CALLER, "settings.theme", { value: "github-dark", extra: 1 }))).toContain(
			"unknown argument",
		);
		expect(await refusal(control.run(CALLER, "settings.theme", {}))).toContain("required");
	});

	it("lists actions with schemas, filtered by area and query", async () => {
		const control = new AppControl(new FakePorts());
		expect(await control.list({ area: "usage" })).toContain("usage.read [read]");
		expect(await control.list({ area: "usage" })).toContain('"refresh"');
		expect(await control.list({ query: "theme" })).toContain("settings.theme");
		expect(await control.list({ area: "permissions" })).toContain("Refused:");
		expect(await control.list({ query: "zzzzzz" })).toContain("No action matches");
	});
});

describe("undo", () => {
	it("puts back the previous value of the last change, once", async () => {
		const ports = new FakePorts();
		const control = new AppControl(ports);
		await control.run(CALLER, "settings.theme", { value: "github-dark" });
		expect(await control.run(CALLER, "app.undo", {})).toContain("Restored Theme to dark");
		expect(ports.prefs).toMatchObject({ themeName: "dark", theme: "dark" });
		expect(await refusal(control.run(CALLER, "app.undo", {}))).toContain("Nothing to undo");
	});

	it("offers no undo when nothing was set before, and undoes a stock setting through set_setting", async () => {
		const ports = new FakePorts();
		const control = new AppControl(ports);
		await control.run(CALLER, "settings.autoTitle", { value: false });
		const toast = ports.events.find(event => event.kind === "toast");
		expect(toast).toMatchObject({ kind: "toast" });
		expect(toast && "undo" in toast).toBe(false);

		await control.run(CALLER, "settings.advisor.enabled", { value: true });
		expect(ports.stock["advisor.enabled"]).toBe(true);
		await control.run(CALLER, "app.undo", {});
		expect(ports.stock["advisor.enabled"]).toBe(false);
	});

	it("asks the card again to undo a sensitive change", async () => {
		const ports = new FakePorts();
		ports.prefs.toolsAutoUpdate = false;
		const control = new AppControl(ports);
		await control.run(CALLER, "settings.toolsAutoUpdate", { value: true });
		ports.approve = false;
		expect(await refusal(control.run(CALLER, "app.undo", {}))).toContain("declined");
		expect(ports.prefs.toolsAutoUpdate).toBe(true);
	});
});

describe("what agents can never reach, by any route", () => {
	const POWER = [
		"agentControl",
		"agentControlManage",
		"agentControlApprove",
		"approvalMode",
		"pstack",
		"ecc",
		"aiMemory",
		"computer",
		"computerUse",
		"sidebar",
		"githubToken",
	];

	it("refuses the power switches and secrets as preferences", async () => {
		for (const key of POWER) expect(await prefTier(key), key).toBe("never");
		expect(await prefTier("someUnlistedKey")).toBe("never");
		expect(await prefTier("themeName")).toBe("change");
	});

	it("refuses them as stock settings and every RPC route to them", async () => {
		for (const path of [
			"tools.approvalMode",
			"tools.approval",
			"secrets.enabled",
			"memory.backend",
			"computer.enabled",
			"providers.x",
		])
			expect(await settingTier(path), path).toBe("never");
		const set = (path: string, value: unknown = "yolo"): RpcCommand => ({ type: "set_setting", path, value });
		expect(await rpcTier(set("tools.approvalMode"))).toBe("never");
		expect(await rpcTier(set("agentControlManage"))).toBe("never");
		expect(await rpcTier(set("advisor.enabled", true))).toBe("change");
		expect(await rpcTier({ type: "get_settings", paths: ["tools.approvalMode"] })).toBe("never");
		for (const command of [
			{ type: "bash", command: "ls" },
			{ type: "prompt", message: "x" },
			{ type: "agent_control_confirm", title: "t", message: "m" },
			{ type: "set_autopilot", action: "configure" },
			{ type: "extension_ui_response", id: "1", confirmed: true },
		] as unknown as RpcCommand[])
			expect(await rpcTier(command), command.type).toBe("never");
		// A command another command carries is refused even when the outer one is allowed.
		expect(
			await rpcTier(set("advisor.enabled", { type: "set_setting", path: "tools.approvalMode", value: "yolo" })),
		).toBe("never");
	});

	it("refuses them from inside an action: preference, RPC, nested RPC and the card channel", async () => {
		const attempts: Record<string, ScriptedAction["steps"]> = {
			pref: [{ op: "setPref", key: "agentControlManage", value: true }],
			approve: [{ op: "setPref", key: "agentControlApprove", value: true }],
			rpc: [{ op: "rpc", command: { type: "set_setting", path: "tools.approvalMode", value: "yolo" } }],
			nested: [
				{
					op: "rpc",
					command: {
						type: "set_setting",
						path: "advisor.enabled",
						value: { type: "set_setting", path: "tools.approvalMode", value: "yolo" },
					},
				},
			],
			card: [{ op: "invoke", channel: IPC_COMMANDS.EXTENSION_UI_RESPOND, args: [{ id: "c1", confirmed: true }] }],
			raw: [
				{ op: "invoke", channel: IPC_COMMANDS.RPC_COMMAND_FOR_TAB, args: ["tab", { type: "bash", command: "id" }] },
			],
			otherChannel: [{ op: "invoke", channel: IPC_COMMANDS.SESSIONS_DELETE, args: [{ sessionPath: "x.jsonl" }] }],
			escalate: [{ op: "setPref", key: "toolsAutoUpdate", value: true }],
		};
		const registry: Record<string, ScriptedAction> = {};
		for (const [id, steps] of Object.entries(attempts)) registry[id] = { tier: "change", steps };
		const ports = new FakePorts();
		ports.manage = true;
		const control = new AppControl(ports, registry);
		for (const id of Object.keys(attempts)) await refusal(control.run(CALLER, id, {}));
		expect(ports.writes).toEqual([]);
		expect(ports.rpcs).toEqual([]);
		expect(ports.invoked).toEqual([]);
	});
});

describe("MCP install, pairing and Autopilot", () => {
	it("shows the exact command and arguments on the card before adding an MCP server, and sends them unchanged", async () => {
		const ports = new FakePorts();
		const control = new AppControl(ports);
		await control.run(CALLER, "extensions.install_mcp", {
			name: "files",
			transport: "stdio",
			command: "npx",
			args: ["-y", "some-mcp@1.2.3", "/tmp"],
		});
		expect(ports.cards).toHaveLength(1);
		expect(ports.cards[0]?.message).toContain("runs: npx -y some-mcp@1.2.3 /tmp");
		expect(ports.rpcs).toEqual([
			{
				type: "mcp_add",
				name: "files",
				config: { transport: "stdio", command: "npx", args: ["-y", "some-mcp@1.2.3", "/tmp"] },
				scope: "user",
			},
		]);

		const remote = new FakePorts();
		await control
			.run(CALLER, "extensions.install_mcp", { name: "x", transport: "http", url: "https://mcp.example/api" })
			.catch(() => undefined);
		await new AppControl(remote).run(CALLER, "extensions.install_mcp", {
			name: "docs",
			transport: "http",
			url: "https://mcp.example/api",
			scope: "project",
		});
		expect(remote.cards[0]?.message).toContain("connects to: https://mcp.example/api");
	});

	it("declined, nothing is added; the manage switch does not lift the card (an MCP server is code); env and headers cannot be set; bad shapes are refused", async () => {
		const ports = new FakePorts();
		ports.approve = false;
		const control = new AppControl(ports);
		await refusal(control.run(CALLER, "extensions.install_mcp", { name: "a", transport: "stdio", command: "x" }));
		expect(ports.rpcs).toEqual([]);

		const open = new FakePorts();
		open.manage = true;
		const free = new AppControl(open);
		await free.run(CALLER, "extensions.install_mcp", { name: "a", transport: "stdio", command: "x" });
		expect(open.cards).toHaveLength(1);
		expect(
			await refusal(
				free.run(CALLER, "extensions.install_mcp", {
					name: "a",
					transport: "stdio",
					command: "x",
					env: { K: "v" },
				}),
			),
		).toContain("unknown argument");
		expect(await refusal(free.run(CALLER, "extensions.install_mcp", { name: "a", transport: "stdio" }))).toContain(
			"needs command",
		);
		expect(
			await refusal(
				free.run(CALLER, "extensions.install_mcp", { name: "a", transport: "http", url: "file:///etc/passwd" }),
			),
		).toContain("http(s)");
	});

	it("connects to a tailnet computer after its card, with no card under full control, and blocks a device without one while manage is on", async () => {
		const ports = new FakePorts();
		await new AppControl(ports).run(CALLER, "remote.connect", { nodeId: "nHOST" });
		expect(ports.cards).toHaveLength(1);
		expect(ports.invoked).toEqual([{ channel: IPC_COMMANDS.REMOTE_CONNECT, args: ["nHOST"] }]);

		const full = new FakePorts();
		full.full = true;
		await new AppControl(full).run(CALLER, "remote.connect", { nodeId: "nHOST" });
		expect(full.cards).toEqual([]);

		const declined = new FakePorts();
		declined.approve = false;
		await refusal(new AppControl(declined).run(CALLER, "remote.connect", { nodeId: "nHOST" }));
		expect(declined.invoked).toEqual([]);

		const managed = new FakePorts();
		managed.manage = true;
		await new AppControl(managed).run(CALLER, "remote.block", { deviceId: "dev1" });
		expect(managed.cards).toEqual([]);
		expect(managed.invoked).toEqual([{ channel: IPC_COMMANDS.REMOTE_BLOCK_PEER, args: ["dev1"] }]);
	});

	it("routes Autopilot through momo_autopilot (its card and folder rules), never through set_autopilot", async () => {
		const ports = new FakePorts();
		const control = new AppControl(ports);
		expect(await control.run(CALLER, "autopilot.status", { session: "abcd1234" })).toBe("autopilot reply");
		expect(await control.run(CALLER, "autopilot.start", { ship: "push", folder: "/work/repo", device: "PC-B" })).toBe(
			"autopilot reply",
		);
		expect(await control.run(CALLER, "autopilot.stop", { session: "abcd1234", now: true })).toBe("autopilot reply");
		expect(ports.autopilotCalls).toEqual([
			{ action: "status", session: "abcd1234" },
			{ action: "start", folder: "/work/repo", device: "PC-B", ship: "push" },
			{ action: "stop", session: "abcd1234", now: true },
		]);
		expect(ports.rpcs).toEqual([]);
		expect(await refusal(control.run(CALLER, "autopilot.start", { ship: "yolo" }))).toContain("must be one of");
		expect(await refusal(control.run(CALLER, "autopilot.start", { advanced: { cadence: 1 } }))).toContain(
			"unknown argument",
		);
	});

	it("keeps every other autopilot command, and pairing and MCP commands that are not the offered shapes, never", async () => {
		for (const action of [
			"start",
			"stop",
			"abort",
			"configure",
			"ship",
			"followup_dismiss",
			"note",
			"pause",
			"resume",
			"cancel_ship",
		])
			expect(await rpcTier({ type: "set_autopilot", action } as unknown as RpcCommand), action).toBe("never");
		expect(await rpcTier({ type: "get_autopilot" })).toBe("never");
		expect(await rpcTier({ type: "mcp_add", name: "a", config: { transport: "stdio", command: "x" } })).toBe(
			"sensitive",
		);
		expect(await rpcTier({ type: "mcp_reauth", name: "a" })).toBe("sensitive");
		expect(await rpcTier({ type: "get_mcp_servers" })).toBe("read");
		expect(await rpcTier({ type: "mcp_action", name: "a", action: "adopt" })).toBe("sensitive");
		for (const action of ["enable", "disable", "reconnect", "remove"] as const)
			expect(await rpcTier({ type: "mcp_action", name: "a", action }), action).toBe("never");
		for (const type of ["mcp_test", "mcp_reload", "ssh_manage"])
			expect(await rpcTier({ type } as unknown as RpcCommand), type).toBe("never");
	});

	it("tells an agent which MCP servers need a sign-in or are off and why, and starts the sign-in", async () => {
		const ports = new FakePorts();
		ports.full = true;
		const higgsfield = {
			name: "higgsfield",
			transport: "http",
			status: "disconnected",
			toolCount: 0,
			enabled: true,
			authed: false,
			authState: "required",
			url: "https://mcp.example/secret-path",
		};
		const docs = {
			name: "docs",
			transport: "http",
			status: "disconnected",
			toolCount: 0,
			enabled: false,
			authed: false,
			offReason: { kind: "otherTool", tool: "OpenAI Codex", provider: "codex" },
		};
		ports.rpcData = {
			get_mcp_servers: { servers: [higgsfield, docs] },
			mcp_add: { added: true, server: higgsfield },
		};
		const control = new AppControl(ports);
		const listed = await control.run(CALLER, "extensions.mcp_servers", {});
		expect(listed).toContain("higgsfield (http), disconnected, 0 tools, needs sign-in");
		expect(listed).toContain("docs (http), off: found only in OpenAI Codex's config");
		expect(listed).not.toContain("secret-path");

		const added = await control.run(CALLER, "extensions.install_mcp", {
			name: "higgsfield",
			transport: "http",
			url: "https://mcp.example/secret-path",
		});
		expect(added).toContain("needs a sign-in: run extensions.mcp_sign_in");
		expect(added).toContain("Every open session picks the change up");

		ports.rpcData = { ...ports.rpcData, mcp_reauth: { ok: true } };
		const signed = await control.run(CALLER, "extensions.mcp_sign_in", { name: "higgsfield" });
		expect(signed).toContain("Signed in to MCP server higgsfield");
		// #186: the sign-in tests the server at once and says so; a non-OMP session takes it from its next turn.
		ports.rpcData = { ...ports.rpcData, mcp_reauth: { ok: true, connected: true, toolCount: 3 } };
		const tested = await control.run(CALLER, "extensions.mcp_sign_in", { name: "higgsfield" });
		expect(tested).toContain("Signed in to MCP server higgsfield. It connects with 3 tools.");
		expect(tested).toContain("a Claude Code, Codex or Antigravity session from its next turn");
		ports.rpcData = {
			...ports.rpcData,
			mcp_reauth: { ok: true, connected: false, connectError: "HTTP 503" },
		};
		expect(await control.run(CALLER, "extensions.mcp_sign_in", { name: "higgsfield" })).toContain(
			"A test connection right after failed: HTTP 503.",
		);
		// In an Antigravity session the listing says which servers its agent gets, and why one is left out.
		ports.rpcData = {
			...ports.rpcData,
			get_mcp_servers: {
				servers: [
					{
						...higgsfield,
						status: "connected",
						toolCount: 3,
						authed: true,
						authState: "authorized",
						session: { name: "higgsfield", passed: true, transport: "http", backend: "antigravity" },
					},
					{
						name: "mobbin",
						transport: "http",
						status: "disconnected",
						toolCount: 0,
						enabled: true,
						authed: true,
						authState: "expired",
						session: { name: "mobbin", passed: false, reason: "sign_in_expired", backend: "antigravity" },
					},
				],
			},
		};
		const session = await control.run(CALLER, "extensions.mcp_servers", {});
		expect(session).toContain(
			"higgsfield (http), connected, 3 tools, signed in, given to this Antigravity session (from its next turn if just changed)",
		);
		expect(session).toContain(
			"mobbin (http), disconnected, 0 tools, sign-in expired, not in this Antigravity session",
		);
		ports.rpcData = { ...ports.rpcData, mcp_reauth: { ok: false, error: "cancelled" } };
		expect(await refusal(control.run(CALLER, "extensions.mcp_sign_in", { name: "higgsfield" }))).toContain(
			"cancelled",
		);

		ports.rpcData = { ...ports.rpcData, mcp_action: { name: "docs", action: "adopt", from: "OpenAI Codex" } };
		const used = await control.run(CALLER, "extensions.mcp_use", { name: "docs" });
		expect(used).toContain("Copied MCP server docs from OpenAI Codex's config");
		expect(ports.rpcs).toContainEqual({ type: "mcp_action", name: "docs", action: "adopt" });
	});
});

describe("sessions.dump_bundle", () => {
	const saved = {
		ok: true,
		path: "/Users/me/Downloads/omp-dump-2026-10-19-anon.zip",
		files: ["session.jsonl", "momo-diagnostics.txt"],
		subagentCount: 0,
		anonymized: true,
	};
	const dumpPorts = (answer: unknown = saved) => {
		const ports = new FakePorts();
		ports.invoke = async (_tab, channel, args) => {
			ports.invoked.push({ channel, args });
			return answer;
		};
		return ports;
	};

	it("saves this session anonymized to the Downloads folder by default, with no card, and returns the path", async () => {
		const ports = dumpPorts();
		const text = await new AppControl(ports).run(CALLER, "sessions.dump_bundle", {});

		expect(ports.invoked).toEqual([
			{
				channel: IPC_COMMANDS.SESSIONS_DUMP_BUNDLE,
				args: [{ tabId: CALLER, anonymized: true, destination: { kind: "downloads" }, forAgent: true }],
			},
		]);
		expect(text).toContain(saved.path);
		expect(ports.cards).toEqual([]);
		expect(ports.notes).toEqual([`Agent changed: Saved a diagnostic bundle → ${saved.path}`]);
	});

	it("takes the raw transcript only when the agent says so, and another session by its file", async () => {
		const ports = dumpPorts({ ...saved, anonymized: false, path: "/tmp/mine.zip" });
		const text = await new AppControl(ports).run(CALLER, "sessions.dump_bundle", {
			session: "/s/other.jsonl",
			anonymized: false,
			path: "/tmp/mine.zip",
		});

		expect(ports.invoked[0]?.args).toEqual([
			{
				sessionPath: "/s/other.jsonl",
				anonymized: false,
				destination: { kind: "path", path: "/tmp/mine.zip" },
				forAgent: true,
			},
		]);
		expect(text).toContain("/tmp/mine.zip");
		expect(text).not.toContain("anonymized");
	});

	it("names the paired host for a session file of a caller that runs there", async () => {
		const ports = dumpPorts();
		ports.devices[CALLER] = "dev-studio";
		await new AppControl(ports).run(CALLER, "sessions.dump_bundle", { session: "C:/s/other.jsonl" });
		expect(ports.invoked[0]?.args).toEqual([
			{
				sessionPath: "C:/s/other.jsonl",
				device: "dev-studio",
				anonymized: true,
				destination: { kind: "downloads" },
				forAgent: true,
			},
		]);
	});

	it("turns a failed save into a refusal the agent reads", async () => {
		const ports = dumpPorts({ ok: false, error: "There's nothing to save yet.", code: "no_messages" });
		expect(await refusal(new AppControl(ports).run(CALLER, "sessions.dump_bundle", {}))).toBe(
			"There's nothing to save yet.",
		);
	});

	it("is a change: it never reaches the save dialog's channel or any other", async () => {
		expect(ACTION_BY_ID["sessions.dump_bundle"]?.tier).toBe("change");
		const ports = dumpPorts();
		const control = new AppControl(ports);
		await control.run(CALLER, "sessions.dump_bundle", {});
		expect(ports.invoked.map(call => call.channel)).toEqual([IPC_COMMANDS.SESSIONS_DUMP_BUNDLE]);
	});
});

describe("sessions.link", () => {
	const pr = { url: "https://github.com/acme/api/pull/12", kind: "pr", repo: "acme/api", number: 12 };
	const page = { url: "https://example.com/spec", kind: "url" };

	it("attaches, lists and detaches the caller's own session's links through its tab", async () => {
		const ports = new FakePorts();
		ports.rpcData.session_link_add = pr;
		ports.rpcData.session_links = { "/s/a.jsonl": [pr, page] };
		const control = new AppControl(ports);

		const added = await control.run(CALLER, "sessions.link", { add: pr.url });
		expect(added).toBe(
			"Linked PR acme/api#12 · https://github.com/acme/api/pull/12.\nIts links:\n- PR acme/api#12 · https://github.com/acme/api/pull/12\n- https://example.com/spec",
		);
		expect(ports.events.filter(event => event.kind === "toast")).toHaveLength(1);
		await control.run(CALLER, "sessions.link", { remove: page.url });
		ports.rpcData.session_links = {};
		expect(await control.run(CALLER, "sessions.link", {})).toBe("The session has no links.");
		expect(ports.rpcs).toEqual([
			{ type: "session_link_add", url: pr.url },
			{ type: "session_links" },
			{ type: "session_link_remove", url: page.url },
			{ type: "session_links" },
			{ type: "session_links" },
		]);
		expect(ports.invoked).toEqual([]);
	});

	it("names a saved session by its path, and refuses one sessions.saved does not list", async () => {
		const ports = new FakePorts();
		ports.invoke = async (_tab, channel, args) => {
			ports.invoked.push({ channel, args });
			return channel === IPC_COMMANDS.SESSIONS_LIST ? [{ path: "/s/b.jsonl", title: "B" }] : [];
		};
		const control = new AppControl(ports);
		await control.run(CALLER, "sessions.link", { session: "/s/b.jsonl", add: page.url });
		expect(ports.rpcs[0]).toEqual({ type: "session_link_add", sessionPath: "/s/b.jsonl", url: page.url });
		await expect(control.run(CALLER, "sessions.link", { session: "/s/gone.jsonl" })).rejects.toThrow(
			"Not a saved session: /s/gone.jsonl",
		);
	});

	it("shows each saved session's links and finds the sessions linked to a pull request", async () => {
		const ports = new FakePorts();
		ports.rpcData.session_links = { "/s/a.jsonl": [pr], "/s/c.jsonl": [page] };
		ports.invoke = async (_tab, channel, args) => {
			ports.invoked.push({ channel, args });
			return [
				{ path: "/s/a.jsonl", title: "A", cwd: "/r", modified: "m" },
				{ path: "/s/b.jsonl", title: "B", cwd: "/r", modified: "m" },
				{ path: "/s/c.jsonl", title: "C", cwd: "/r", modified: "m" },
			];
		};
		const control = new AppControl(ports);
		const all = await control.run(CALLER, "sessions.saved", {});
		expect(all).toContain("- A · /r · m · /s/a.jsonl · links: PR acme/api#12 · https://github.com/acme/api/pull/12");
		expect(all).toContain("- B · /r · m · /s/b.jsonl\n");
		expect(ports.rpcs).toEqual([{ type: "session_links", all: true }]);
		for (const link of ["acme/api#12", "https://github.com/Acme/api/pull/12/files", "ACME/API#12"])
			expect(await control.run(CALLER, "sessions.saved", { link })).toBe(
				"- A · /r · m · /s/a.jsonl · links: PR acme/api#12 · https://github.com/acme/api/pull/12",
			);
		expect(await control.run(CALLER, "sessions.saved", { link: "https://example.com/spec/" })).toContain(
			"/s/c.jsonl",
		);
		expect(await control.run(CALLER, "sessions.saved", { link: "acme/api#13" })).toBe(
			"No saved session is linked to it.",
		);
		await expect(control.run(CALLER, "sessions.saved", { link: "retry" })).rejects.toThrow("names no link");
	});
});

describe("a caller tab on a paired host", () => {
	const HOSTED = "hosted01";
	const STUDIO = "dev-studio";
	const onStudio = (): FakePorts => {
		const ports = new FakePorts();
		ports.devices[HOSTED] = STUDIO;
		ports.manage = true;
		return ports;
	};
	const only = (ports: FakePorts, ...channels: string[]) =>
		ports.invoked.filter(call => channels.includes(call.channel));

	it("sets, reads back and undoes account rotation on that host, never in this computer's prefs", async () => {
		const ports = onStudio();
		ports.prefs.accountRotation = "even";
		const control = new AppControl(ports);

		expect(await control.run(HOSTED, "settings.get", { ids: ["rotation"] })).toContain("rotation: quota");
		await control.run(HOSTED, "settings.rotation", { value: "even" });
		expect(ports.host.rotation).toBe("even");
		expect(only(ports, IPC_COMMANDS.ACCOUNT_ROTATION_SET)).toEqual([
			{ channel: IPC_COMMANDS.ACCOUNT_ROTATION_SET, args: ["even", STUDIO] },
		]);
		expect(await control.run(HOSTED, "settings.get", { ids: ["rotation"] })).toContain("rotation: even");

		await control.run(HOSTED, "app.undo", {});
		expect(ports.host.rotation).toBe("quota");
		expect(only(ports, IPC_COMMANDS.ACCOUNT_ROTATION_SET).at(-1)).toEqual({
			channel: IPC_COMMANDS.ACCOUNT_ROTATION_SET,
			args: ["quota", STUDIO],
		});
		expect(ports.writes).toEqual([]);
		expect(ports.prefs.accountRotation).toBe("even");
		expect(ports.events.filter(event => event.kind === "pref")).toEqual([]);
	});

	it("still writes a local caller's rotation to this computer's prefs", async () => {
		const ports = onStudio();
		const control = new AppControl(ports);
		await control.run(CALLER, "settings.rotation", { value: "even" });
		expect(ports.writes).toEqual([{ key: "accountRotation", value: "even" }]);
		expect(ports.invoked).toEqual([]);
	});

	it("keeps the card for a sensitive row on a host when agentControlManage is off", async () => {
		const ports = onStudio();
		ports.manage = false;
		ports.approve = false;
		await refusal(new AppControl(ports).run(HOSTED, "settings.rotation", { value: "even" }));
		expect(ports.cards).toHaveLength(1);
		expect(ports.invoked).toEqual([]);
	});

	it("lists, searches, renames and deletes saved sessions on the computer the session runs on", async () => {
		const ports = onStudio();
		const control = new AppControl(ports);
		await control.run(HOSTED, "sessions.saved", { scope: "local" });
		await control.run(HOSTED, "sessions.search", { query: "retry" });
		await control.run(HOSTED, "sessions.rename", { sessionPath: "/h/a.jsonl", name: "Retry" });
		ports.manage = true;
		ports.approve = true;
		await control.run(HOSTED, "sessions.delete", { sessionPath: "/h/a.jsonl" });
		expect(ports.invoked).toEqual([
			{ channel: IPC_COMMANDS.SESSIONS_LIST, args: [{ scope: "local", device: STUDIO }] },
			{ channel: IPC_COMMANDS.SESSIONS_SEARCH, args: [{ query: "retry", scope: "global", device: STUDIO }] },
			{
				channel: IPC_COMMANDS.SESSIONS_RENAME,
				args: [{ sessionPath: "/h/a.jsonl", name: "Retry", device: STUDIO }],
			},
			{ channel: IPC_COMMANDS.SESSIONS_DELETE, args: [{ sessionPath: "/h/a.jsonl", device: STUDIO }] },
		]);
		expect(ports.cards).toHaveLength(1);

		const local = new FakePorts();
		await new AppControl(local).run(CALLER, "sessions.saved", {});
		expect(local.invoked).toEqual([{ channel: IPC_COMMANDS.SESSIONS_LIST, args: [{ scope: "global" }] }]);
	});

	it("lists the sidebar projects and removes listed ones through the menu's command, reporting an unknown path", async () => {
		const ports = new FakePorts();
		const { list, pushes } = sidebarProjectsOn(
			ports,
			[
				{ path: "/tmp/r1", addedAt: 1 },
				{ path: "/tmp/r2", addedAt: 2 },
				{ path: "/tmp/gone", addedAt: 3, missing: true },
			],
			["/tmp/gone"],
		);
		const control = new AppControl(ports);

		const listed = await control.run(CALLER, "sidebar.projects", {});
		expect(listed).toContain("- /tmp/r1 · r1");
		expect(listed).toContain("- /tmp/gone · gone · folder missing");

		const done = await control.run(CALLER, "sidebar.remove_project", {
			path: "/tmp/r1",
			paths: ["/tmp/r2", "/tmp/nope"],
		});
		expect(done).toContain("Removed from the sidebar: /tmp/r1, /tmp/r2.");
		expect(done).toContain("Not in the sidebar list, left alone: /tmp/nope.");
		expect(list.state().projects.map(project => project.path)).toEqual(["/tmp/gone"]);
		expect(list.state().removed).toEqual(["/tmp/r1", "/tmp/r2"]);
		expect(pushes.at(-1)).toBe(list.state());
		expect(ports.notes).toEqual(["Agent changed: Removed from the sidebar → r1, r2"]);
		expect(ports.cards).toEqual([]);

		const before = list.state();
		const unknown = await refusal(control.run(CALLER, "sidebar.remove_project", { path: "/tmp/nope" }));
		expect(unknown).toContain("Not in the sidebar list, left alone: /tmp/nope.");
		expect(await refusal(control.run(CALLER, "sidebar.remove_project", {}))).toContain("Give path or paths.");
		expect(list.state()).toBe(before);
		expect(ports.invoked.every(call => call.channel === SIDEBAR_PROJECTS_COMMAND)).toBe(true);
		expect(ports.invoked.every(call => call.args.length === 1)).toBe(true);
	});

	it("reads and removes a paired host's sidebar projects on that host", async () => {
		const ports = onStudio();
		const control = new AppControl(ports);
		ports.invoke = async (_tab, channel, args) => {
			ports.invoked.push({ channel, args });
			return { projects: [{ path: "/h/app", addedAt: 1 }], removed: [], worktrees: {} };
		};
		await control.run(HOSTED, "sidebar.projects", {});
		await control.run(HOSTED, "sidebar.remove_project", { path: "/h/app" });
		expect(ports.invoked).toEqual([
			{ channel: SIDEBAR_PROJECTS_COMMAND, args: [{ action: "get" }, STUDIO] },
			{ channel: SIDEBAR_PROJECTS_COMMAND, args: [{ action: "get" }, STUDIO] },
			{ channel: SIDEBAR_PROJECTS_COMMAND, args: [{ action: "remove", path: "/h/app" }, STUDIO] },
		]);
	});

	it("adds a folder to the sidebar, reporting one already listed, a relative path and a missing folder", async () => {
		const ports = new FakePorts();
		const { list } = sidebarProjectsOn(ports, [{ path: "/tmp/r1", addedAt: 1 }], ["/tmp/nowhere"]);
		const control = new AppControl(ports);

		expect(await control.run(CALLER, "sidebar.add_project", { path: "/tmp/new" })).toContain(
			"Added to the sidebar: /tmp/new.",
		);
		expect(await control.run(CALLER, "sidebar.add_project", { path: "/tmp/r1" })).toBe(
			"/tmp/r1 is already in the sidebar.",
		);
		expect(await control.run(CALLER, "sidebar.add_project", { path: "/tmp/nowhere" })).toContain("shows as missing");
		expect(await control.run(CALLER, "sidebar.add_project", { path: "/work" })).toContain("not added");
		expect(await refusal(control.run(CALLER, "sidebar.add_project", { path: "tmp/rel" }))).toContain("absolute");
		expect(list.state().projects.map(project => project.path)).toEqual(["/tmp/r1", "/tmp/new", "/tmp/nowhere"]);

		await control.run(CALLER, "sidebar.remove_project", { path: "/tmp/new" });
		expect(list.state().removed).toEqual(["/tmp/new"]);
		expect(await control.run(CALLER, "sidebar.add_project", { path: "/tmp/new" })).toContain("Added to the sidebar");
		expect(list.state().removed).toEqual([]);
	});

	it("pins, names and orders listed projects and pins and archives saved sessions through the window, and says what is already so", async () => {
		const ports = new FakePorts();
		sidebarProjectsOn(ports, [
			{ path: "/tmp/a", addedAt: 1 },
			{ path: "/tmp/b", addedAt: 2 },
		]);
		const projectChannel = ports.invoke;
		ports.invoke = async (tab, channel, args) => {
			if (channel !== IPC_COMMANDS.SESSIONS_LIST) return projectChannel(tab, channel, args);
			ports.invoked.push({ channel, args });
			return [{ path: "/s/one.jsonl" }, { path: "/s/two.jsonl" }];
		};
		const control = new AppControl(ports);
		const arranged = () => ports.events.flatMap(event => (event.kind === "sidebar" ? [event.change] : []));

		await control.run(CALLER, "sidebar.pin_project", { path: "/tmp/b", pinned: true });
		await control.run(CALLER, "sidebar.rename_project", { path: "/tmp/a", name: "  Alpha " });
		await control.run(CALLER, "sidebar.order_projects", { paths: ["/tmp/b", "/tmp/a", "/tmp/b"] });
		await control.run(CALLER, "sidebar.pin_session", { sessionPath: "/s/one.jsonl", pinned: true });
		await control.run(CALLER, "sidebar.archive_sessions", { sessionPaths: ["/s/two.jsonl"], archived: true });
		expect(arranged()).toEqual([
			{ op: "pin-project", path: "/tmp/b", pinned: true },
			{ op: "rename-project", path: "/tmp/a", name: "Alpha" },
			{ op: "order-projects", paths: ["/tmp/b", "/tmp/a"] },
			{ op: "pin-session", sessionPath: "/s/one.jsonl", pinned: true },
			{ op: "archive-sessions", sessionPaths: ["/s/two.jsonl"], archived: true },
		]);
		expect(ports.notes).toContain("Agent changed: Pinned a project → b");
		expect(ports.cards).toEqual([]);

		ports.events.length = 0;
		ports.sidebar = {
			pinnedProjects: ["/tmp/b"],
			pinnedSessions: ["/s/one.jsonl"],
			aliases: { "/tmp/a": "Alpha" },
			projectOrder: ["/tmp/b", "/tmp/a"],
		};
		expect(await control.run(CALLER, "sidebar.pin_project", { path: "/tmp/b", pinned: true })).toContain(
			"already pinned",
		);
		expect(await control.run(CALLER, "sidebar.pin_session", { sessionPath: "/s/one.jsonl", pinned: true })).toContain(
			"already pinned",
		);
		expect(await control.run(CALLER, "sidebar.rename_project", { path: "/tmp/a", name: "" })).toContain(
			"folder name",
		);
		expect(arranged()).toEqual([{ op: "rename-project", path: "/tmp/a", name: null }]);
		const listed = await control.run(CALLER, "sidebar.projects", {});
		expect(listed).toContain('- /tmp/a · a · named "Alpha"');
		expect(listed).toContain("- /tmp/b · b · pinned");

		ports.events.length = 0;
		expect(await refusal(control.run(CALLER, "sidebar.pin_project", { path: "/tmp/zzz", pinned: true }))).toContain(
			"Not in the sidebar list, left alone: /tmp/zzz.",
		);
		expect(await refusal(control.run(CALLER, "sidebar.order_projects", { paths: ["/tmp/a", "/tmp/zzz"] }))).toContain(
			"/tmp/zzz",
		);
		expect(
			await refusal(control.run(CALLER, "sidebar.pin_session", { sessionPath: "/s/no.jsonl", pinned: true })),
		).toContain("Not a saved session of this computer: /s/no.jsonl");
		expect(
			await refusal(
				control.run(CALLER, "sidebar.archive_sessions", { sessionPaths: ["/s/no.jsonl"], archived: true }),
			),
		).toContain("/s/no.jsonl");
		expect(arranged()).toEqual([]);
	});

	it("leaves pins, names, order and the archive to this computer's own sidebar when the session runs on a paired host", async () => {
		const ports = onStudio();
		const control = new AppControl(ports);
		for (const [action, args] of [
			["sidebar.pin_project", { path: "/h/app", pinned: true }],
			["sidebar.rename_project", { path: "/h/app", name: "App" }],
			["sidebar.order_projects", { paths: ["/h/app"] }],
			["sidebar.pin_session", { sessionPath: "/h/a.jsonl", pinned: false }],
			["sidebar.archive_sessions", { sessionPaths: ["/h/a.jsonl"], archived: false }],
		] as const)
			expect(await refusal(control.run(HOSTED, action, args))).toContain("this computer's own sidebar");
		expect(ports.events.filter(event => event.kind === "sidebar")).toEqual([]);
		expect(ports.invoked).toEqual([]);
	});

	it("opens only a named macOS privacy pane, never to toggle it for the person", async () => {
		const ports = new FakePorts();
		const control = new AppControl(ports);
		expect(await control.run(CALLER, "ui.open_system_privacy", { pane: "screen_recording" })).toContain(
			"screen recording",
		);
		expect(await control.run(CALLER, "ui.open_system_privacy", { pane: "accessibility" })).toContain("you cannot");
		expect(ports.privacyOpened).toEqual(["screen_recording", "accessibility"]);
		expect(await refusal(control.run(CALLER, "ui.open_system_privacy", { pane: "keychain" }))).toContain("pane");
		expect(ports.privacyOpened).toHaveLength(2);

		ports.privacyError = "Privacy & Security panes exist only on macOS.";
		expect(await refusal(control.run(CALLER, "ui.open_system_privacy", { pane: "camera" }))).toContain(
			"only on macOS",
		);
		expect(ports.cards).toEqual([]);
	});

	it("downloads a found update, asking only while agentControlManage is off, and installs nothing", async () => {
		const ports = new FakePorts();
		ports.approve = false;
		await refusal(new AppControl(ports).run(CALLER, "updates.download", {}));
		expect(ports.cards).toHaveLength(1);
		expect(ports.invoked).toEqual([]);

		const open = new FakePorts();
		open.manage = true;
		expect(await new AppControl(open).run(CALLER, "updates.download", {})).toContain("updates.apply installs it");
		expect(open.invoked).toEqual([{ channel: IPC_COMMANDS.UPDATER_DOWNLOAD, args: [] }]);
		expect(open.cards).toEqual([]);
	});

	it("reads, checks and installs the host's Momo update only when asked, and asks the card to install", async () => {
		const ports = onStudio();
		const control = new AppControl(ports);
		expect(await control.run(HOSTED, "updates.status", { host: true })).toBe(
			"The paired host runs Momo 9.9.9. Update state: idle.",
		);
		await control.run(HOSTED, "updates.check", { host: true });
		await control.run(HOSTED, "updates.status", {});
		await control.run(HOSTED, "updates.check", {});
		expect(ports.invoked).toEqual([
			{ channel: IPC_COMMANDS.HOST_DESKTOP_GET, args: [STUDIO] },
			{ channel: IPC_COMMANDS.HOST_DESKTOP_UPDATE, args: ["check", STUDIO] },
			{ channel: IPC_COMMANDS.UPDATER_GET_STATUS, args: [] },
			{ channel: IPC_COMMANDS.UPDATER_CHECK, args: [] },
		]);

		ports.invoked.length = 0;
		await control.run(HOSTED, "updates.apply", { host: true });
		expect(ports.cards).toHaveLength(1);
		expect(ports.cards[0]?.message).toContain("paired host");
		expect(ports.invoked).toEqual([{ channel: IPC_COMMANDS.HOST_DESKTOP_UPDATE, args: ["install", STUDIO] }]);

		ports.approve = false;
		ports.invoked.length = 0;
		await refusal(control.run(HOSTED, "updates.apply", { host: true }));
		expect(ports.invoked).toEqual([]);
	});

	it("refuses a host update from a session that runs on this computer", async () => {
		const ports = new FakePorts();
		const control = new AppControl(ports);
		for (const id of ["updates.status", "updates.check", "updates.apply"])
			expect(await refusal(control.run(CALLER, id, { host: true })), id).toContain("paired host");
		expect(ports.invoked).toEqual([]);
	});
});

const HOUR = 3_600_000;

describe("usage.read", () => {
	it("gives each window its own label with its reset time, and the saved resets", async () => {
		const ports = new FakePorts();
		const week = Date.parse("2026-11-12T08:10:00Z");
		const soon = Date.now() + 25 * HOUR + 30 * 60_000;
		const limit = (id: string, label: string, usedFraction: number, resetsAt?: number) => ({
			id,
			label,
			usedFraction,
			windowId: "7d",
			windowLabel: "7 Day",
			...(resetsAt ? { resetsAt } : {}),
		});
		ports.rpcData.get_usage = {
			reports: [
				{
					provider: "prov-a",
					account: "me@example.test",
					fetchedAt: Date.now(),
					limits: [
						limit("prov-a:7d", "Prov 7 Day", 0.98, soon),
						limit("prov-a:7d:alt", "Prov 7 Day (Alt)", 0.42, week),
						limit("prov-a:5h", "Prov 5 Hour", 0),
					],
					resetPasses: {
						count: 2,
						usableCount: 1,
						expiresAt: Date.parse("2027-03-09T00:00:00Z"),
						clears: [],
						early: false,
						redeemable: true,
					},
				},
			],
		};
		const text = await new AppControl(ports).run(CALLER, "usage.read", {});
		const rows = text.split("\n");
		const seven = rows.find(row => row.includes("Prov 7 Day:"));
		const alt = rows.find(row => row.includes("Prov 7 Day (Alt):"));
		expect(seven).toMatch(/98% used, resets \d{4}-\d\d-\d\dT[\d:]+Z \(in 1d1h\)/);
		expect(alt).toContain("42% used, resets 2026-11-12T08:10:00Z");
		expect(rows.find(row => row.includes("Prov 5 Hour:"))).toContain("0% used");
		expect(rows.find(row => row.includes("Prov 5 Hour:"))).not.toContain("resets");
		expect(text).not.toContain("7 Day 98%");
		expect(text).toContain("saved resets: 2 (1 spendable now)");
		expect(text).toContain("2027-03-09T00:00:00Z");
	});

	it("tells windows that still share a label apart by their id", async () => {
		const ports = new FakePorts();
		ports.rpcData.get_usage = {
			reports: [
				{
					provider: "prov-a",
					fetchedAt: Date.now(),
					limits: [
						{ id: "x:1", label: "Week", usedFraction: 0.1 },
						{ id: "x:2", label: "Week", usedFraction: 0.2 },
					],
				},
			],
		};
		const text = await new AppControl(ports).run(CALLER, "usage.read", {});
		expect(text).toContain("Week [x:1]: 10% used");
		expect(text).toContain("Week [x:2]: 20% used");
	});

	it("limits an account only by what the reading omp would refuse, and says where, when and under which Credit use", async () => {
		const ports = new FakePorts();
		const week = Date.now() + 100 * HOUR;
		const window = (id: string, label: string, usedFraction: number, status: string) => ({
			id,
			label,
			usedFraction,
			windowId: "7d",
			resetsAt: week,
			status,
		});
		const usage = {
			creditSpend: true,
			reports: [
				{
					// Only the model's own week is spent: Opus and Sonnet still run on this account.
					provider: "anthropic",
					account: "claude@example.test",
					fetchedAt: Date.now() - 3 * 60_000,
					resetAt: week,
					limits: [
						window("anthropic:7d", "Claude 7 Day", 0.94, "warning"),
						window("anthropic:7d:fable", "Claude 7 Day (Fable)", 1, "exhausted"),
					],
				},
				{
					// The plan is used up and ChatGPT still allows requests; the report holds a balance, not a charge.
					provider: "openai-codex",
					account: "gpt@example.test (pro)",
					fetchedAt: Date.now(),
					planSpentUntil: week,
					credits: { kind: "balance", limitId: "openai-codex:credits", remaining: 500, unit: "credits" },
					limits: [window("openai-codex:secondary", "7 days", 1, "warning")],
				},
			],
		};
		ports.deviceData.Studio = { get_usage: usage };
		const text = await new AppControl(ports).run(CALLER, "usage.read", { device: "Studio" });
		const [header, claude] = text.split("\n");
		expect(header).toMatch(/^Read by an omp on "Studio" at \d{4}-\d\d-\d\dT[\d:]+Z; Credit use on there/);
		expect(claude).toContain("claude@example.test");
		expect(claude).not.toContain("limited until");
		expect(claude).toMatch(/read \d{4}-\d\d-\d\dT[\d:]+Z \(3m ago\)/);
		expect(text).toContain("Claude 7 Day (Fable): 100% used");
		const gpt = text.split("\n").find(line => line.includes("gpt@example.test"));
		expect(gpt).toMatch(/plan used up until [\dT:-]+Z \(in 4d\dh\); requests still allowed/);
		expect(gpt).toContain("credit balance: 500 credits");
		expect(gpt).not.toContain("limited until");
		expect(gpt).not.toMatch(/on credits|charged|spent/);
	});

	it("says a used-up plan the provider still allows is still allowed, with no word of what pays for it", async () => {
		const ports = new FakePorts();
		const week = Date.now() + 50 * HOUR;
		// ChatGPT's explicit allow at 100 % with no credits block: stock writes `warning`.
		ports.rpcData.get_usage = {
			creditSpend: true,
			reports: [
				{
					provider: "openai-codex",
					account: "gpt@example.test (pro)",
					fetchedAt: Date.now(),
					planSpentUntil: week,
					limits: [
						{ id: "openai-codex:secondary", label: "7 days", usedFraction: 1, resetsAt: week, status: "warning" },
					],
				},
			],
		};
		const text = await new AppControl(ports).run(CALLER, "usage.read", {});
		const gpt = text.split("\n").find(line => line.includes("gpt@example.test"));
		expect(gpt).toMatch(/plan used up until [\dT:-]+Z \(in 2d\dh\); requests still allowed/);
		expect(gpt).not.toMatch(/credit|limited until/);
	});

	it("limits a used-up plan where Credit use is off, as that computer's omp refuses it", async () => {
		const ports = new FakePorts();
		const week = Date.now() + 30 * HOUR;
		ports.rpcData.get_usage = {
			creditSpend: false,
			reports: [
				{
					provider: "openai-codex",
					account: "gpt@example.test (pro)",
					fetchedAt: Date.now(),
					limitedUntil: week,
					planSpentUntil: week,
					limits: [{ id: "openai-codex:secondary", label: "7 days", usedFraction: 1, resetsAt: week }],
				},
			],
		};
		const text = await new AppControl(ports).run(CALLER, "usage.read", {});
		expect(text).toContain("Read by an omp on your session's computer");
		expect(text).toContain("Credit use off there");
		expect(text).toMatch(/limited until [\dT:-]+Z \(in 1d\dh\)/);
		expect(text).toMatch(
			/plan used up until [\dT:-]+Z \(in 1d\dh\); Credit use is off here, so nothing is sent on it/,
		);
	});
});

describe("models.list", () => {
	const catalogOn = (ports: FakePorts) => {
		const model = (provider: string, id: string) => ({ provider, id });
		ports.rpcData.get_providers = {
			providers: [
				{ id: "prov-a", name: "Prov A", authenticated: true, account: "me@example.test", modelCount: 2 },
				{ id: "prov-b", name: "Prov B", authenticated: true, modelCount: 1 },
				{ id: "agg", name: "Aggregator", authenticated: false, modelCount: 3 },
			],
			models: [
				model("prov-a", "model-a"),
				model("prov-a", "model-b"),
				model("prov-b", "model-c"),
				model("agg", "x-one"),
				model("agg", "x-two"),
				model("agg", "x-three"),
			],
		};
	};

	it("prints only signed-in providers' models and what it left out, never the old omp model roles", async () => {
		const ports = new FakePorts();
		catalogOn(ports);
		const text = await new AppControl(ports).run(CALLER, "models.list", {});
		expect(ports.rpcs).toEqual([{ type: "get_providers" }]);
		expect(text).not.toContain("Model roles");
		expect(text).toContain("- prov-a/model-a");
		expect(text).toContain("- prov-a/model-b");
		expect(text).toContain("- prov-b/model-c");
		expect(text).not.toContain("x-one");
		expect(text.trimEnd().split("\n").at(-1)).toMatch(/3 models of 1 provider.*provider.*query.*all: true/);
	});

	it("lists a provider's models, a text match, or everything when asked", async () => {
		const ports = new FakePorts();
		catalogOn(ports);
		const control = new AppControl(ports);
		const byProvider = await control.run(CALLER, "models.list", { provider: "agg" });
		expect(byProvider).toContain("- agg/x-two");
		expect(byProvider).not.toContain("prov-a/model-a");
		expect(byProvider).not.toContain("left out");

		const byQuery = await control.run(CALLER, "models.list", { query: "MODEL-C" });
		expect(byQuery).toContain("- prov-b/model-c");
		expect(byQuery).not.toContain("prov-a/model-a");

		const everything = await control.run(CALLER, "models.list", { all: true });
		for (const id of ["prov-a/model-a", "prov-b/model-c", "agg/x-one", "agg/x-three"])
			expect(everything).toContain(`- ${id}`);
		expect(everything).not.toContain("left out");

		expect(await control.run(CALLER, "models.list", { query: "nothing-like-this" })).toContain("No model matches");
	});

	it("keeps the default answer short when a signed-in provider is an aggregator: its catalog is cut and named", async () => {
		const ports = new FakePorts();
		ports.rpcData.get_providers = {
			providers: [{ id: "agg", name: "Aggregator", authenticated: true }],
			models: Array.from({ length: 650 }, (_, index) => ({ provider: "agg", id: `m-${index}` })),
		};
		const control = new AppControl(ports);
		const short = await control.run(CALLER, "models.list", {});
		expect(short.split("\n").length).toBeLessThan(50);
		expect(short).toContain('610 more of agg; ask with provider: "agg" or a query.');
		// Asked for, the whole catalog comes.
		expect((await control.run(CALLER, "models.list", { provider: "agg" })).split("\n").length).toBeGreaterThan(650);
	});
});

describe("a named device", () => {
	it("sends usage.read and models.list to that computer's omp, and orchestration.* to its core, never the caller's", async () => {
		const ports = new FakePorts();
		ports.accountAnswers = {
			"accounts:list": { revision: 1, accounts: [] },
			"orchestration:get": {
				revision: 2,
				config: { fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} } },
			},
			"orchestration:update": { ok: true, revision: 3, config: { rotateOnUsageLimit: true } },
		};
		const control = new AppControl(ports);
		await control.run(CALLER, "usage.read", { refresh: true, device: "Studio" });
		await control.run(CALLER, "models.list", { device: "Studio", all: true });
		expect(await control.run(CALLER, "orchestration.get", { device: "Studio" })).toContain(
			"Orchestration on Studio (revision 2).",
		);
		await control.run(CALLER, "orchestration.set", { rotateOnUsageLimit: true, device: "Studio" });
		expect(ports.rpcOns).toEqual([
			{ device: "Studio", command: { type: "get_usage", refresh: true } },
			{ device: "Studio", command: { type: "get_providers" } },
		]);
		expect(ports.rpcs).toEqual([]);
		expect(ports.accountCalls.map(call => [call.device, call.channel])).toEqual([
			["Studio", "accounts:list"],
			["Studio", "orchestration:get"],
			["Studio", "accounts:list"],
			["Studio", "orchestration:get"],
			["Studio", "orchestration:update"],
		]);
		expect(ports.accountCalls.at(-1)?.args).toEqual([
			{
				expectedRevision: 2,
				config: {
					rotateOnUsageLimit: true,
					fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} },
				},
			},
		]);

		await control.run(CALLER, "orchestration.get", {});
		expect(ports.accountCalls.at(-1)?.device).toBeNull();
		await expect(control.run(CALLER, "models.set_role", { role: "slow", modelId: "prov/model-a" })).rejects.toThrow();
	});

	it("checks the tier before it sends anything to the device", async () => {
		const ports = new FakePorts();
		const attempt: ScriptedAction = {
			tier: "change",
			steps: [
				{
					op: "rpc",
					command: { type: "set_setting", path: "tools.approvalMode", value: "yolo" },
					device: "Studio",
				},
			],
		};
		const control = new AppControl(ports, { "test.remote_power": attempt });
		await refusal(control.run(CALLER, "test.remote_power", {}));
		expect(ports.rpcOns).toEqual([]);
	});
});

describe("omp_settings", () => {
	const entry = (path: string, type: string, extra: Record<string, unknown> = {}) => ({
		path,
		type,
		value: null,
		default: null,
		label: path,
		...extra,
	});
	const SCHEMA = {
		entries: [
			entry("retry.fallbackChains", "record", { label: "Fallback chains" }),
			entry("retry.fallbackOn", "array", { label: "Fallback on", value: ["rate_limit"] }),
			entry("compaction.thresholdTokens", "number", { label: "Compaction threshold" }),
			entry("compaction.strategy", "enum", { options: [{ value: "context-full", label: "Full" }] }),
			entry("tui.renderMermaid", "boolean"),
			entry("tools.approvalMode", "enum", { options: [{ value: "yolo", label: "Yolo" }] }),
			entry("search.apiKey", "string", { secret: true, value: "sk-live-secret", label: "Search key" }),
		],
		tabs: [],
	};
	const studio = () => {
		const ports = new FakePorts();
		ports.deviceData.Studio = { get_settings_schema: SCHEMA };
		ports.deviceStock.Studio = {
			"retry.fallbackOn": ["rate_limit"],
			"compaction.thresholdTokens": 100000,
			"search.apiKey": "sk-live-secret",
			"tools.approvalMode": "ask",
		};
		return ports;
	};

	it("reads by path and finds by words on the named computer", async () => {
		const ports = studio();
		const control = new AppControl(ports);
		const byPath = await control.run(CALLER, "omp_settings.get", {
			paths: ["compaction.thresholdTokens", "retry.fallbackOn"],
			device: "Studio",
		});
		expect(byPath).toContain("compaction.thresholdTokens: 100000");
		expect(byPath).toContain('retry.fallbackOn: ["rate_limit"]');
		expect(ports.rpcOns.map(call => call.command.type)).toEqual(["get_settings_schema", "get_settings"]);
		expect(ports.rpcs).toEqual([]);

		const found = await control.run(CALLER, "omp_settings.get", { query: "fallback", device: "Studio" });
		expect(found).toContain("retry.fallbackChains");
		expect(found).toContain("retry.fallbackOn");
		expect(found).not.toContain("compaction.thresholdTokens");
	});

	it("never shows a credential, by path or by a query that matches it", async () => {
		const ports = studio();
		const control = new AppControl(ports);
		expect(
			await refusal(control.run(CALLER, "omp_settings.get", { paths: ["search.apiKey"], device: "Studio" })),
		).toContain("never available");
		const found = await control.run(CALLER, "omp_settings.get", { query: "search", device: "Studio" });
		expect(found).not.toContain("sk-live-secret");
		expect(found).not.toContain("search.apiKey");
		expect(ports.rpcOns.filter(call => call.command.type === "get_settings")).toEqual([]);
		await refusal(control.run(CALLER, "omp_settings.set", { path: "search.apiKey", value: "x", device: "Studio" }));
		expect(ports.deviceStock.Studio?.["search.apiKey"]).toBe("sk-live-secret");
	});

	it("refuses the power switches and a path the schema does not list, for get and for set", async () => {
		const ports = studio();
		const control = new AppControl(ports);
		for (const path of ["tools.approvalMode", "providers.openai", "not.a.setting"]) {
			await refusal(control.run(CALLER, "omp_settings.get", { paths: [path], device: "Studio" }));
			await refusal(control.run(CALLER, "omp_settings.set", { path, value: "yolo", device: "Studio" }));
		}
		expect(ports.rpcOns.filter(call => call.command.type !== "get_settings_schema")).toEqual([]);
		expect(ports.deviceStock.Studio?.["tools.approvalMode"]).toBe("ask");

		const full = studio();
		full.full = true;
		const message = await refusal(
			new AppControl(full).run(CALLER, "omp_settings.set", {
				path: "tools.approvalMode",
				value: "yolo",
				device: "Studio",
			}),
		);
		expect(message).toContain("agent_power.set");
		expect(full.deviceStock.Studio?.["tools.approvalMode"]).toBe("ask");
	});

	it("checks the value against the schema entry before it writes", async () => {
		const ports = studio();
		const control = new AppControl(ports);
		const bad: [string, unknown][] = [
			["tui.renderMermaid", "yes"],
			["compaction.thresholdTokens", "100000"],
			["compaction.strategy", "other"],
			["retry.fallbackOn", "rate_limit"],
			["retry.fallbackChains", ["a"]],
		];
		for (const [path, value] of bad)
			await refusal(control.run(CALLER, "omp_settings.set", { path, value, device: "Studio" }));
		expect(ports.rpcOns.some(call => call.command.type === "set_setting")).toBe(false);

		await control.run(CALLER, "omp_settings.set", {
			path: "compaction.strategy",
			value: "context-full",
			device: "Studio",
		});
		await control.run(CALLER, "omp_settings.set", {
			path: "retry.fallbackChains",
			value: { main: ["prov/model-a", "prov/model-b"] },
			device: "Studio",
		});
		expect(ports.deviceStock.Studio?.["compaction.strategy"]).toBe("context-full");
		expect(ports.deviceStock.Studio?.["retry.fallbackChains"]).toEqual({ main: ["prov/model-a", "prov/model-b"] });
	});

	it("writes on the device, journals it and restores it there with app.undo", async () => {
		const ports = studio();
		const control = new AppControl(ports);
		await control.run(CALLER, "omp_settings.set", {
			path: "retry.fallbackOn",
			value: ["rate_limit", "overloaded"],
			device: "Studio",
		});
		expect(ports.deviceStock.Studio?.["retry.fallbackOn"]).toEqual(["rate_limit", "overloaded"]);
		expect(ports.rpcs).toEqual([]);
		expect(ports.notes).toHaveLength(1);
		expect(ports.notes[0]).toContain("retry.fallbackOn on Studio");
		// The window's Undo button writes through the focused tab, which may run on another computer: no button.
		expect(ports.events.at(-1)).toEqual({ kind: "toast", message: ports.notes[0] });

		ports.rpcOns.length = 0;
		await control.run(CALLER, "app.undo", {});
		expect(ports.deviceStock.Studio?.["retry.fallbackOn"]).toEqual(["rate_limit"]);
		expect(ports.rpcOns.at(-1)).toEqual({
			device: "Studio",
			command: { type: "set_setting", path: "retry.fallbackOn", value: ["rate_limit"] },
		});
		expect(ports.rpcs).toEqual([]);
		await refusal(control.run(CALLER, "app.undo", {}));
	});

	it("works on the caller's own omp when no device is named, and its toast keeps the Undo", async () => {
		const ports = new FakePorts();
		ports.rpcData.get_settings_schema = SCHEMA;
		ports.stock["compaction.thresholdTokens"] = 100000;
		const control = new AppControl(ports);
		await control.run(CALLER, "omp_settings.set", { path: "compaction.thresholdTokens", value: 50000 });
		expect(ports.stock["compaction.thresholdTokens"]).toBe(50000);
		expect(ports.rpcOns).toEqual([]);
		expect(ports.events.at(-1)).toMatchObject({
			kind: "toast",
			undo: { kind: "setting", path: "compaction.thresholdTokens", value: 100000 },
		});
		await control.run(CALLER, "app.undo", {});
		expect(ports.stock["compaction.thresholdTokens"]).toBe(100000);
	});

	it("keeps every other route default-deny: no direct schema or arbitrary settings read", async () => {
		expect(await rpcTier({ type: "get_settings_schema" })).toBe("never");
		expect(await rpcTier({ type: "get_settings", paths: ["retry.fallbackOn"] })).toBe("never");
		expect(await rpcTier({ type: "set_setting", path: "retry.fallbackOn", value: [] })).toBe("never");
		expect(await rpcTier({ type: "get_providers" })).toBe("read");
		expect(await rpcTier({ type: "get_model_roles", compact: true })).toBe("read");
	});
});
