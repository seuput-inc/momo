/**
 * Mobile web's host side, assembled: the connected devices and the blocks, the desktop's say over a new device,
 * the server with its router, the virtual windows, uploads and blobs, and the desktop-facing handlers
 * (`WEB_DEVICES_*`, `WEB_BLOCKS_*`, the new-device notice and the approval dialog's events). `index.ts` creates one
 * `WebHost`; Mobile web's service (src/main/tailscale/) starts and stops its server and tells it the published
 * address and the secret path of its serve handler.
 */
import type { IpcPushTestResult } from "../../shared/ipc-types";
import { WEB_DEVICE_CONNECTED, WEB_GRANT_PRESETS, WEB_PAIRING_REQUEST } from "../../shared/mobile-web";
import type { UiLanguage } from "../../shared/ui-language";
import type { WebFeatures } from "../../shared/web-protocol";
import { CorePort } from "../core/ports";
import { core } from "../core/process";
import { MAIN_TEXT } from "../i18n-text";
import { readModelsText, writeModelsText } from "../models-config";
import { PeerQuota } from "../remote/peer-quota";
import type { TabActivity, TabFacts } from "../sidecar-pool";
import { stockHelperRequest } from "../stock-helper";
import type { TailnetPeer } from "../tailscale/whois";
import { BlobStore } from "./blobs";
import { WebBlocks } from "./blocks-store";
import type { ClientWindow } from "./client-window";
import { pushSettingsOf, WebDevices } from "./devices-store";
import type { FileEditTarget } from "./file-edit-reports";
import { createHostActions } from "./host-actions";
import type { IpcRegistry } from "./ipc-registry";
import { PairingConfirmations } from "./pairing";
import { PushSender, type PushTransport } from "./push";
import { ServeSecretStore } from "./serve-secret";
import { type RequestPolicy, WebServer, type WebServerDeps } from "./server";
import { UploadStore } from "./uploads";
import { WebClientWindow, WebWindows } from "./web-client-window";
import { WebPushNotifier } from "./web-push-notifier";
import { webStoresObserved } from "./web-stores-client";
import { CLOSE_REVOKED, type InlineImage, WsRouter } from "./ws-router";

/** How often old uploads are looked for. */
const UPLOAD_SWEEP_MS = 60 * 60_000;

export interface WebHostDeps {
	/** The core's router recorded a paired page's Files-edit report. */
	onFileEditReport?: () => void;
	ipc: Pick<IpcRegistry, "handle" | "invoke" | "send">;
	userData: string;
	/** The built renderer's folder (`web.html` and assets), null when the app has none (a dev run). */
	staticRoot: () => string | null;
	/** The desktop's own windows: pairing requests and the device list go to them, never to a web window. */
	desktopWindows: () => readonly ClientWindow[];
	/** The window's active tab, and the folder a tab works in on this computer. */
	tabs: {
		activeTab(win: ClientWindow): string | null;
		cwd(win: ClientWindow, tabId: string | undefined): string | null;
		/** A live tab's facts (`SidecarPool.tabFacts`), for what a push says; null once the tab is gone. */
		facts(tabId: string): TabFacts | null;
		/** The window missed pushes: its tabs' next streamed update carries the whole message (`SidecarPool.resnapshotWindow`). */
		resnapshot(win: ClientWindow): void;
	};
	/** `openMedia` (media-stream.ts): answers a range request for an `momo-media://` stream. */
	openMedia: (url: string, range: string | undefined) => Promise<Response>;
	/** The host's own screen: open a file (launcher types are only revealed), reveal it, open a link. */
	shell: {
		openPath(abs: string): Promise<unknown>;
		reveal(abs: string): void;
		openPageExternal(url: string): Promise<void>;
	};
	/** Tailscale logins that may reach the page (Mobile web's service decides). */
	allowedUsers: () => readonly string[];
	/** Hold a new device until the desktop approves it (Settings › Mobile web, off by default). */
	confirmNewDevices: () => boolean;
	/** The node and user behind a tailnet address (`tailscale whois`); null when it cannot say. */
	whois: (address: string) => Promise<TailnetPeer | null>;
	onUnpairedAuth: (info: { address: string }) => void;
	features?: Partial<WebFeatures>;
	now?: () => number;
	/** The wire for Web Push; the core's HTTPS request when absent (tests pass a fake push service). */
	pushTransport?: PushTransport | undefined;
	/** The notifier's debounce and batch timers; real unref'd timers when absent. */
	pushTimers?:
		| { setTimer: (fn: () => void, ms: number) => unknown; clearTimer: (handle: unknown) => void }
		| undefined;
	/** Where a refused or failed push is noted. */
	log?: ((message: string) => void) | undefined;
	/** The host's UI language: pushes read in it. */
	language: () => UiLanguage;
	/** The schedule service that answers `POST /hooks/<id>` (routine webhooks); read per call, it is made after the host. */
	hooks?: WebServerDeps["hooks"] | undefined;
	/** False while the person is at a desktop (presence.ts): phones are not pushed then. */
	desktopAway?: () => boolean | undefined;
	/** The tab's project has its notifications muted: phones hear nothing of it. */
	notifyMuted?: (tabId: string) => boolean;
}

export class WebHost {
	readonly devices: WebDevices;
	readonly blocks: WebBlocks;
	readonly server: WebServer;
	readonly router: WsRouter;
	readonly windows: WebWindows;
	readonly quota: PeerQuota;
	readonly blobs: BlobStore;
	readonly uploads: UploadStore;
	readonly confirmations: PairingConfirmations;
	readonly #deps: WebHostDeps;
	readonly notifier: WebPushNotifier;
	readonly #sender: PushSender;
	readonly #serveSecret: ServeSecretStore;
	/** The upload sweep in flight; one at a time, and `stop` waits for it. */
	#sweeping: Promise<number> | null = null;
	#sweeper: ReturnType<typeof setInterval> | undefined;
	#storesReady = false;
	readonly #ipcPort: CorePort;
	#offCoreReady: (() => void) | null = null;
	#ipcConnect: Promise<void> = Promise.resolve();

	constructor(deps: WebHostDeps) {
		this.#deps = deps;
		const now = deps.now ?? Date.now;
		this.devices = new WebDevices(deps.userData);
		this.quota = new PeerQuota("web", deps.userData, () => this.devices.notifyChanged());
		this.blobs = new BlobStore({ userData: deps.userData, now });
		this.uploads = new UploadStore({ userData: deps.userData, now });
		this.blocks = new WebBlocks(deps.userData, now);
		this.#serveSecret = new ServeSecretStore(deps.userData);
		this.windows = new WebWindows(
			(deviceId, channel, payload) => this.router.deliver(deviceId, channel, payload),
			(win, alive) => this.router.noteWindow(win, alive),
		);
		this.router = new WsRouter({
			registry: deps.ipc,
			devices: this.devices,
			windows: this.windows,
			quota: this.quota,
			webChannels: createHostActions({
				devices: this.devices,
				userData: deps.userData,
				blobs: this.blobs,
				cwdFor: (context, tabId) => deps.tabs.cwd(context.win, tabId),
				openPath: deps.shell.openPath,
				reveal: deps.shell.reveal,
				openPageExternal: deps.shell.openPageExternal,
				models: { read: readModelsText, write: writeModelsText },
			}),
			// The phone's streamed Preview (preview-stream.ts) is built in; a host build without it passes `preview: false`.
			features: () => ({ push: true, preview: true, upload: true, passkey: false, ...deps.features }),
			activeTab: win => deps.tabs.activeTab(win),
			blobs: this.blobs,
			mediaOpen: deps.openMedia,
			uploads: this.uploads,
			toModelImage: image => stockHelperRequest<InlineImage>("image.toModel", image),
			onConnectionsChanged: () => this.devices.notifyChanged(),
			onFileEditReport: () => deps.onFileEditReport?.(),
			onResync: deviceId => deps.tabs.resnapshot(this.windows.windowFor(deviceId)),
		});
		this.confirmations = new PairingConfirmations(this.router.host, {
			notify: request => this.#toDesktop(WEB_PAIRING_REQUEST, request),
			now,
		});
		this.#sender = new PushSender({ userData: deps.userData, transport: deps.pushTransport, log: deps.log });
		this.notifier = new WebPushNotifier({
			devices: this.devices,
			sender: this.#sender,
			visible: deviceId => this.router.isDeviceVisible(deviceId),
			tabFacts: deps.tabs.facts,
			language: deps.language,
			setTimer: deps.pushTimers?.setTimer ?? ((fn, ms) => setTimeout(fn, ms).unref()),
			clearTimer: deps.pushTimers?.clearTimer ?? (handle => clearTimeout(handle as NodeJS.Timeout)),
			...(deps.desktopAway ? { desktopAway: deps.desktopAway } : {}),
			...(deps.notifyMuted ? { muted: deps.notifyMuted } : {}),
		});
		const policy: RequestPolicy = {
			host: "127.0.0.1",
			publicPort: 0,
			secure: false,
			servePrefix: null,
			allowedUsers: deps.allowedUsers,
		};
		this.server = new WebServer({
			policy,
			userData: deps.userData,
			confirmations: this.confirmations,
			confirmNewDevices: deps.confirmNewDevices,
			whois: deps.whois,
			onDeviceConnected: device => this.#toDesktop(WEB_DEVICE_CONNECTED, device),
			router: this.router,
			staticRoot: () => deps.staticRoot(),
			now: deps.now,
			onUnpairedAuth: deps.onUnpairedAuth,
			...(deps.hooks ? { hooks: deps.hooks } : {}),
			log: deps.log,
		});
		this.devices.onRevoked(deviceId => {
			this.notifier.dropDevice(deviceId);
			this.#release(deviceId);
		});
		this.#ipcPort = new CorePort({
			observed: (versions: { devices: number; blocks: number }) => webStoresObserved(deps.userData, versions),
		});
		// A block added or lifted changes what the device list's block scopes mean: the desktop reads both again.
		this.blocks.onChanged(() => this.devices.notifyChanged());
		this.#register();
	}

	/**
	 * The paired devices, the blocks and the serve secret are the core's (`web-stores-client.ts`): this resolves once
	 * their copies are in, which every reader of them (the sharing gate, the layouts' restore, Mobile web's publish)
	 * waits for. Rejects when the core cannot be reached; `storesReady` then stays false.
	 */
	async ready(): Promise<void> {
		await Promise.all([this.devices.ready(), this.blocks.ready(), this.#serveSecret.ready(), this.#ipcConnect]);
		this.#storesReady = true;
	}

	/** Releases this host’s Settings registration across core restarts (call on app quit / test teardown). */
	disposeIpc(): void {
		this.#offCoreReady?.();
		this.#offCoreReady = null;
		this.#ipcPort.close();
	}

	/** Whether `ready` resolved: the device list is the core's, not an empty copy. */
	get storesReady(): boolean {
		return this.#storesReady;
	}

	/** Start listening (the loopback port; 0 picks a free one) and the upload sweep. */
	async start(options: { port?: number } = {}): Promise<{ port: number }> {
		await this.ready();
		const started = await this.server.start(options);
		// Until Mobile web confirms serve's handler, a request under this host's secret is answered 503, not 404.
		this.server.configure({ publicPort: started.port, pendingPrefix: this.serveSecret() });
		void this.keepUploadsSwept();
		return started;
	}

	/**
	 * Stop serving: sockets close (1001) and pending approvals are declined; devices stay connected, blocks stay.
	 * Returns once the start's background work (the asset copy, an upload sweep) is done too, so nothing of this host
	 * writes into userData after it.
	 */
	async stop(): Promise<void> {
		this.notifier.dispose();
		await Promise.all([this.server.stop(), this.#sweeping]);
		// What the edge and this side changed is on disk before the app may quit.
		await Promise.all([this.devices.flush(), this.blocks.flush()]).catch(() => {});
	}

	/**
	 * Deletes uploads past their 24 hours, now and every hour until the app quits, whether or not the page is served:
	 * a paired computer's attached files land here too (`host.files.upload`), with Mobile web off. Answers the sweep it
	 * runs now; one already running is joined.
	 */
	keepUploadsSwept(): Promise<number> {
		if (!this.#sweeper) {
			this.#sweeper = setInterval(() => void this.#sweep(), UPLOAD_SWEEP_MS);
			this.#sweeper.unref();
		}
		return this.#sweep();
	}

	#sweep(): Promise<number> {
		this.#sweeping ??= this.uploads
			.sweep()
			.catch(() => 0)
			.finally(() => {
				this.#sweeping = null;
			});
		return this.#sweeping;
	}

	/** The secret path of the serve handler's target (made on first use, kept 0600). */
	serveSecret(): string {
		return this.#serveSecret.get();
	}

	/**
	 * What a tab did (`SidecarPool.observeTabs`): a paired phone with a push subscription hears of it while the
	 * server runs. With Mobile web off nothing is pushed: the phones cannot open the page anyway.
	 */
	tabActivity(activity: TabActivity): void {
		if (this.server.port !== null) this.notifier.handle(activity);
	}

	/** A tab's notice no turn event carries (an Autopilot run's end, an agent's `momo_notify`): paired phones hear it while the server runs. */
	tabNotice(tabId: string, notice: { kind: "completion" | "error"; title: string; body: string }): void {
		if (this.server.port !== null) this.notifier.notice(tabId, notice);
	}

	/** The person looked at the tab: its banners on the phones go (a `clear` push for each). */
	tabSeen(tabId: string): void {
		this.notifier.seen(tabId);
	}

	/**
	 * Settings › Mobile web's "Send a test" on a paired page: one push to that device's own subscription, past the
	 * batcher, its categories, presence and the page's visibility (a page in the foreground may show it too). A
	 * subscription the push service no longer knows is forgotten, as for any push.
	 */
	async testPush(deviceId: string): Promise<IpcPushTestResult> {
		const device = this.devices.get(deviceId);
		const subscription = device && pushSettingsOf(device).subscription;
		if (!subscription) return "none";
		const language = this.#deps.language();
		const result = await this.#sender.send(
			subscription,
			{
				v: 1,
				kind: "completion",
				title: MAIN_TEXT["push.test.title"][language],
				body: MAIN_TEXT["push.test.body"][language],
				tag: "test",
			},
			{ ttl: 60, urgency: "normal" },
		);
		if (result === "gone") this.devices.forgetPushSubscription(deviceId, subscription.endpoint);
		return result;
	}

	/** A paired page's window whose page is in the foreground: the person looks at what it shows. */
	pageVisible(win: ClientWindow): boolean {
		return win instanceof WebClientWindow && this.router.isDeviceVisible(win.deviceId);
	}

	/** The device a web window's prompts come from, as its name stands now; null for any other window. */
	promptOrigin(win: ClientWindow): { deviceId: string; name: string } | null {
		if (!(win instanceof WebClientWindow)) return null;
		const device = this.devices.get(win.deviceId);
		return device ? { deviceId: device.deviceId, name: device.name } : null;
	}

	/** Where the core keeps the Files-edit reports of web window `windowId`'s device; null for any other window. */
	fileEditTarget(windowId: number): FileEditTarget | null {
		const win = this.windows.all().find(candidate => candidate.webContents.id === windowId);
		return win ? { host: this.router.host, device: win.deviceId } : null;
	}

	/** A revoked or expired device: its sockets close, its tabs and files are released. */
	#release(deviceId: string): void {
		this.router.closeDevice(deviceId, CLOSE_REVOKED, "revoked");
		this.windows.destroy(deviceId);
		this.blobs.releaseDevice(deviceId);
		void this.uploads.removeDevice(deviceId).catch(() => {});
	}

	#toDesktop(channel: string, payload: unknown): void {
		for (const win of this.#deps.desktopWindows()) {
			if (!win.isDestroyed()) win.webContents.send(channel, payload);
		}
	}

	/** Settings still works when the HTTP listener is off. Re-register this profile and its pairing host on restart. */
	#register(): void {
		const connect = () => {
			this.#ipcConnect = Promise.all([
				this.devices.ready(),
				core().call("web.hostIpcPort", {
					port: this.#ipcPort.id,
					host: this.router.host,
					userData: this.#deps.userData,
					presets: WEB_GRANT_PRESETS,
				}),
			]).then(() => undefined);
			void this.#ipcConnect.catch(error => this.#deps.log?.(`Could not open web settings: ${error}`));
		};
		this.#offCoreReady = core().on("ready", connect);
		connect();
	}
}
