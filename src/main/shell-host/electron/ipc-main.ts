/**
 * `ipcMain`: the shell forwards an app page's `ipc.invoke`/`ipc.send` to main's handlers, with the canonical
 * `WebContents` as `event.sender`. Only an app window page may invoke or send. A Preview page has no `window.omp`;
 * its own JS dialogs are the shell's (a paired viewer's stream asks the viewer, `tauri-shell/src/preview/stream.rs`).
 */
import { EventEmitter } from "node:events";
import { decodeBin, encodeBin } from "./binary-json";
import type { Host } from "./host";
import { WebContents } from "./web-contents";

export interface IpcMainEvent {
	sender: WebContents;
	senderFrame: { url: string };
	frameId: number;
	processId: number;
	returnValue?: unknown;
	reply(channel: string, ...args: unknown[]): void;
}

export type IpcMainInvokeEvent = Omit<IpcMainEvent, "returnValue" | "reply">;

type InvokeListener = (event: IpcMainInvokeEvent, ...args: unknown[]) => unknown;

export class IpcMain extends EventEmitter {
	readonly #handlers = new Map<string, InvokeListener>();

	handle(channel: string, listener: InvokeListener): void {
		if (this.#handlers.has(channel)) throw new Error(`Attempted to register a second handler for '${channel}'`);
		this.#handlers.set(channel, listener);
	}

	handleOnce(channel: string, listener: InvokeListener): void {
		this.handle(channel, (event, ...args) => {
			this.removeHandler(channel);
			return listener(event, ...args);
		});
	}

	removeHandler(channel: string): void {
		this.#handlers.delete(channel);
	}

	/** Whether a handler (such as an e2e test override) is currently registered for `channel`. */
	hasHandler(channel: string): boolean {
		return this.#handlers.has(channel);
	}

	/** An invoke call from a page; rejects for a channel nobody handles, as Electron does. */
	async dispatchInvoke(event: IpcMainInvokeEvent, channel: string, args: unknown[]): Promise<unknown> {
		const handler = this.#handlers.get(channel);
		if (!handler) throw new Error(`No handler registered for '${channel}'`);
		return handler(event, ...args);
	}
}

export function serveIpc(host: Host, ipcMain: IpcMain): void {
	const eventFor = (wcId: number, frameUrl: string): IpcMainEvent | null => {
		const sender = host.pages.get(wcId);
		if (!(sender instanceof WebContents)) return null;
		return {
			sender,
			senderFrame: { url: frameUrl },
			frameId: 0,
			processId: 0,
			reply: (channel, ...args) => sender.send(channel, ...args),
		};
	};
	const appEvent = (wcId: number, frameUrl: string): IpcMainEvent => {
		const event = eventFor(wcId, frameUrl);
		if (!event || event.sender.windowId === undefined)
			throw new Error(`IPC from a page that is not an app window: ${wcId}`);
		return event;
	};
	host.client.handle(
		"ipc.invoke",
		async (params: { wcId: number; frameUrl: string; channel: string; args?: unknown[] }) => {
			const { reply: _reply, returnValue: _returnValue, ...event } = appEvent(params.wcId, params.frameUrl);
			return {
				value: encodeBin(
					await ipcMain.dispatchInvoke(event, params.channel, decodeBin(params.args ?? []) as unknown[]),
				),
			};
		},
	);
	host.client.on("ipc.send", (params: { wcId: number; frameUrl: string; channel: string; args?: unknown[] }) => {
		ipcMain.emit(
			params.channel,
			appEvent(params.wcId, params.frameUrl),
			...(decodeBin(params.args ?? []) as unknown[]),
		);
	});
}
