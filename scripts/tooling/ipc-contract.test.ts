import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
import core from "../../native/momo/crates/core/src/ipc/channels.json";
import paired from "../../native/momo/crates/core/src/ipc/paired-shell.json";
import web from "../../native/momo/crates/remote/src/web/desktop-policy.json";
import shell from "../../native/momo/crates/tauri-shell/src/ipc_router.json";
import { BRIDGE_HEALTH_GET } from "../../src/shared/bridge-health";
import { IPC_COMMANDS, IPC_EVENTS } from "../../src/shared/ipc-types";
import { createOmpApi } from "../../src/shared/omp-api";
import { PREVIEW_VAULT } from "../../src/shared/preview";
import { WEB_PERMISSIONS } from "../../src/shared/web-protocol";

const channels = Object.entries(web.policy);
const source = (file: string) => readFileSync(new URL(`../../${file}`, import.meta.url), "utf8");

it("every window.omp call and subscription agrees with native ownership and paired direction", async () => {
	// Exercise closures too (targetCall, onActiveTab, the RPC client, etc.).
	// Only the transport is fake. No IPC or filesystem operation is performed.
	const seen = { invoke: new Set<string>(), send: new Set<string>(), push: new Set<string>() };
	const api = createOmpApi({
		async invoke<T>(channel: string) {
			seen.invoke.add(channel);
			return { chats: 0, workers: 0, kept: 0, digest: "0".repeat(64) } as T;
		},
		send: channel => {
			seen.send.add(channel);
		},
		on: channel => {
			seen.push.add(channel);
			return () => {};
		},
	});
	async function visit(group: object) {
		for (const method of Object.values(group) as unknown[]) {
			if (typeof method === "function") {
				await method({ type: "get_state", command: { type: "get_state" } }, new File([], "empty.txt"));
			} else if (method && typeof method === "object") await visit(method);
		}
	}
	await visit(api);
	// Only the native window API exposes credential management. A paired renderer
	// must never serialize a password onto its transport, even with all grants.
	expect(api.preview.vault).toBeUndefined();
	expect(shell.invoke).toContain(PREVIEW_VAULT);
	expect(web.policy).not.toHaveProperty(PREVIEW_VAULT);
	expect(paired).not.toHaveProperty(PREVIEW_VAULT);
	await api.accountTarget?.("host").accounts.list();
	// Only momo_app calls this read. Only the web router accepts dirty-file reports.
	seen.invoke.add(BRIDGE_HEALTH_GET);
	for (const dir of ["invoke", "send", "push"] as const) {
		const declared = channels
			.filter(([, rule]) => rule.dir === dir)
			.map(([name]) => name)
			.sort();
		expect([...seen[dir]].sort(), dir).toEqual(declared);
		if (dir !== "push") {
			const registered = [...core[dir], ...shell[dir]];
			if (dir === "invoke") registered.push(IPC_COMMANDS.FILE_EDIT_REPORT);
			expect(registered.sort(), dir).toEqual(dir === "invoke" ? [...declared, PREVIEW_VAULT].sort() : declared);
		}
	}
	for (const name of [...Object.values(IPC_COMMANDS), ...Object.values(IPC_EVENTS)]) {
		expect(web.policy, name).toHaveProperty(name);
	}
});

it("keeps the browser's local overrides out of the paired shell relay", () => {
	const local = new Set<string>([
		IPC_COMMANDS.SESSION_CONSUME_PENDING,
		IPC_COMMANDS.SYSTEM_OPEN_DIALOG,
		IPC_COMMANDS.SYSTEM_SAVE_DIALOG,
		IPC_COMMANDS.SYSTEM_SAVE_IMAGE,
		IPC_EVENTS.TRAY_STATE_PUSH,
		IPC_EVENTS.PROGRESS_SET,
	]);
	// Web-only overrides must have a real shim. Some overrides also offer a
	// separate "on computer" action which still needs the shell handler.
	const shim = source("src/renderer/web/shim.ts");
	const overrides = shim.split("const invokeOverrides:")[1].split("const pageChannels:")[0];
	const hostActions = shim.split("const host: HostActions =")[1].split("};")[0];
	const routed = [...shell.invoke, ...shell.send].filter(key => {
		if (key === PREVIEW_VAULT) return false;
		const entry = Object.entries({ ...IPC_COMMANDS, ...IPC_EVENTS }).find(([, name]) => name === key);
		expect(entry, key).toBeDefined();
		const token = entry?.[0];
		const override = new RegExp(`\\[[CE]\\.${token}\\]:`).test(overrides);
		expect(web.policy, key).toHaveProperty(key, expect.objectContaining({ mode: override ? "web" : "pass" }));
		const forwarded = !override || hostActions.includes(`(C.${token},`);
		expect(forwarded, key).toBe(!local.has(key));
		return forwarded;
	});
	expect(Object.keys(paired).sort()).toEqual(routed.sort());
	for (const [name, dir] of Object.entries(paired)) {
		expect(web.policy).toHaveProperty(name, expect.objectContaining({ dir }));
	}
	for (const [name, rule] of [...channels, ...Object.entries(web.webChannels)]) {
		if (rule.dir !== "push" || "permission" in rule) expect(WEB_PERMISSIONS, name).toContain(rule.permission);
	}
	const host = source("native/momo/crates/core/src/hub/desktop/host.rs");
	for (const key of [...Object.keys(web.host), ...Object.keys(web.device)]) {
		expect(host).toContain(`["${key}"]`);
	}
	execFileSync("bun", ["native/momo/crates/remote/src/web/desktop-policy.ts", "--check"]);
});

it("classifies each RpcCommand exactly once for host and paired quota accounting", () => {
	const union = source("src/shared/rpc-types.ts")
		.split("export type RpcCommand =")[1]
		.split("export interface RpcResponseSuccess")[0];
	const commands = new Set(Array.from(union.matchAll(/\btype:\s*"([^"]+)"/g), match => match[1]));
	const conditional = ["switch_leaf", "set_goal"];
	expect([...web.freeCommands, ...web.modelCommands, ...conditional].sort()).toEqual([...commands].sort());
	for (const name of [...web.hostOnly, ...Object.keys(web.rpcPermissions)]) expect(commands).toContain(name);
});

// Commands are split between direct lane admission, GUI services and the
// internal controllers. Do not include snapshots, wire policies or fixtures
// here: those would still mention a command after its dispatch was removed.
it("accounts for RPC names in the native dispatchers and internal controllers", () => {
	const rust = (path: string) =>
		source(`native/momo/crates/${path}.rs`)
			.split(/#\[cfg\(test\)\]\s*mod tests\s*\{/)[0]
			.replace(/^\s*\/\/.*$/gm, "");
	const sidecar = rust("agentctl/src/sidecar/mod");
	const gui = sidecar.split("enum GuiBridgeCommand {")[1].split("}")[0];
	const commands = new Set(
		Array.from(gui.matchAll(/(\w+),/g), ([, variant]) =>
			variant.replace(/(?!^)[A-Z]/g, letter => `_${letter}`).toLowerCase(),
		),
	);
	// Extract only the dispatch arms, never an argument, returned value or
	// test. In particular the Git field "branch" is not the branch RPC.
	const names = (arms: string) => {
		for (const [, name] of arms.matchAll(/"([a-z_0-9]+)"/g)) commands.add(name);
	};
	const dispatch = (code: string) => {
		for (const [arm] of code.matchAll(
			/^\s*(?:\|\s*)?"[a-z_0-9]+"(?:\s*\|\s*"[a-z_0-9]+")*\s*(?:=>|if\b)|matches!\(\s*kind,\s*[^)]*\)|\bkind == "[a-z_0-9]+"/gm,
		))
			names(arm);
	};
	for (const file of [
		"core/src/pool/desktop_gui",
		"core/src/pool/desktop_gui/mcp",
		"core/src/pool/desktop_gui/repository",
		"core/src/pool/desktop_gui/session",
		"core/src/pool/desktop_gui/session_extra",
		"core/src/pool/desktop_gui/dictation",
	])
		dispatch(rust(file));
	dispatch(sidecar.split("impl LocalCommand {")[1].split("type LocalResult")[0]);
	dispatch(rust("agentctl/src/sidecar/lane_gui").split("impl PageGui {")[1].split("\n}")[0]);
	const adapters = sidecar.split("pub async fn command_for_spawn(")[1].split("let timeout_fault")[0];
	dispatch(adapters);
	// A control tool records the call on the adapter. The form command and
	// its extension_ui_response are the only parts of this pair in RpcCommand.
	commands.delete("agent_control_a2ui_call");
	for (const [, arms] of rust("core/src/pool/mod").matchAll(/"pageGui" if matches!\(.*?Some\(([^)]+)\)/g)) names(arms);
	const privateCommands: Record<string, string> = {
		get_state: "core/src/ipc/rpc/state",
		set_plan_mode: "core/src/ipc/rpc",
		agent_turn_scope: "base/src/control",
		standing_sections_set: "base/src/control",
		agent_control_confirm: "core/src/pool/desktop_control/callbacks",
		agent_control_note: "core/src/pool/desktop_control/callbacks",
		agent_control_answer: "agentctl/src/agentctl/service/attach",
		agent_control_attachment: "agentctl/src/agentctl/service/attach",
		agent_control_judge: "agentctl/src/agentctl/service/work",
		negotiate_protocol: "agentctl/src/sidecar/lane",
		set_event_filter: "agentctl/src/sidecar/lane",
		set_host_tools: "agentctl/src/sidecar/lane",
		set_ask_dialog: "agentctl/src/sidecar/lane",
		promote_queued_message: "agentctl/src/sidecar/queue_commands",
		remove_queued_message: "agentctl/src/sidecar/queue_commands",
	};
	for (const [name, file] of Object.entries(privateCommands)) {
		expect(rust(file)).toContain(`"${name}"`);
		commands.add(name);
	}
	// Legacy envelope, replaced by direct slot grants and revocations.
	expect(rust("agentctl/src/sidecar/tab_commands")).toContain("fn desktop_slot_method(");
	commands.add("desktop_slot_bridge");
	expect([...commands].sort()).toEqual([...web.modelCommands, ...web.freeCommands, "switch_leaf", "set_goal"].sort());
});
