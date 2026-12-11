/** Live stock and paired-host handles for the core's diagnostic bundle export. */
import type { DiagnosticBundleRequest } from "../shared/diagnostic-bundle";
import { ipcErrorCode, isIpcErrorCode } from "../shared/ipc-error-codes";
import type { IpcFsReadBinaryResult } from "../shared/ipc-types";
import { timeoutForCommand } from "../shared/rpc-client";
import type { RpcCommand } from "../shared/rpc-types";
import { CorePort } from "./core/ports";
import { CORE_EXITED, core } from "./core/process";
import type { SidecarPool } from "./sidecar-pool";
import type { SidecarLike } from "./sidecar-types";
import type { CoreIpcPortCall, IpcCaller } from "./web/ipc-registry";

export interface BundleTab {
	tabId: string;
	sidecar: Pick<SidecarLike, "cwd" | "rpcClient" | "device">;
}

export interface DiagnosticBundleDeps {
	tabFor(caller: IpcCaller, request: DiagnosticBundleRequest): BundleTab | null;
	readHostFile(tab: BundleTab & { device: string }, file: string): Promise<IpcFsReadBinaryResult>;
}

/** `DiagnosticBundleDeps.tabFor` over the pool: a tab id means this window's tab, a session file means whichever tab runs it. */
export function poolTabFor(
	pool: Pick<SidecarPool, "tabTarget" | "sessionOwner" | "sidecarOf">,
): DiagnosticBundleDeps["tabFor"] {
	return (caller, request) => {
		if (request.tabId !== undefined) {
			return caller.win ? pool.tabTarget(caller.win, request.tabId) : null;
		}
		const owner = request.sessionPath ? pool.sessionOwner(request.sessionPath, request.device) : null;
		const sidecar = owner ? pool.sidecarOf(owner.tabId) : null;
		return owner && sidecar ? { tabId: owner.tabId, sidecar } : null;
	};
}

let nextHandle = 0;

/** Pin the sidecar across the native dialog, and the exact RPC client that produced an archive until its discard. */
function bindArchives(
	deps: DiagnosticBundleDeps,
	resolveCaller: (call: CoreIpcPortCall) => IpcCaller,
	generation: number,
) {
	interface Held {
		tab: BundleTab;
		discard?: () => Promise<void>;
	}
	const held = new Map<number, Held>();
	const release = async (id: number) => {
		const handle = held.get(id);
		held.delete(id);
		await handle?.discard?.();
	};
	const releaseAll = () => {
		for (const id of held.keys()) void release(id);
	};
	const port = new CorePort({
		openTab: (call: CoreIpcPortCall) => {
			if (core().generation !== generation) return null;
			const tab = deps.tabFor(resolveCaller(call), call.args?.[0] as DiagnosticBundleRequest);
			if (!tab) return null;
			const id = ++nextHandle;
			held.set(id, { tab });
			return { id, remote: tab.sidecar.device !== undefined };
		},
		dump: async ({ args: [id, anonymized] }: { args: [number, boolean] }) => {
			const handle = held.get(id);
			const client = handle?.tab.sidecar.rpcClient;
			if (!handle || !client) return { error: "The session's omp is not connected", code: "sidecar_not_connected" };
			const dump: RpcCommand = { type: "dump_session_archive", anonymized };
			try {
				const response = await client.command(dump, timeoutForCommand(dump));
				if (!response.success)
					return { error: response.error, code: isIpcErrorCode(response.code) ? response.code : undefined };
				const data = response.data;
				if (data && typeof data === "object" && "path" in data && typeof data.path === "string" && data.path) {
					const command: RpcCommand = { type: "discard_session_archive", path: data.path };
					const discard = async () => {
						await client.command(command).catch(() => undefined);
					};
					// The core can die while stock is still writing. Its old handle cannot attach to the next generation.
					if (held.has(id)) handle.discard = discard;
					else await discard();
				}
				return { archive: data };
			} catch (error) {
				return { error: error instanceof Error ? error.message : String(error), code: ipcErrorCode(error) };
			}
		},
		readHost: async ({ args: [id, file] }: { args: [number, string] }) => {
			const tab = held.get(id)?.tab;
			const device = tab?.sidecar.device;
			if (!tab || device === undefined) throw new Error("The paired session is no longer connected");
			try {
				return await deps.readHostFile({ ...tab, device }, file);
			} catch (error) {
				return {
					ok: false,
					error: error instanceof Error ? error.message : String(error),
					code: ipcErrorCode(error),
				};
			}
		},
		release: ({ args: [id] }: { args: [number] }) => release(id),
	});
	const connect = () => {
		void core()
			.call("diagnosticBundle.ipcPort", { port: port.id }, { generation })
			.catch(() => {});
	};
	connect();
	return {
		generation,
		connect,
		releaseAll,
		close() {
			releaseAll();
			port.close();
		},
	};
}

export function registerDiagnosticBundleIpc(
	deps: DiagnosticBundleDeps,
	resolveCaller: (call: CoreIpcPortCall) => IpcCaller,
): { close(): void } {
	let binding: ReturnType<typeof bindArchives> | undefined;
	const connect = (generation: number) => {
		if (!generation || generation !== core().generation) return;
		if (binding?.generation === generation) return binding.connect();
		binding?.close();
		binding = bindArchives(deps, resolveCaller, generation);
	};
	const offReady = core().on("ready", (_event, _bin, generation) => connect(generation));
	const offExited = core().on(CORE_EXITED, (_event, _bin, generation) => {
		if (binding?.generation === generation) binding.releaseAll();
	});
	void core()
		.waitReady()
		.catch(() => {});
	connect(core().generation);
	return {
		close() {
			offReady();
			offExited();
			binding?.close();
		},
	};
}
