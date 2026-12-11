/**
 * The channel policy against what really crosses: the handlers main registers (`ipc.handle` / `ipc.on`
 * in src/main, read from the source) and the push channels `createOmpApi` subscribes to.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import * as accountChannels from "../../shared/account-channels";
import * as botConnectors from "../../shared/bot-connector-channels";
import * as bots from "../../shared/bots";
import * as bridgeHealth from "../../shared/bridge-health";
import { VMS_COMMAND } from "../../shared/ephemeral-vms";
import { IPC_COMMANDS, IPC_EVENTS } from "../../shared/ipc-types";
import * as mailAccounts from "../../shared/mail-accounts";
import * as mobileWeb from "../../shared/mobile-web";
import { createOmpApi } from "../../shared/omp-api";
import * as preview from "../../shared/preview";
import { PROFILES_COMMAND } from "../../shared/profiles";
import * as schedules from "../../shared/schedule-channels";
import * as sidebarProjects from "../../shared/sidebar-projects";
import * as sshTools from "../../shared/ssh-tools";
import * as trackers from "../../shared/tracker-channels";
import { IPC_POLICY, type IpcChannel, RPC_COMMAND_PERMISSIONS, rpcCommandPermission } from "./ipc-policy";

const MAIN = path.join(__dirname, "..");
/** The channels the Tauri shell serves itself (`ipc_router.rs`): main registers no handler for them. */
const NATIVE = JSON.parse(
	fs.readFileSync(path.join(MAIN, "../../native/momo/crates/tauri-shell/src/ipc_router.json"), "utf8"),
) as { invoke: string[]; send: string[] };
/** The channels `momo-core` serves directly via the shell (`crates/core/src/ipc/channels.json`, H(c)). */
const CORE_IPC = JSON.parse(
	fs.readFileSync(path.join(MAIN, "../../native/momo/crates/core/src/ipc/channels.json"), "utf8"),
) as { invoke: string[]; send: string[] };
const NAMED: Record<string, unknown> = {
	...accountChannels,
	...botConnectors,
	...bots,
	...bridgeHealth,
	...mailAccounts,
	...mobileWeb,
	...preview,
	...schedules,
	...sidebarProjects,
	...sshTools,
	...trackers,
};
const GROUPS: Record<string, Record<string, string>> = { IPC_COMMANDS, IPC_EVENTS };

/** The channel a registration's first argument names: `IPC_COMMANDS.X`, a shared constant, or a literal. */
function channelOf(expression: string): string {
	const literal = /^"([^"]+)"$/.exec(expression);
	if (literal?.[1]) return literal[1];
	const [group, key] = expression.split(".");
	const value = key && group ? GROUPS[group]?.[key] : NAMED[expression];
	if (typeof value !== "string") throw new Error(`Unresolved channel expression: ${expression}`);
	return value;
}

/** Every `ipc.handle(…)` / `ipc.on(…)` channel in main's sources, by direction. */
function registeredChannels(): { invoke: string[]; send: string[] } {
	const invoke: string[] = [];
	const send: string[] = [];
	const files = fs.readdirSync(MAIN, { recursive: true, encoding: "utf8" });
	for (const file of files) {
		if (!file.endsWith(".ts") || file.endsWith(".test.ts") || file.endsWith("ipc-registry.ts")) continue;
		const source = fs.readFileSync(path.join(MAIN, file), "utf8");
		for (const match of source.matchAll(/\bipc\.(handle|on)\(\s*([^,\s]+)\s*,/g)) {
			const [, method, expression] = match;
			if (!expression) continue;
			(method === "handle" ? invoke : send).push(channelOf(expression));
		}
	}
	return { invoke: invoke.sort(), send: send.sort() };
}

function policyChannels(dir: "invoke" | "send" | "push"): string[] {
	return Object.entries(IPC_POLICY)
		.filter(([, policy]) => policy.dir === dir)
		.map(([channel]) => channel)
		.sort();
}

/** The push channels the renderer API subscribes to: every `on…` function, called once. */
function subscribedChannels(): string[] {
	const channels: string[] = [];
	const api = createOmpApi({
		invoke: async () => undefined as never,
		send: () => {},
		on: channel => {
			channels.push(channel);
			return () => {};
		},
	});
	const visit = (node: unknown): void => {
		if (typeof node !== "object" || node === null) return;
		for (const [name, value] of Object.entries(node)) {
			if (typeof value === "function" && /^on[A-Z]/.test(name)) value(() => {});
			else visit(value);
		}
	};
	visit(api);
	return [...new Set(channels)].sort();
}

describe("IPC channel policy", () => {
	it("gives each core channel the direction the shell hands the core (channels.json, `ipc_router::route_core`)", () => {
		// The shell starts a core's routes without main: the policy in `ipc.start` is channels.json by direction.
		const shellPolicy = Object.fromEntries([
			...CORE_IPC.invoke.map(channel => [channel, "invoke"]),
			...CORE_IPC.send.map(channel => [channel, "send"]),
		]);
		const fromPolicy = Object.fromEntries(
			Object.keys(shellPolicy).map(channel => [
				channel,
				(IPC_POLICY as Record<string, { dir: string }>)[channel]?.dir,
			]),
		);
		expect(fromPolicy).toEqual(shellPolicy);
	});

	it("gives every invoke and send channel exactly one owner: main, the shell or the core", () => {
		const { invoke, send } = registeredChannels();
		const native = [...NATIVE.invoke, ...NATIVE.send];
		const coreIpc = [...CORE_IPC.invoke, ...CORE_IPC.send];
		// Channels the core's web router answers for a page itself (`mode: "core"`): main registers no handler for them.
		const coreRouter = Object.entries(IPC_POLICY)
			.filter(([, policy]) => policy.mode === "core")
			.map(([channel, policy]) => ({ channel, dir: policy.dir }));
		const coreWeb = coreRouter.map(({ channel }) => channel);
		expect(new Set(invoke).size).toBe(invoke.length);
		expect(new Set(send).size).toBe(send.length);
		expect(new Set(native).size).toBe(native.length);
		expect(new Set(coreIpc).size).toBe(coreIpc.length);
		expect([...invoke, ...send].filter(channel => native.includes(channel) || coreIpc.includes(channel))).toEqual([]);
		expect(native.filter(channel => coreIpc.includes(channel))).toEqual([]);
		expect([...invoke, ...send, ...native, ...coreIpc].filter(channel => coreWeb.includes(channel))).toEqual([]);
		const coreWebOf = (dir: string) => coreRouter.filter(entry => entry.dir === dir).map(({ channel }) => channel);
		expect([...invoke, ...NATIVE.invoke, ...CORE_IPC.invoke, ...coreWebOf("invoke")].sort()).toEqual(
			policyChannels("invoke"),
		);
		expect([...send, ...NATIVE.send, ...CORE_IPC.send, ...coreWebOf("send")].sort()).toEqual(policyChannels("send"));
		// The remaining-work meter of docs/rust-node-removal.md: main serves 0 page channels; every invoke/send
		// channel routes directly to the shell or to momo-core.
		const remaining = [...invoke, ...send].sort();
		expect(remaining).toEqual([]);
		console.info(
			`[ipc] main serves ${remaining.length} page channels, the shell ${native.length}, the core ${coreIpc.length + coreWeb.length}`,
		);
	});

	it("classifies exactly the push channels the renderer API listens to", () => {
		expect(subscribedChannels()).toEqual(policyChannels("push"));
	});

	it("serves pairing administration to a device holding pairing-admin (item 216) and refuses only the window-bound channels", () => {
		for (const channel of mobileWeb.MOBILE_WEB_ADMIN_CHANNELS)
			expect(IPC_POLICY[channel], channel).toEqual({ dir: "invoke", permission: "pairing-admin", mode: "pass" });
		const boundary = Object.entries(IPC_POLICY).filter(([, policy]) => policy.mode === "boundary");
		expect(boundary.map(([channel]) => channel).sort()).toEqual(
			[
				IPC_COMMANDS.WSL_PROJECT_GET,
				IPC_COMMANDS.WSL_PROJECT_SET,
				accountChannels.REMOTE_ACCOUNTS,
				IPC_COMMANDS.OPEN_BOT_CHAT,
				preview.PREVIEW_PROFILES,
				PROFILES_COMMAND,
				VMS_COMMAND,
				IPC_COMMANDS.UPDATER_LOCAL_BUILD,
			].sort(),
		);
		const pairing = Object.entries(IPC_POLICY).filter(
			([, policy]) => policy.dir !== "push" && policy.permission === "pairing-admin",
		);
		expect(pairing.map(([channel]) => channel).sort()).toEqual(
			[...mobileWeb.MOBILE_WEB_ADMIN_CHANNELS, IPC_COMMANDS.WSL_PROJECT_GET, IPC_COMMANDS.WSL_PROJECT_SET].sort(),
		);
		// CLI login status matches `add-cli-start` permission (`accounts-admin`, never `workspace`) so
		// paired admins who start CLI login can poll their own `loginId` while workspace clients stay refused.
		expect(IPC_POLICY[accountChannels.ACCOUNTS_CLI_LOGIN_STATUS]).toEqual({
			dir: "invoke",
			permission: "accounts-admin",
			mode: "pass",
		});
	});

	it("pushes another window's file changes only to a device that may read the files (F02 delta review 4, blocker 2)", () => {
		const fsChanged = IPC_POLICY[IPC_EVENTS.FS_CHANGED];
		expect(fsChanged).toMatchObject({ dir: "push", permission: "workspace" });
		expect(IPC_POLICY[IPC_COMMANDS.FS_LIST]).toMatchObject({ permission: "workspace" });
	});

	it("pushes the CLI tools' state only to a device that may read it", () => {
		expect(IPC_POLICY[IPC_EVENTS.CLI_TOOLS_STATE]).toMatchObject({ dir: "push", permission: "workspace" });
		expect(IPC_POLICY[IPC_COMMANDS.CLI_TOOLS_GET_STATE]).toMatchObject({ permission: "workspace" });
	});

	it("says what the web side does for every channel it does not pass through", () => {
		for (const [channel, policy] of Object.entries(IPC_POLICY) as [IpcChannel, (typeof IPC_POLICY)[IpcChannel]][]) {
			if (policy.mode === "pass" || policy.mode === "boundary" || policy.mode === "core") continue;
			expect(policy.web.trim(), channel).not.toBe("");
		}
	});

	it("gates accounts:changed and orchestration:changed push events with the same workspace permission as their read channels", () => {
		const accountsListPolicy = IPC_POLICY[accountChannels.ACCOUNTS_LIST];
		const orchGetPolicy = IPC_POLICY[accountChannels.ORCHESTRATION_GET];
		const accountsChangedPolicy = IPC_POLICY[accountChannels.ACCOUNTS_CHANGED];
		const orchChangedPolicy = IPC_POLICY[accountChannels.ORCHESTRATION_CHANGED];
		expect(accountsChangedPolicy).toEqual({
			dir: "push",
			mode: "pass",
			permission: "permission" in accountsListPolicy ? accountsListPolicy.permission : undefined,
		});
		expect(orchChangedPolicy).toEqual({
			dir: "push",
			mode: "pass",
			permission: "permission" in orchGetPolicy ? orchGetPolicy.permission : undefined,
		});
		expect("permission" in accountsChangedPolicy && accountsChangedPolicy.permission).toBe("workspace");
		expect("permission" in orchChangedPolicy && orchChangedPolicy.permission).toBe("workspace");
	});

	it("keeps installing, turning on and approving plugins and their panels and editors to extensions-admin", () => {
		expect(rpcCommandPermission({ type: "plugin_ui_consent" })).toBe("extensions-admin");
		for (const action of ["install", "uninstall", "upgrade", "add", "remove", "update"])
			expect(rpcCommandPermission({ type: "marketplace_action", action }), action).toBe("extensions-admin");
		expect(rpcCommandPermission({ type: "set_plugin_enabled" })).toBe("extensions-admin");
		expect(rpcCommandPermission({ type: "set_plugin_features" })).toBe("extensions-admin");
		// Reads stay with the channel's own `workspace`.
		expect(rpcCommandPermission({ type: "marketplace_action", action: "list_available" })).toBeUndefined();
		for (const type of ["get_plugin_ui", "read_plugin_ui_surface", "get_plugins", "prompt", "toString", "__proto__"])
			expect(rpcCommandPermission({ type }), type).toBeUndefined();
		expect(new Set<string>(Object.values(RPC_COMMAND_PERMISSIONS))).toEqual(new Set(["extensions-admin"]));
	});
});
