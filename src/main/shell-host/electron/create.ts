/**
 * Builds the `electron` module object over a host connection and its facts: what `require("electron")` returns in
 * main. `index.ts` makes the one real instance; tests make their own
 * over a fake shell.
 */
import type { HostFacts } from "../facts";
import { App, type InitState } from "./app";
import { createWindowClasses } from "./browser-window";
import { createDesktopModules } from "./desktop";
import { Host, type HostClient } from "./host";
import { IpcMain, serveIpc } from "./ipc-main";
import { createMenuModule } from "./menu";
import { NativeImage } from "./native-image";
import { createNet } from "./net";
import { createSafeStorage, keychainFetcher } from "./safe-storage";
import { DEFAULT_PARTITION, Session, serveDownloads } from "./session";
import { servePages, WebContents, webContentsModule } from "./web-contents";

/** The events the shell's Preview tab table asks of its pages (`tabs/table.rs` `WATCHED`). */
const PREVIEW_WATCHED = ["console-message", "input-event", "will-frame-navigate"];

export interface CreateOptions {
	/** Ends the process; tests replace it. */
	exitProcess?(code: number): void;
	/** Whether to set `process.resourcesPath` and `process.versions` (the real instance does). */
	patchProcess?: boolean;
}

/** Requests for windows and pages wait for `app.init`'s answer (the shell's `ready`); `app.*` and `hello` never wait. */
function gated(client: HostClient, ready: Promise<void>): HostClient {
	const isEarly = (method: string): boolean => method === "hello" || method.startsWith("app.");
	return {
		get closed() {
			return client.closed;
		},
		onClose: listener => client.onClose(listener),
		request: async (method, params, options) => {
			if (!isEarly(method)) await ready;
			return client.request(method, params, options);
		},
		call: async (method, params, options) => {
			if (!isEarly(method)) await ready;
			return client.call(method, params, options);
		},
		event: (name, data, bin) => client.event(name, data, bin),
		handle: (method, handler) => client.handle(method, handler),
		on: (name, listener) => client.on(name, listener),
	};
}

export function createElectron(client: HostClient, facts: HostFacts, options: CreateOptions = {}) {
	const { promise: ready, resolve: markReady } = Promise.withResolvers<void>();
	const host = new Host(gated(client, ready), facts);
	if (options.patchProcess) {
		Object.defineProperty(process, "resourcesPath", {
			value: facts.resourcesPath,
			configurable: true,
			writable: true,
		});
		Object.defineProperty(process.versions, "shell", { value: facts.versions.shell, configurable: true });
		// Electron's own call, answered from the shell's facts (Node has none).
		Object.defineProperty(process, "getSystemVersion", { value: () => facts.os.version, configurable: true });
	}

	const initState: InitState = { schemes: [] };
	let closeAll: () => Promise<boolean> = async () => true;
	const app = new App(host, initState, {
		closeWindows: () => closeAll(),
		initAnswered: () => markReady(),
		...(options.exitProcess ? { exitProcess: options.exitProcess } : {}),
	});

	const sessions = new Map<string, Session>();
	const sessionFor = (partition: string, cache?: boolean): Session => {
		let found = sessions.get(partition);
		if (!found) {
			found = new Session(host, partition, { cache });
			sessions.set(partition, found);
		}
		return found;
	};
	serveDownloads(host, partition => sessions.get(partition));
	servePages(host);

	const { BrowserWindow, WebContentsView, closeAll: closeWindows } = createWindowClasses(host, app, sessionFor);
	closeAll = closeWindows;

	const ipcMain = new IpcMain();
	serveIpc(host, ipcMain);

	const desktop = createDesktopModules(host, { focusedWindowId: () => BrowserWindow.getFocusedWindow()?.id });
	const menus = createMenuModule(host, { focusedWindow: () => BrowserWindow.getFocusedWindow() });

	const session = {
		get defaultSession(): Session {
			return sessionFor(DEFAULT_PARTITION);
		},
		fromPartition: (partition: string, sessionOptions?: { cache?: boolean }): Session =>
			sessionFor(partition, sessionOptions?.cache),
	};

	const protocol = {
		registerSchemesAsPrivileged(schemes: InitState["schemes"]): void {
			if (app.isReady())
				throw new Error("protocol.registerSchemesAsPrivileged should be called before app is ready");
			initState.schemes.push(...schemes);
		},
		/** The app session's opt-in to a scheme the shell serves from the core (`Protocol.handleNative`). */
		handleNative: (scheme: string): void => session.defaultSession.protocol.handleNative(scheme),
		unhandle: (scheme: string): void => session.defaultSession.protocol.unhandle(scheme),
		isProtocolHandled: (scheme: string): boolean => session.defaultSession.protocol.isProtocolHandled(scheme),
	};

	// The Preview pages the shell's tab table made (tauri-shell/src/preview/tabs), borrowed by main's agent relay. The
	// table watches the same events; the shell keeps reporting them while main listens too.
	const previewPages = {
		adopt(id: number, partition: string): WebContents {
			const known = host.pages.get(id);
			if (known instanceof WebContents) return known;
			return new WebContents(host, id, { partition, watching: PREVIEW_WATCHED }, sessionFor);
		},
		release(page: WebContents): void {
			page.release();
		},
	};

	return {
		previewPages,
		app,
		BrowserWindow,
		WebContentsView,
		webContents: webContentsModule(host),
		session,
		protocol,
		ipcMain,
		...menus,
		dialog: desktop.dialog,
		clipboard: desktop.clipboard,
		shell: desktop.shell,
		Notification: desktop.Notification,
		screen: desktop.screen,
		nativeTheme: desktop.nativeTheme,
		systemPreferences: desktop.systemPreferences,
		powerMonitor: desktop.powerMonitor,
		powerSaveBlocker: desktop.powerSaveBlocker,
		net: createNet(host),
		nativeImage: {
			createEmpty: NativeImage.createEmpty,
			createFromBuffer: NativeImage.createFromBuffer,
			createFromPath: NativeImage.createFromPath,
			createFromDataURL: NativeImage.createFromDataURL,
		},
		safeStorage: createSafeStorage(facts.exe, facts.safeStorage, {
			warn: message => host.warn(message),
			fetchKey: keychainFetcher(facts.exe, facts.paths.userData),
		}),
	};
}

export type ElectronShim = ReturnType<typeof createElectron>;
