import * as os from "node:os";
import { ipcErrorCode } from "../../shared/ipc-error-codes";
import {
	SCRATCH_TERMINAL_TAB,
	TERMINAL_OUTPUT_BUDGET,
	TERMINAL_POLL_MAX_WAIT_MS,
	type TerminalLeaseState,
	type TerminalOperation,
	type TerminalShell,
	type TerminalSnapshot,
	terminalOwnerKey,
} from "../../shared/terminal-types";
import { controlEnvFor } from "../control-socket/env";
import type { CorePort, PortHandlers } from "../core/ports";
import { core } from "../core/process";
import type { RemoteDevices } from "../remote/devices";
import type { SidecarPool } from "../sidecar-pool";
import { sshTerminalCommand } from "../ssh/ipc";
import { stockHelperHost } from "../stock-helper";
import { isWebWindow } from "../web/client-window";
import type { IpcCaller } from "../web/ipc-registry";
import { terminalReadOptions } from "./agent-tool";
import { disposeTerminals, readTerminalOutput, terminalRequest, validPageOperation } from "./requests";
import { detectShells } from "./shells";

const owners = new Set<string>();
/** The tabs of this computer whose terminals run now (the cleanup scan's `running-terminal`). */
export function tabsWithTerminals(): string[] {
	return [...owners].map(owner => owner.slice(owner.indexOf(":") + 1));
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
export interface TerminalIpcPortCall {
	args?: unknown[];
	caller?: {
		window?: number | null;
		connId?: string | null;
		deviceId?: string | null;
	};
}

/** Terminal IPC (`terminal:shells`, `terminal:request`) routes directly from tauri-shell to momo-core (`termhistory.rs`). */
export function registerTerminalIpc(
	bindCorePort: (rpcMethod: string, handlers: PortHandlers) => CorePort,
	callerFromPort: (call: TerminalIpcPortCall) => IpcCaller,
	pool: SidecarPool,
	remoteDevices: Pick<RemoteDevices, "request">,
): void {
	const released = pool.onTabReleased;
	pool.onTabReleased = (tabId, exited) => {
		for (const owner of owners) {
			if (!owner.endsWith(`:${tabId}`)) continue;
			owners.delete(owner);
			disposeTerminals(owner);
		}
		released?.(tabId, exited);
	};
	bindCorePort("terminal.ipcPort", {
		// A paired host's tab lists and runs the host's shells (C114).
		shells: async (call: TerminalIpcPortCall): Promise<TerminalShell[]> => {
			const caller = callerFromPort(call);
			const tabId = call.args?.[0];
			const win = caller.win;
			const target = win && typeof tabId === "string" ? pool.tabTarget(win, tabId) : null;
			if (target?.device) return remoteDevices.request<TerminalShell[]>(target.device, "terminal.shells", {});
			return detectShells();
		},
		request: async (call: TerminalIpcPortCall) => {
			const caller = callerFromPort(call);
			const [tabId, operation] = (call.args ?? []) as [string, TerminalOperation];
			const win = caller.win;
			if (!validPageOperation(operation)) throw new Error("Invalid terminal operation");
			const viewer = caller.sender.id;
			// The quick terminal (Orca's floating terminal): this window's own, in the home folder, kept by no session.
			const scratch = tabId === SCRATCH_TERMINAL_TAB;
			const target = !scratch && win && typeof tabId === "string" ? pool.tabTarget(win, tabId) : null;
			if (!scratch && !target) throw new Error("Terminal tab not found");
			// The host owns the PTYs of its tabs and disposes them with the tab; its saved SSH hosts are not this computer's.
			if (target?.device) {
				if (operation.action === "create" && operation.ssh) throw new Error("Invalid terminal operation");
				return remoteDevices.request<TerminalSnapshot[]>(target.device, "terminal.request", {
					rtab: tabId,
					operation,
				});
			}
			// The tab's PTYs are one set whichever window shows it (multi-viewer), keyed by its owner window;
			// the owner's page going away closes them, a viewer's does not.
			const ownerWin = target?.winId ?? viewer;
			const owner = terminalOwnerKey(ownerWin, tabId);
			if (!owners.has(owner)) {
				owners.add(owner);
				if (caller.sender.id === ownerWin)
					caller.sender.once("destroyed", () => closeTabTerminals(ownerWin, tabId));
			}
			// A list is a long poll with an output budget (the acknowledgement is the viewer's next request): a web
			// viewer's whatever it asked for, a desktop window's as its viewport asks (bounded by validTerminalOperation).
			let forwarded: TerminalOperation = operation;
			if (operation.action === "list" && isWebWindow(viewer)) {
				forwarded = {
					...operation,
					waitMs: Math.min(operation.waitMs ?? 0, TERMINAL_POLL_MAX_WAIT_MS),
					budget: Math.min(operation.budget ?? TERMINAL_OUTPUT_BUDGET, TERMINAL_OUTPUT_BUDGET),
				};
			}
			// A saved SSH host's terminal runs its `ssh` (Settings › SSH, the core's checked arguments) in place of a shell.
			if (operation.action === "create" && operation.ssh) {
				const { ssh, ...create } = operation;
				const { bin, args } = await sshTerminalCommand(ssh);
				forwarded = { ...create, program: { path: bin, args } };
			}
			// A terminal of a tab the phone page owns is told control is off, as that tab's omp is. A tab that closes while
			// this is on its way (the lazy Bun worker starting) gets nothing back and keeps no terminal (`terminalRequest`).
			const host = stockHelperHost();
			const result = await terminalRequest(
				owner,
				target?.sidecar.cwd ?? os.homedir(),
				forwarded,
				controlEnvFor(isWebWindow(ownerWin)),
				viewer,
				target ? target.sessionFile : undefined,
			);
			if (!result.length) return result;
			const standings = await core().call<TerminalLeaseState[]>("terminal.viewerSeen", {
				host,
				owner,
				viewer,
				ids: result.map(snapshot => snapshot.id),
				now: Date.now(),
			});
			if (!owners.has(owner)) return [];
			for (const [i, snapshot] of result.entries()) snapshot.lease = standings.result[i];
			return result;
		},
	});
}
