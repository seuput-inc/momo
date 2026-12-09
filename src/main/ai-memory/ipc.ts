/**
 * Desktop OS-action port handlers for `window.omp.aiMemory` (`open-web`, `copy-web-password`, `reveal-data`).
 *
 * All 26 `ai-memory:*` channels route directly from `tauri-shell` to `momo-core` (`crates/services/src/aimemory/ipc.rs`):
 * 23 run directly against the local ai-memory service/server in Rust, and these 3 desktop OS actions forward over
 * `aimemory.osIpcPort` to Node's shell/clipboard host dependencies.
 */
import { CorePort } from "../core/ports";
import { core } from "../core/process";
import type { AiMemoryService } from "./service";

export interface AiMemoryIpcDeps {
	/** http(s) only; main checks the host before calling. */
	openExternal: (url: string) => Promise<void>;
	openPath: (path: string) => Promise<string>;
	copyPassword: (text: string) => Promise<void>;
}

export interface AiMemoryOsActions {
	openWeb(): Promise<void>;
	copyWebPassword(): Promise<void>;
	revealData(): Promise<void>;
}

export function createAiMemoryOsActions(
	service: Pick<AiMemoryService, "state" | "token">,
	deps: AiMemoryIpcDeps,
): AiMemoryOsActions {
	return {
		async openWeb() {
			const { webUrl } = service.state();
			if (!webUrl) throw new Error("Memory is not running");
			const url = new URL(webUrl);
			if (url.protocol !== "http:" || !["127.0.0.1", "localhost", "[::1]"].includes(url.hostname)) {
				throw new Error("Refusing to open a non-local address");
			}
			await deps.openExternal(url.href);
		},
		async copyWebPassword() {
			const token = await service.token();
			if (!token) throw new Error("Memory has no token yet");
			await deps.copyPassword(token);
		},
		async revealData() {
			const { dataDir } = service.state();
			if (!dataDir) throw new Error("The data folder is not known yet");
			const failure = await deps.openPath(dataDir);
			if (failure) throw new Error(failure);
		},
	};
}

export function registerAiMemoryIpc(
	service: Pick<AiMemoryService, "state" | "token">,
	deps: AiMemoryIpcDeps,
): { close(): void } {
	const actions = createAiMemoryOsActions(service, deps);
	const port = new CorePort({
		openWeb: () => actions.openWeb(),
		copyWebPassword: () => actions.copyWebPassword(),
		revealData: () => actions.revealData(),
	});
	const connect = () => {
		void core()
			.call("aimemory.osIpcPort", { port: port.id })
			.catch(() => {});
	};
	connect();
	const offReady = core().on("ready", connect);
	return {
		close() {
			offReady();
			port.close();
		},
	};
}
