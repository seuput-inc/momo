import * as os from "node:os";
import { ipcErrorCode } from "../../shared/ipc-error-codes";
import {
	SCRATCH_TERMINAL_TAB,
	type TerminalOperation,
	type TerminalSnapshot,
	terminalOwnerKey,
} from "../../shared/terminal-types";
import { controlEnv } from "../control-socket/env";
import type { CorePort, PortHandlers } from "../core/ports";
import { core } from "../core/process";
import type { RemoteDevices } from "../remote/devices";
import type { SidecarPool } from "../sidecar-pool";
import { sshTerminalCommand } from "../ssh/ipc";
import { stockHelperHost } from "../stock-helper";
import type { IpcCaller } from "../web/ipc-registry";
import { terminalReadOptions } from "./agent-tool";
import { disposeTerminals, readTerminalOutput, terminalRequest } from "./requests";

const owners = new Map<string, object>();
/** The tabs of this computer whose terminals run now (the cleanup scan's `running-terminal`). */
export function tabsWithTerminals(): string[] {
	return [...owners.keys()].map(owner => owner.slice(owner.indexOf(":") + 1));
}
export function closeTabTerminals(windowId: number, tabId: string): void {
	const owner = terminalOwnerKey(windowId, tabId);
	if (owners.delete(owner)) disposeTerminals(owner);
}
/** Reads on the machine that owns this tab's PTYs. Unopened local tabs do not start a worker. */
export async function readTabTerminals(
	remoteDevices: Pick<RemoteDevices, "request">,
	tab: { tabId: string; webContentsId: number; cwd: string; device: string | undefined },
	args: Record<string, unknown>,
): Promise<string | null> {
	const read = terminalReadOptions(args);
	if (tab.device) {
		try {
			const text = await remoteDevices.request<unknown>(tab.device, "terminal.read", { rtab: tab.tabId, read });
			if (text !== null && typeof text !== "string") throw new Error("Invalid terminal.read response");
			return text;
		} catch (error) {
			if (ipcErrorCode(error) !== "unsupported") throw error;
		}
		// shortcut: protocol 1 hosts may only list PTYs; remove when protocol 2 requires terminal.read.
		const snapshots = await remoteDevices.request<TerminalSnapshot[]>(tab.device, "terminal.request", {
			rtab: tab.tabId,
			operation: { action: "list" },
		});
		if (!snapshots.length) return null;
		const pick = Number(read.pick) - 1;
		const rows = snapshots.map(({ exited, exitCode, error, output }, index) => ({
			exited,
			exitCode,
			error,
			output: index === pick ? output : undefined,
		}));
		const { bin } = await core().call(
			"terminal.projectLegacy",
			{},
			{ bin: Buffer.from(JSON.stringify({ rows, read })) },
		);
		if (!bin) throw new Error("Missing terminal.read response");
		return JSON.parse(Buffer.from(bin.buffer, bin.byteOffset, bin.byteLength).toString()) as string | null;
	}
	const owner = terminalOwnerKey(tab.webContentsId, tab.tabId);
	return owners.has(owner) ? readTerminalOutput(owner, tab.cwd, read) : null;
}
/** What the control socket's read-only `momo terminal` asks: one tab's terminals or all, with output from `offsets`. */
export interface AgentTerminalsQuery {
	tab?: string | null;
	offsets?: Record<string, number>;
}

/**
 * This computer's terminals of the tabs agents may see (`tabs`: hidden ones never come), for the core's read-only
 * `momo terminal`. A terminal is never started, written or closed here; an id in `offsets` also returns its output
 * from that offset. Paired devices' tabs and the scratch terminal are none of these.
 */
export async function agentTerminals(
	tabs: readonly { tabId: string; title: string }[],
	query: AgentTerminalsQuery,
	/** Test seams: the owners whose terminals run, and how one is asked. */
	seams: { owners?: Iterable<string>; request?: typeof terminalRequest } = {},
): Promise<{ host: string; terminals: unknown[] }> {
	const request = seams.request ?? terminalRequest;
	const titles = new Map(tabs.map(tab => [tab.tabId, tab.title]));
	const offsets = query.offsets ?? {};
	const terminals: unknown[] = [];
	for (const owner of [...(seams.owners ?? owners.keys())]) {
		const tab = owner.slice(owner.indexOf(":") + 1);
		const title = titles.get(tab);
		if (title === undefined || (query.tab && query.tab !== tab)) continue;
		const rows = await request(owner, os.homedir(), { action: "list", offsets }, {});
		for (const row of rows) {
			terminals.push({
				terminal: row.id,
				tab,
				sessionTitle: title,
				name: row.title ?? null,
				shell: row.shell ?? null,
				exited: row.exited,
				exitCode: row.exitCode ?? null,
				error: row.error ?? null,
				incarnation: row.incarnation ?? null,
				offset: row.offset,
				// A lone surrogate is no JSON string the core reads.
				output: (row.output ?? "").toWellFormed(),
				gap: row.gap === true,
			});
		}
	}
	return { host: stockHelperHost(), terminals };
}

export interface TerminalIpcPortCall {
	args?: unknown[];
	caller?: {
		window?: number | null;
		connId?: string | null;
		deviceId?: string | null;
	};
}

/** Terminal IPC (`terminal:shells`, `terminal:request`) routes directly from tauri-shell to momo-core (`ipc/terminal.rs`). */
export function registerTerminalIpc(
	bindCorePort: (rpcMethod: string, handlers: PortHandlers) => CorePort,
	callerFromPort: (call: TerminalIpcPortCall) => IpcCaller,
	pool: SidecarPool,
): void {
	const released = pool.onTabReleased;
	pool.onTabReleased = (tabId, exited) => {
		for (const owner of owners.keys()) {
			if (!owner.endsWith(`:${tabId}`)) continue;
			owners.delete(owner);
			disposeTerminals(owner);
		}
		released?.(tabId, exited);
	};
	bindCorePort("terminal.ipcPort", {
		tabDevice: (call: TerminalIpcPortCall) => {
			const { win } = callerFromPort(call);
			const tabId = call.args?.[0];
			return win && typeof tabId === "string" ? (pool.tabTarget(win, tabId)?.device ?? null) : null;
		},
		bindLocal: async (call: TerminalIpcPortCall) => {
			const caller = callerFromPort(call);
			const [tabId, operation] = call.args as [string, TerminalOperation];
			const win = caller.win;
			const viewer = caller.sender.id;
			// The quick terminal (Orca's floating terminal): this window's own, in the home folder, kept by no session.
			const scratch = tabId === SCRATCH_TERMINAL_TAB;
			const target = !scratch && win && typeof tabId === "string" ? pool.tabTarget(win, tabId) : null;
			if (!scratch && !target) throw new Error("Terminal tab not found");
			// The host owns the PTYs of its tabs and disposes them with the tab; its saved SSH hosts are not this computer's.
			if (target?.device) return target.device;
			// The tab's PTYs are one set whichever window shows it (multi-viewer), keyed by its owner window;
			// the owner's page going away closes them, a viewer's does not.
			const ownerWin = target?.winId ?? viewer;
			const owner = terminalOwnerKey(ownerWin, tabId);
			let binding = owners.get(owner);
			if (!binding) {
				binding = {};
				owners.set(owner, binding);
				if (caller.sender.id === ownerWin)
					caller.sender.once("destroyed", () => {
						if (owners.get(owner) === binding) closeTabTerminals(ownerWin, tabId);
					});
			}
			let forwarded = operation;
			// A saved SSH host's terminal runs its `ssh` (Settings › SSH, the core's checked arguments) in place of a shell.
			if (operation.action === "create" && operation.ssh) {
				const { ssh, ...create } = operation;
				const { bin, args } = await sshTerminalCommand(ssh);
				if (owners.get(owner) !== binding) return [];
				forwarded = { ...create, program: { path: bin, args } };
			}
			// Every terminal is told where the control socket is, a phone page's tab's too, as its omp is. A tab that closes
			// while this is on its way (the lazy Bun worker starting) gets nothing back and keeps no terminal (`terminalRequest`).
			const result = await terminalRequest(
				owner,
				target?.sidecar.cwd ?? os.homedir(),
				forwarded,
				controlEnv(),
				viewer,
				target ? target.sessionFile : undefined,
			);
			return owners.get(owner) === binding ? result : [];
		},
	});
}
