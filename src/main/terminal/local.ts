/**
 * The read-only views of this computer's Terminal panel terminals: `gui_terminal_read`, the control socket's
 * `momo terminal` and the cleanup scan. The core binds and ends them (`crates/core/src/ipc/terminal.rs`, B3-41);
 * these ask it which owners run now and read their output from the terminals worker.
 */
import * as os from "node:os";
import { ipcErrorCode } from "../../shared/ipc-error-codes";
import { type TerminalSnapshot, terminalOwnerKey } from "../../shared/terminal-types";
import { core } from "../core/process";
import type { RemoteDevices } from "../remote/devices";
import { stockHelperHost } from "../stock-helper";
import { terminalReadOptions } from "./agent-tool";
import { readTerminalOutput, terminalRequest } from "./requests";

/** The owners (`<owner window>:<tab>`) whose terminals run on this computer now. */
async function localTerminalOwners(): Promise<string[]> {
	return (await core().call<string[]>("terminal.localOwners")).result;
}

/** The tabs of this computer whose terminals run now (the cleanup scan's `running-terminal`). */
export async function tabsWithTerminals(): Promise<string[]> {
	return (await localTerminalOwners()).map(owner => owner.slice(owner.indexOf(":") + 1));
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
	return (await localTerminalOwners()).includes(owner) ? readTerminalOutput(owner, tab.cwd, read) : null;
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
	for (const owner of [...(seams.owners ?? (await localTerminalOwners()))]) {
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
