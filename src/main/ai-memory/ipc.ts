/**
 * The desktop effects of `window.omp.aiMemory`'s three OS actions (`open-web`, `copy-web-password`, `reveal-data`).
 *
 * All 26 `ai-memory:*` channels route directly from `tauri-shell` to `momo-core` (`crates/services/src/aimemory/ipc.rs`).
 * The core reads the service's state and token and refuses there (a console that is not loopback http, no token yet,
 * no data folder yet); only the effect itself crosses `aimemory.osIpcPort` to main's shell host: open the console in
 * the browser, put the password in the clipboard's password slot (cleared after its timeout), open the data folder.
 */
import { CorePort } from "../core/ports";
import { core } from "../core/process";

export interface AiMemoryIpcDeps {
	/** http(s) only; the core checked the host before asking. */
	openExternal: (url: string) => Promise<void>;
	/** The shell's failure text, empty when the folder opened. */
	openPath: (path: string) => Promise<string>;
	copyPassword: (text: string) => Promise<void>;
}

/** What the core hands each ask: the page's caller and the one argument it decided on. */
interface OsAsk {
	args: [string];
}

export function aiMemoryOsHandlers(deps: AiMemoryIpcDeps) {
	return {
		openExternal: ({ args: [url] }: OsAsk) => deps.openExternal(url),
		openPath: ({ args: [path] }: OsAsk) => deps.openPath(path),
		copyPassword: ({ args: [text] }: OsAsk) => deps.copyPassword(text),
	};
}

export function registerAiMemoryIpc(deps: AiMemoryIpcDeps): { close(): void } {
	const port = new CorePort(aiMemoryOsHandlers(deps));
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
