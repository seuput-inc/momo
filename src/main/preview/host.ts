import { randomUUID } from "node:crypto";
import { writeFile } from "node:fs/promises";
import * as path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import {
	app,
	BrowserWindow,
	dialog,
	ipcMain,
	type NativeImage,
	type Session,
	session,
	type WebContents,
	WebContentsView,
} from "electron";
import { z } from "zod";
import {
	clampPreviewZoom,
	EMPTY_PREVIEW,
	EMPTY_PREVIEW_PAGE,
	isLoopbackUrl,
	PREVIEW_LOAD_STALL_MS,
	PREVIEW_PROBLEM_LIMIT,
	PREVIEW_STATE,
	PREVIEW_TAB_LIMIT,
	PREVIEW_VIEWPORTS,
	type PreviewBounds,
	type PreviewHistoryEntry,
	type PreviewPageRequest,
	type PreviewPageState,
	type PreviewRequest,
	type PreviewState,
	type PreviewStreamPoll,
	previewUrl,
	VISUAL_SCHEME,
} from "../../shared/preview";
import {
	type PreviewProfile,
	type PreviewProfileRef,
	type PreviewProfilesResults,
	parsePreviewProfilesRequest,
	previewProfilePartition,
} from "../../shared/preview-profiles";
import { core } from "../core/process";
import { tunnelledLoopback } from "../remote/port-tunnels";
import { encodeImage, fitImage } from "../shell-host/image";
import type { PreviewProfileHost } from "../shell-host/shell-calls";
import { applyAcceptLanguages, seedSpellchecker } from "../system-languages";
import { type ClientWindow, isWebWindow } from "../web/client-window";
import type { IpcCaller } from "../web/ipc-registry";
import { DIALOG_CHANNEL, dialogChannel } from "../web/preview-dialog";
import { InputMapper, InputSequence, previewStreamBatchSchema } from "../web/preview-input";
import { streamProfile } from "../web/preview-pacer";
import { type OsrPage, PageStream, type PaintImage, POLL_MAX_WAIT_MS } from "../web/preview-stream";
import { PreviewRelayExtension, relayExtensionUrl } from "./agent-relay";
import { applyPreviewLayout, fitPreviewFrame, MIN_FRAME_SCALE } from "./layout";
import { type PageFacts, pageProtection, previewMemorySaver } from "./memory-saver";
import { PAGE_WORLD, pageCall } from "./page-scripts";
import { judgeImage, PREVIEW_CHECK_IMAGE_MAX, PREVIEW_CHECK_SETTLE_MS, withDeadline } from "./preview-check";
import { localRelaySocket, type RelaySocket } from "./relay-socket";
import { visualMayNavigate } from "./visual-navigation";
import type { VisualPages, VisualStore } from "./visuals";

/** Activity marks and console problems reach the panel at most this often. */
const AGENT_ACTIVITY_MS = 250;
/** A screenshot waits at most this long for the agent's pointer to leave the page (a paused page never answers). */
const CURSOR_HIDE_WAIT_MS = 300;
/** A server's sign-in waits this long for the person (the shell's own wait, `AUTH_WAIT`); then it is cancelled. */
const AUTH_PROMPT_MS = 300_000;
/** Numbers each sign-in prompt, so an answer reaches only the challenge it was for. */
let authPrompts = 0;

/** Where a CDP `Input.dispatchMouseEvent` lands, in the viewport's CSS pixels. */
function mousePoint(params: unknown): { x: number; y: number } | null {
	if (!params || typeof params !== "object") return null;
	const { x, y } = params as { x?: unknown; y?: unknown };
	return typeof x === "number" && typeof y === "number" && Number.isFinite(x) && Number.isFinite(y) ? { x, y } : null;
}
/** Tabs a page may open itself within `PAGE_OPENS_WINDOW_MS`; more in that time are refused (a popup storm). */
const PAGE_OPENS_PER_WINDOW = 4;
const PAGE_OPENS_WINDOW_MS = 2000;
/** Longest console message kept per problem. */
const PROBLEM_TEXT_MAX = 2000;
/** A `data-choice` click counts for the agent only after a real mouse or key release on that page this recently (C143). */
const GESTURE_WINDOW_MS = 1000;
/** The share of the panel's height docked DevTools take under their page, and the least either keeps. */
const DEVTOOLS_DOCK_SHARE = 0.4;
const DEVTOOLS_DOCK_MIN = 120;
/**
 * The panel's box split between a page and its docked DevTools: the page on top, DevTools below. A panel too low for
 * both keeps the page and its DevTools at half each.
 */
export function splitDevtoolsDock(bounds: PreviewBounds): { page: PreviewBounds; dock: PreviewBounds } {
	const dockHeight =
		bounds.height >= DEVTOOLS_DOCK_MIN * 2
			? Math.max(DEVTOOLS_DOCK_MIN, Math.min(bounds.height - DEVTOOLS_DOCK_MIN, bounds.height * DEVTOOLS_DOCK_SHARE))
			: bounds.height / 2;
	const pageHeight = Math.round(bounds.height - dockHeight);
	return {
		page: { ...bounds, height: pageHeight },
		dock: { x: bounds.x, y: bounds.y + pageHeight, width: bounds.width, height: bounds.height - pageHeight },
	};
}
/** Widest region screenshot sent to the agent, in pixels. */
const REGION_MAX_WIDTH = 1600;
/** The Preview check looks for its page this often, and gives `capturePage` at least this long. */
const CAPTURE_POLL_MS = 50;
const CAPTURE_MIN_MS = 500;
/** A viewer's poll for a page that does not exist yet (the panel asks before its first layout) is answered after this. */
const NO_PAGE_RETRY_MS = 500;
/** The most selected text, and the largest PDF, a viewer is sent. */
const SELECTION_MAX_CHARS = 100_000;
const PDF_MAX_BYTES = 5 * 1024 * 1024;
/**
 * A dev server's address that refused or dropped the load is tried again until it answers (Orca's load-failure
 * auto-retry, `navigate/browser-load-failure-auto-retry.tsx:20-22`): faster than Chrome's 1/5/30 s, since a dev
 * server comes up in seconds and a refused attempt is cheap. Only while the page is shown.
 */
const RETRY_DELAYS_MS = [1000, 1000, 2000, 3000, 5000];
const RETRY_MAX_ATTEMPTS = 120;
/**
 * Chromium's net errors a reload can fix (Orca `shared/browser/navigation/browser-load-failure.ts:105-124`):
 * refused, name not resolved, timed out, reset, closed, empty response, network changed, failed, unreachable.
 * Certificate, blocked and HTTP errors are not retried.
 */
const RETRYABLE_LOAD_ERRORS: ReadonlySet<number> = new Set([
	-102, -105, -137, -7, -118, -100, -101, -103, -324, -21, -104, -109,
]);
/** A host a developer runs themselves: this computer, or a dev-only name (Orca's `readHost`). */
function devServerUrl(url: string): boolean {
	try {
		return isLoopbackUrl(url) || /\.(?:local|test|internal|lan)$/i.test(new URL(url).hostname);
	} catch {
		return false;
	}
}
/** A DevTools command on the page's own session (the shell's `wc.cdp.send`), never the agent's debugger. */
function pageCdp(contents: WebContents, method: string, params: unknown): Promise<unknown> {
	const own = (contents as WebContents & { cdp?: (method: string, params?: unknown) => Promise<unknown> }).cdp;
	return own ? own.call(contents, method, params) : Promise.reject(new Error("No DevTools access to this page"));
}

/** Preview commands that do not act on the shown tab's page, so a freed one stays freed (Memory Saver). */
const LEAVES_FREED: ReadonlySet<PreviewRequest["action"]> = new Set([
	"selectTab",
	"closeTab",
	"newTab",
	"layout",
	"agentStop",
	"showVisual",
	"openVisual",
	"restoreVisuals",
	"authAnswer",
]);

/** The page tools' `memoryFacts` answer, or null for anything else (a page that navigated, a missing field). */
function memoryRead(value: unknown): PageFacts["page"] {
	if (!value || typeof value !== "object") return null;
	const read = value as Record<string, unknown>;
	const fields = ["edited", "frames", "pictureInPicture", "pdf", "audible"] as const;
	if (!fields.every(field => typeof read[field] === "boolean")) return null;
	return {
		edited: read.edited === true,
		frames: read.frames === true,
		pictureInPicture: read.pictureInPicture === true,
		pdf: read.pdf === true,
		audible: read.audible === true,
	};
}

const pollRequestSchema = z.object({
	ack: z.number().int().nonnegative().nullable(),
	wait: z.number().int().min(0).max(POLL_MAX_WAIT_MS).optional(),
});
const dialogAnswerSchema = z.object({
	id: z.number().int().positive(),
	accept: z.boolean(),
	text: z.string().max(2000).nullish(),
});

/** A timer the tests' fake clock drives (`node:timers/promises` is not faked). */
function pause(ms: number): Promise<void> {
	const { promise, resolve } = Promise.withResolvers<void>();
	setTimeout(resolve, ms);
	return promise;
}

/** A page's title as a file name: no separators or control characters, at most 100 characters. */
function pdfName(title: string): string {
	return (
		title
			.replace(/[\\/:*?"<>|]+/g, " ")
			.replace(/\p{Cc}+/gu, " ")
			.trim()
			.slice(0, 100) || "page"
	);
}
/**
 * The visual session's only route out: a proxy at loopback port 1 (tcpmux, which nothing serves on a desktop),
 * loopback included (`<-loopback>` drops Chromium's implicit loopback bypass), with no DIRECT fallback. Its pages
 * load from `omp-visual:` (no network) and CSP blocks their requests; this catches what CSP cannot, WebRTC over
 * TCP (TURN), which goes through the session's proxy. DNS prefetch (`<link rel=dns-prefetch>`) still resolves.
 */
const VISUAL_NO_ROUTE: Electron.ProxyConfig = {
	mode: "fixed_servers",
	proxyRules: "http://127.0.0.1:1",
	proxyBypassRules: "<-loopback>",
};

const selector = z.string().min(1).max(2000);
const pageRequestSchema: z.ZodType<PreviewPageRequest> = z.discriminatedUnion("action", [
	z.object({ action: z.enum(["pick", "region", "cancel", "tweaks", "clearVariables", "findStop"]) }),
	z.object({ action: z.enum(["parent", "highlight"]), selector }),
	z.object({
		action: z.literal("pins"),
		pins: z.array(z.object({ n: z.number().int().min(1), selector })).max(100),
	}),
	z.object({
		action: z.literal("setVariable"),
		name: z.string().regex(/^--[\w-]+$/),
		value: z.string().max(500),
	}),
	z.object({
		action: z.literal("find"),
		query: z.string().max(500),
		step: z.union([z.literal(-1), z.literal(0), z.literal(1)]),
	}),
]);

/** One tab of a window's preview: its own sandboxed page in the window's web or visual session. */
interface PreviewPage {
	id: string;
	/** The page's native view in the app window; null for a web viewer's offscreen page. */
	view: WebContentsView | null;
	/** A web viewer's offscreen window (its pixels are streamed, never shown); null for a view. */
	osr: BrowserWindow | null;
	/** The view's WebContents, kept: `view.webContents` reads undefined once the window destroyed the view. */
	contents: WebContents;
	state: PreviewPageState;
	/** Zoom factor last given to the page (user zoom × frame fit). */
	factor: number;
	/** The agent's visual this page shows (`gui_visualize`) and its version. */
	visual: { id: string; version: number } | null;
	/** When the user last released a mouse button or key on this page (epoch ms; the C143 gesture). */
	lastInput: number;
	/** A web viewer's frames, acknowledgements and dialogs; null for a view. */
	stream: PageStream | null;
	/** A web viewer's gesture state (a drag in progress). */
	mapper: InputMapper;
	/** The order a viewer's events and committed text reach the page in. */
	input: InputSequence;
	/** A web viewer's window DIPs per frame CSS px (`placeStreamed`): a wheel delta in frame px is scaled by it. */
	streamScale: number;
	/** Ends the page's retry of a dev server that refused it (a person's own navigation replaces it). */
	stopRetry: () => void;
	/** The find shown on the page: the query and the match index main last asked for. */
	find: { query: string; index: number } | null;
	/** Follows the link under the pointer while the page is shown (`hoverUrl`); a second call while it runs does nothing. */
	watchHover: () => void;
	/** Answers the server sign-in `state.auth` waits on: a name and password once, or nothing to cancel. */
	answerAuth: ((username?: string, password?: string) => void) | null;
	/**
	 * Memory Saver freed the page while it was hidden (memory-saver.ts): its view, window and stream are gone and the
	 * tab keeps only its state; shown again, a new page of the same id loads `url` (`wake`).
	 */
	freed: { url: string } | null;
	/** Its title changed while it was hidden and not loading, since its last commit (Memory Saver's background activity). */
	backgroundActivity: boolean;
	/**
	 * Chromium's DevTools for this page, docked under it in the app window (`state.devtools`), and what takes their
	 * listeners off this page; null when closed.
	 */
	devtools: { view: WebContentsView; release: () => void } | null;
	/** The session the page was made in: its window's web or visual one, or a persistent profile's. */
	session: Session;
	/** The opt-in persistent profile the page lives in (`state.profile`); null for the ephemeral default. */
	profile: PreviewProfileRef | null;
}

interface AgentLink {
	socket: RelaySocket;
	extension: PreviewRelayExtension;
	/** The one page the relay offers; showing or closing another tab releases it. */
	page: PreviewPage;
}

/** A window's two in-memory sessions, shared by its tabs and by every host of the window. */
interface PreviewSessions {
	/** Web pages: what the user, the agent's browser or a web visual browses. */
	web: Session;
	/** Visual pages (`omp-visual:`): no network route, no WebRTC over UDP, never the agent's browser. */
	visual: Session;
	/** Resolves once the visual session's proxy is in place; no visual loads before. */
	ready: Promise<void>;
}

/** What a host needs of the page that owns it: the app window's renderer, or a web viewer's virtual window. */
interface PreviewSender {
	readonly id: number;
	isDestroyed(): boolean;
	send(channel: string, ...args: unknown[]): void;
}

/** The caller of a preview command: an app window's renderer, or a paired viewer's virtual window. */
interface PreviewOwner {
	win: BrowserWindow | null;
	renderer: WebContents | null;
	viewer: ClientWindow | null;
	sender: PreviewSender;
	remote: (tabId?: string) => boolean;
	/** A tunnel to the relay a paired host's tab started (`remote(tabId)` tabs only); null when there is none to reach. */
	tunnel: (tabId?: string) => RelaySocket | null;
}

/** A paint as the stream sees it: its size now, its JPEG when a frame goes out (the shell holds the pixels). */
function paintImage(image: NativeImage): PaintImage {
	return {
		isEmpty: () => image.isEmpty(),
		getSize: () => image.getSize(),
		async jpeg({ quality, width }) {
			const size = image.getSize();
			const target = width !== undefined && width < size.width ? width : size.width;
			const data = await encodeImage(image, { format: "jpeg", quality, width: target });
			return { data, width: target, height: Math.max(1, Math.round((size.height * target) / size.width)) };
		},
	};
}

/** An offscreen page as the stream sees it: its paints, its frame rate, and whether it paints at all. */
function osrPage(contents: WebContents): OsrPage {
	return {
		onPaint(listener) {
			const handler = (_event: unknown, _dirty: unknown, image: NativeImage) => listener(paintImage(image));
			contents.on("paint", handler);
			return () => {
				if (!contents.isDestroyed()) contents.off("paint", handler);
			};
		},
		setFrameRate(fps) {
			if (!contents.isDestroyed()) contents.setFrameRate(fps);
		},
		invalidate() {
			if (!contents.isDestroyed()) contents.invalidate();
		},
		setPainting(painting) {
			if (contents.isDestroyed()) return;
			if (painting) contents.startPainting();
			else contents.stopPainting();
		},
		isDestroyed: () => contents.isDestroyed(),
	};
}

interface PreviewHost {
	/** The app window, null for a web viewer (its pages are offscreen windows, not views). */
	win: BrowserWindow | null;
	/** The app window's renderer; null for a web viewer. */
	renderer: WebContents | null;
	/** A web viewer's virtual window; null for an Electron window. */
	viewer: ClientWindow | null;
	sender: PreviewSender;
	/** Whether the owner's active tab (or `tabId`) runs on a paired host: its loopback addresses stay blocked. */
	remote: (tabId?: string) => boolean;
	tunnel: (tabId?: string) => RelaySocket | null;
	sessions: PreviewSessions;
	pages: PreviewPage[];
	active: PreviewPage;
	agent: AgentLink | null;
	/** The page a host tab's agent holds while its link is down (`holdForLink`); the panel lets the agent in again. */
	redial: PreviewPage | null;
	/** When pages of this host last opened tabs themselves (`window.open`, `target=_blank`), for the burst guard. */
	pageOpens: number[];
	/** The panel's last surface box, kept to re-fit the page when the viewport frame or the tab changes. */
	layout: { bounds: PreviewBounds; visible: boolean; dpr: number } | null;
	/** Frame numbers of a web viewer's streams share one counter, so an acknowledgement never names another page's frame. */
	nextSeq: (() => number) | null;
	/** The owner's `closed`, `resize`, and the app renderer's `did-start-navigation` handlers, taken off at dispose. */
	onClosed: () => void;
	onResized: () => void;
	onNavigated: (details: Electron.Event<Electron.WebContentsDidStartNavigationEventParams>) => void;
}

function windowState(host: PreviewHost): PreviewState {
	return {
		...host.active.state,
		tabs: host.pages.map(page => ({
			id: page.id,
			title: page.state.title || page.state.visual?.label || "",
			url: page.state.url,
			loading: page.state.loading,
			...(page.visual ? { visual: page.visual.id } : {}),
			...(page.profile ? { profile: page.profile.name } : {}),
		})),
		activeTab: host.active.id,
	};
}

/** What a web viewer's preview needs from the app (ipc.ts hands it over; a test or a build without Mobile web has none). */
/** Pages whose new documents count their `AudioContext`s (Memory Saver's Web Audio protection). */
const webAudioWatched = new WeakSet<Electron.WebContents>();
/** Runs in the page's own world at each document's start: counts the contexts it makes, running or not. */
const WEB_AUDIO_WRAPPER = `(() => {
	if (globalThis.__momoWebAudio) return;
	const made = [];
	for (const name of ["AudioContext", "webkitAudioContext"]) {
		const Base = globalThis[name];
		if (typeof Base !== "function") continue;
		const Counted = function (...args) {
			const context = new Base(...args);
			made.push(new WeakRef(context));
			return context;
		};
		Counted.prototype = Base.prototype;
		globalThis[name] = Counted;
	}
	Object.defineProperty(globalThis, "__momoWebAudio", {
		value: () => made.some(ref => ref.deref()?.state === "running"),
	});
})();`;
/** True when a context plays, false when none does, anything else when the wrapper was not there for this document. */
const WEB_AUDIO_PROBE = "typeof globalThis.__momoWebAudio === 'function' ? globalThis.__momoWebAudio() : null";

export interface PreviewWebSupport {
	/** Whether `win`'s active tab (or `tabId`) runs on a paired host: its loopback addresses stay blocked. */
	isRemote(win: ClientWindow, tabId?: string): boolean;
	/** Device pixels per DIP of the screen the offscreen windows paint on (a frame is the window's size times this). */
	hostScale(): number;
}

/**
 * A tunnel to the browser relay a paired host's tab started, for `win`'s tab `tabId` (`RemoteDevices.previewRelay`); null
 * when that tab is not on a paired host.
 */
export type PreviewRelayTunnel = (win: ClientWindow, tabId?: string) => RelaySocket | null;

/** The widest or tallest an offscreen page's window is made, in DIPs. */
const MAX_STREAM_DIP = 4096;
/** Frames of the viewer's page are never asked for before this size exists. */
const DEFAULT_STREAM_GEOMETRY = {
	rect: { x: 0, y: 0, width: 390, height: 844 },
	pixelWidth: 780,
	profile: streamProfile(390, 2),
};

/** This computer's Preview browsing history (core `browsing.rs`), kept outside the Preview's browser. */
export interface BrowsingHistory {
	add(url: string, title: string): Promise<unknown>;
	list(query: string, limit?: number): Promise<PreviewHistoryEntry[]>;
	remove(url: string): Promise<unknown>;
	clear(): Promise<unknown>;
}

/** The history in `<userData>/preview-history.json`, read and written by the core. */
export function coreBrowsingHistory(userData: string): BrowsingHistory {
	const call = async <T>(method: string, params: Record<string, unknown>): Promise<T> =>
		(await core().call<T>(method, { userData, ...params }, { timeoutMs: 10_000 })).result;
	return {
		add: (url, title) => call("previewHistory.add", { url, title }),
		list: (query, limit) => call("previewHistory.list", { query, ...(limit ? { limit } : {}) }),
		remove: url => call("previewHistory.remove", { url }),
		clear: () => call("previewHistory.clear", {}),
	};
}

/**
 * No preload, no shell IPC, and two fresh in-memory sessions for each window, shared by its tabs: `web` for
 * every page the user, a popup or the agent browses, `visual` for `omp-visual:` pages alone. A page stays in the
 * session it was made in; a visual never turns into a web page or back, its tab is replaced instead.
 * `isRemote(senderId, tabId?)`: the window's active tab (or `tabId`) runs on a paired host.
 *
 * A paired phone's preview (`web`) is the same host with the same rules, its pages offscreen windows instead of
 * views, in sessions of their own (`preview-web-<n>`, `preview-visual-web-<n>`); their pages' JS dialogs wait for the
 * viewer (preview-dialog.ts).
 * Agent browsing on a paired host's tab runs over `tunnel` (the relay is on the host's loopback); without one it is refused.
 * Every web page a tab commits goes into `history` (address suggestions, recent sites), never a visual's.
 * Returns what the agent's `gui_visualize` reads and waits on.
 */
/** Handlers for the 9 preview host/stream/profile channels, bound to `momo-core` via `preview.hostIpcPort`. */
export interface PreviewHostHandlers {
	command(caller: IpcCaller, request: PreviewRequest): Promise<PreviewState>;
	savePdf(caller: IpcCaller): Promise<string | null>;
	page(caller: IpcCaller, raw: unknown): Promise<unknown>;
	streamPoll(caller: IpcCaller, raw: unknown): Promise<PreviewStreamPoll>;
	streamInput(caller: IpcCaller, raw: unknown): void;
	streamDialog(caller: IpcCaller, raw: unknown): void;
	streamCopy(caller: IpcCaller): Promise<string>;
	streamPdf(caller: IpcCaller): Promise<{ name: string; base64: string }>;
	/** `preview:profiles`: opt-in persistent profiles and their extensions, for this computer's own app window only. */
	profiles(caller: IpcCaller, raw: unknown): Promise<unknown>;
}

/**
 * The one host policy for everything that reaches a persistent profile's sign-ins or extensions (making, deleting or
 * listing profiles, adding or revoking an extension, opening a tab in a profile): the caller must be this computer's own
 * Momo window. A paired phone or web page (a `connId`, no native window), another device's call and anything without
 * the window's own renderer as its sender are refused.
 */
export function previewProfileRefusal(caller: IpcCaller): string | null {
	const win = caller.browserWindow;
	if (caller.connId || !win || win.webContents !== caller.sender)
		return "Persistent Preview profiles are only for this computer's own Momo window";
	return null;
}

export function registerPreviewHost(
	bind: (handlers: PreviewHostHandlers) => void,
	isRemote: (senderId: number, tabId?: string) => boolean,
	visuals: VisualStore,
	viewers?: PreviewWebSupport,
	tunnel?: PreviewRelayTunnel,
	history?: BrowsingHistory,
	profileHost?: PreviewProfileHost | null,
): VisualPages {
	const hosts = new Map<number, PreviewHost>();
	/** One pair of sessions per window; Electron keeps a session for a name until the app quits, so hosts reuse it. */
	const windowSessions = new WeakMap<object, PreviewSessions>();
	/** The streams whose page may ask a dialog question (by the page's `webContents.id`). */
	const dialogStreams = new Map<number, PageStream>();
	const send = (host: PreviewHost) => {
		if (!host.sender.isDestroyed()) host.sender.send(PREVIEW_STATE, windowState(host));
	};
	const visualView = (page: PreviewPage) => (page.visual ? visuals.view(page.visual.id, page.visual.version) : null);
	const publish = (host: PreviewHost, page: PreviewPage, patch: Partial<PreviewPageState> = {}) => {
		const { contents } = page;
		if (contents.isDestroyed()) return;
		page.state = {
			...page.state,
			url: contents.getURL() || page.state.url,
			title: contents.getTitle(),
			loading: contents.isLoading(),
			canGoBack: contents.navigationHistory.canGoBack(),
			canGoForward: contents.navigationHistory.canGoForward(),
			visual: visualView(page),
			...patch,
		};
		send(host);
	};
	/**
	 * A web viewer's shown page: its offscreen window is the frame's size times `profile.dpr / screen scale` and
	 * zoomed by the same, so a frame pixel is a phone pixel whatever the host screen's density is.
	 */
	const placeStreamed = (host: PreviewHost, layout: NonNullable<PreviewHost["layout"]>) => {
		const page = host.active;
		for (const other of host.pages) if (other !== page) other.stream?.setVisible(false);
		const { stream, osr, contents } = page;
		if (!stream || !osr || osr.isDestroyed()) return;
		const fitted = fitPreviewFrame(layout.bounds, PREVIEW_VIEWPORTS[page.state.viewport]);
		const profile = streamProfile(fitted.bounds.width, layout.dpr);
		const scale = profile.dpr / Math.max(0.5, viewers?.hostScale() ?? 1);
		page.streamScale = scale;
		const width = Math.max(1, Math.min(MAX_STREAM_DIP, Math.round(fitted.bounds.width * scale)));
		const height = Math.max(1, Math.min(MAX_STREAM_DIP, Math.round(fitted.bounds.height * scale)));
		const [currentWidth, currentHeight] = osr.getContentSize();
		if (currentWidth !== width || currentHeight !== height) osr.setContentSize(width, height);
		const factor = Math.max(MIN_FRAME_SCALE, page.state.zoom * fitted.scale) * scale;
		if (factor !== page.factor || contents.getZoomFactor() !== factor) {
			page.factor = factor;
			contents.setZoomFactor(factor);
		}
		stream.configure({
			rect: {
				x: fitted.bounds.x - layout.bounds.x,
				y: fitted.bounds.y - layout.bounds.y,
				width: fitted.bounds.width,
				height: fitted.bounds.height,
			},
			pixelWidth: Math.round(fitted.bounds.width * profile.dpr),
			profile,
		});
		stream.setVisible(layout.visible && fitted.bounds.width > 0 && fitted.bounds.height > 0);
	};
	/** Size the shown page to the panel and its frame, zoom it, and hide every other tab. */
	const place = (host: PreviewHost) => {
		if (host.active.freed && host.layout?.visible) wake(host, host.active);
		reportShown(host);
		if (!host.layout) return;
		if (!host.win) {
			placeStreamed(host, host.layout);
			return;
		}
		const [width, height] = host.win.getContentSize();
		for (const page of host.pages) {
			if (page === host.active) continue;
			page.view?.setVisible(false);
			// A page's DevTools stay with it while another tab shows, out of sight.
			page.devtools?.view.setVisible(false);
		}
		const page = host.active;
		if (!page.view) return;
		const split = page.devtools ? splitDevtoolsDock(host.layout.bounds) : null;
		if (page.devtools && split)
			applyPreviewLayout(page.devtools.view, split.dock, host.layout.visible && !page.state.crashed, {
				width,
				height,
			});
		const fitted = fitPreviewFrame(split?.page ?? host.layout.bounds, PREVIEW_VIEWPORTS[page.state.viewport]);
		applyPreviewLayout(page.view, fitted.bounds, host.layout.visible, { width, height });
		const { contents } = page;
		const factor = Math.max(MIN_FRAME_SCALE, page.state.zoom * fitted.scale);
		if (factor !== page.factor || contents.getZoomFactor() !== factor) {
			page.factor = factor;
			contents.setZoomFactor(factor);
		}
	};
	const stopAgent = (host: PreviewHost) => {
		const waiting = host.redial;
		if (waiting) {
			host.redial = null;
			waiting.state = { ...waiting.state, agent: null };
			send(host);
		}
		const link = host.agent;
		if (!link) return;
		host.agent = null;
		link.extension.dispose();
		link.socket.close();
		link.page.state = { ...link.page.state, agent: null };
		void runOnPage(link.page, pageCall("cursor", null));
		send(host);
	};
	/**
	 * The paired link under a host tab's agent dropped (Orca's relay re-dial, 25 Nov 2026). The host stops the tab's
	 * relay with the connection, so the panel, not main, lets the agent in again once the link is back (a fresh
	 * `browser_relay_start`, then `agentStart` on this same page); meanwhile the page stays the agent's, "reconnecting",
	 * so nothing releases it. Take over, another page shown, the page or the panel closing (`stopAgent`) end the wait.
	 */
	const holdForLink = (host: PreviewHost, page: PreviewPage) => {
		const link = host.agent;
		if (link) {
			host.agent = null;
			link.extension.dispose();
		}
		const agent = page.state.agent;
		if (!agent) return;
		host.redial = page;
		page.state = { ...page.state, agent: { ...agent, attached: false, reconnecting: true } };
		send(host);
	};
	/**
	 * The web address a web page may show, or null: http(s) only, and no loopback for a paired host's tab but this
	 * computer's stand-ins for its tabs' dev servers (remote/port-tunnels.ts).
	 */
	const allowed = (host: PreviewHost, url: string) => {
		const safe = previewUrl(url);
		return safe && !(host.remote() && isLoopbackUrl(safe) && !tunnelledLoopback(safe)) ? safe : null;
	};
	/**
	 * A web address a visual's page tried to reach. It never goes there; right after the user's own click or key
	 * on the page (the C143 gesture window) the panel offers the whole address to open in a new web tab.
	 */
	const offerLink = (host: PreviewHost, page: PreviewPage, url: string) => {
		const safe = allowed(host, url);
		if (safe && Date.now() - page.lastInput <= GESTURE_WINDOW_MS)
			publish(host, page, { notice: { kind: "link", url: safe } });
	};
	/**
	 * Take `page`'s docked DevTools away: their view leaves the window and its page closes, which closes Chromium's
	 * frontend (the shell waits until Chromium dropped it, so the next dock of this page gets a fresh one).
	 */
	const closeDevtools = (host: PreviewHost, page: PreviewPage) => {
		const docked = page.devtools;
		if (!docked) return;
		page.devtools = null;
		page.state = { ...page.state, devtools: false };
		docked.release();
		if (host.win && !host.win.isDestroyed()) host.win.contentView.removeChildView(docked.view);
		if (!docked.view.webContents.isDestroyed()) docked.view.webContents.close();
	};
	/**
	 * Dock Chromium's own DevTools for `page` under it (Orca's DevTools dock): a view of the app window whose page the
	 * shell opens as that page's frontend (`webPreferences.inspect`, shell-preview `open_devtools`), so it inspects
	 * this page alone and ends with it. A paired web page's offscreen pages have no dock.
	 */
	const openDevtools = (host: PreviewHost, page: PreviewPage) => {
		if (page.devtools) return;
		if (!host.win || !page.view) throw new Error("DevTools dock is for the desktop app");
		if (page.contents.isDestroyed() || page.state.crashed) throw new Error("No page to inspect");
		const webPreferences: Electron.WebPreferences & { inspect: number } = {
			// The inspected page's own session: a persistent profile's DevTools live in its own browser.
			session: page.session,
			nodeIntegration: false,
			contextIsolation: true,
			sandbox: true,
			webSecurity: true,
			navigateOnDragDrop: false,
			inspect: page.contents.id,
		};
		const dock = new WebContentsView({ webPreferences });
		dock.setVisible(false);
		host.win.contentView.addChildView(dock);
		// The frontend ended by itself (its own close button) or the shell could not open it: the dock goes with it.
		const ended = () => {
			if (page.devtools?.view !== dock) return;
			closeDevtools(host, page);
			place(host);
			send(host);
		};
		// The shell names the frontend that ended (`{devtools: <its page id>}`), which Electron's typing of this event
		// leaves out: an older frontend's end never takes a newer dock.
		const inspected: NodeJS.EventEmitter = page.contents;
		const closedByFrontend = (_event: unknown, details?: { devtools?: number }) => {
			if (details?.devtools === dock.webContents.id) ended();
		};
		inspected.on("devtools-closed", closedByFrontend);
		dock.webContents.once("destroyed", ended);
		page.devtools = {
			view: dock,
			release: () => {
				inspected.off("devtools-closed", closedByFrontend);
				dock.webContents.off("destroyed", ended);
			},
		};
		page.state = { ...page.state, devtools: true };
	};
	/** Ends the page's docked DevTools, its view or offscreen window and its stream; a freed page has none left. */
	const releasePage = (host: PreviewHost, page: PreviewPage) => {
		closeDevtools(host, page);
		if (page.freed) return;
		page.stream?.dispose();
		if (page.view && host.win && !host.win.isDestroyed()) host.win.contentView.removeChildView(page.view);
		if (page.osr) {
			if (!page.osr.isDestroyed()) page.osr.destroy();
		} else if (!page.contents.isDestroyed()) page.contents.close();
	};
	const closePage = (host: PreviewHost, page: PreviewPage) => {
		if (host.agent?.page === page || host.redial === page) stopAgent(host);
		releasePage(host, page);
		previewMemorySaver().closed(page.id);
	};
	const disposeHost = (host: PreviewHost) => {
		host.win?.off("closed", host.onClosed);
		host.win?.off("resize", host.onResized);
		host.renderer?.off("did-start-navigation", host.onNavigated);
		host.viewer?.removeListener("closed", host.onClosed);
		stopAgent(host);
		for (const page of host.pages) closePage(host, page);
		// The window's later close or reload must not drop a preview created after this one was disposed.
		if (hosts.get(host.sender.id) === host) hosts.delete(host.sender.id);
		// The sessions outlive the host (one pair per window); what this host browsed does not.
		for (const partition of [host.sessions.web, host.sessions.visual]) {
			void partition.clearStorageData().catch(() => {});
			void partition.clearCache().catch(() => {});
		}
	};
	const loadInto = (host: PreviewHost, page: PreviewPage, url: string) => {
		page.state = { ...page.state, url, title: "", loading: true, error: null, visual: visualView(page) };
		send(host);
		// loadURL resolves after navigation; do not hold the toolbar behind that promise.
		void page.contents.loadURL(url).catch(() => {});
	};
	/** Whether the person sees `page` now: its window's shown tab while the panel is open (a minimized window still counts). */
	const shownNow = (host: PreviewHost, page: PreviewPage) => host.active === page && Boolean(host.layout?.visible);
	/** Tell Memory Saver which of the host's tabs are seen; it ignores a report that changes nothing. */
	const reportShown = (host: PreviewHost) => {
		const saver = previewMemorySaver();
		for (const page of host.pages) {
			const { id } = page;
			saver.shown(id, shownNow(host, page), urgent => freeHidden(host, id, urgent));
		}
	};
	/** What Memory Saver's protections need of `page`, read now (memory-saver.ts `pageProtection`). */
	const pageFacts = async (host: PreviewHost, page: PreviewPage): Promise<PageFacts> => {
		const { contents } = page;
		const gone = contents.isDestroyed() || page.state.crashed;
		const facts: PageFacts = {
			gone,
			loading: !gone && contents.isLoading(),
			url: gone ? "" : contents.getURL(),
			held: host.agent?.page === page || host.redial === page || page.visual !== null || page.answerAuth !== null,
			debugger: false,
			// Momo's docked DevTools (`openDevtools`) inspect the page as Chromium's own would.
			devtools: page.devtools !== null,
			page: null,
			post: null,
			// The preview's sessions refuse every permission request and check (`sessionsOf`): no page can hold the
			// camera, microphone or screen, or show notifications. Were one granted, these would say so.
			capturing: false,
			notifications: false,
			backgroundActivity: page.backgroundActivity,
		};
		if (gone) return facts;
		try {
			facts.debugger = contents.debugger.isAttached();
			facts.devtools ||= contents.isDevToolsOpened();
		} catch {
			return facts;
		}
		watchWebAudio(contents);
		const [read, history, webAudio] = await Promise.all([
			runOnPage(page, pageCall("memoryFacts")).catch(() => null),
			pageCdp(contents, "Page.getNavigationHistory", {}).catch(() => null),
			pageCdp(contents, "Runtime.evaluate", { expression: WEB_AUDIO_PROBE, returnByValue: true }).catch(() => null),
		]);
		facts.page = memoryRead(read);
		// Web Audio the page plays (an `AudioContext` running), read in the page's own world where Momo's wrapper counts
		// every context made since the document started; a document that began before the wrapper, or a read that
		// failed, cannot be told and counts as playing.
		const playing = (webAudio as { result?: { value?: unknown } } | null)?.result?.value;
		if (facts.page && playing !== false) facts.page = { ...facts.page, audible: true };
		// Chromium marks an entry a form made (GET or POST) `form_submit`; loading its address again would not show it.
		// A reload of a form's result keeps the POST, yet reads `reload`: either keeps the page (only the address would
		// come back, as a GET).
		const entries = (history as { currentIndex?: unknown; entries?: { transitionType?: unknown }[] } | null)?.entries;
		const index = (history as { currentIndex?: unknown } | null)?.currentIndex;
		const shown = Array.isArray(entries) && typeof index === "number" ? entries[index] : undefined;
		facts.post = shown ? shown.transitionType === "form_submit" || shown.transitionType === "reload" : null;
		return facts;
	};
	/** Installs, once per page, the main-world wrapper that counts the page's `AudioContext`s (every new document). */
	const watchWebAudio = (contents: Electron.WebContents) => {
		if (webAudioWatched.has(contents)) return;
		webAudioWatched.add(contents);
		void pageCdp(contents, "Page.addScriptToEvaluateOnNewDocument", { source: WEB_AUDIO_WRAPPER }).catch(() =>
			webAudioWatched.delete(contents),
		);
	};
	/** Memory Saver's free of the hidden tab `pageId`: false when the tab is gone, shown, or a protection keeps it. */
	const freeHidden = async (host: PreviewHost, pageId: string, urgent: boolean): Promise<boolean> => {
		const target = () => {
			const page = host.pages.find(candidate => candidate.id === pageId);
			return page && !page.freed && !shownNow(host, page) && hosts.get(host.sender.id) === host ? page : null;
		};
		const page = target();
		if (!page || pageProtection(await pageFacts(host, page), !urgent)) return false;
		// Shown, closed or changed while it was read: it stays.
		if (target() !== page || page.contents.isLoading()) return false;
		page.stopRetry();
		const url = page.contents.getURL() || page.state.url;
		releasePage(host, page);
		page.view = null;
		page.osr = null;
		page.stream = null;
		page.find = null;
		page.freed = { url };
		page.state = { ...page.state, url, loading: false, hoverUrl: "", notice: null };
		send(host);
		return true;
	};
	/**
	 * Show a freed tab again: a new page under the same tab id, with its zoom, frame and colour scheme, loads the address
	 * it was on (its back and forward history is not kept) and says it was freed.
	 */
	const wake = (host: PreviewHost, freed: PreviewPage): PreviewPage => {
		const index = host.pages.indexOf(freed);
		if (index < 0) return freed;
		const page = createPage(
			host.win,
			host.sessions,
			freed.state.session,
			() => host,
			host.nextSeq,
			freed.id,
			freed.profile,
		);
		const { zoom, viewport, colorScheme } = freed.state;
		page.state = { ...page.state, zoom, viewport, colorScheme, notice: { kind: "freed" } };
		host.pages.splice(index, 1, page);
		if (host.active === freed) host.active = page;
		if (colorScheme !== "system")
			void pageCdp(page.contents, "Emulation.setEmulatedMedia", {
				features: [{ name: "prefers-color-scheme", value: colorScheme }],
			}).catch(() => {});
		loadInto(host, page, freed.freed?.url ?? freed.state.url);
		return page;
	};
	/** Show version `version` (default latest) of `visualId` in `page`, which must be of the visual's session. */
	const loadVisual = (host: PreviewHost, page: PreviewPage, visualId: string, version?: number) => {
		const view = visuals.view(visualId, version);
		const url = view && visuals.url(visualId, view.version);
		if (!view || !url) throw new Error("Unknown visual");
		if (page.state.session !== (visuals.parse(url) ? "visual" : "web"))
			throw new Error("Visual in the wrong session");
		page.visual = { id: visualId, version: view.version };
		loadInto(host, page, url);
	};
	/**
	 * A sandboxed page in one of the owner's preview sessions; its handlers find their host through `owner`. With
	 * a `win` it is a view in that window; without one (a web viewer) an offscreen window whose paints stream to
	 * the viewer, its frames numbered by `nextSeq`. Both carry the same rules below.
	 */
	const createPage = (
		win: BrowserWindow | null,
		sessions: PreviewSessions,
		kind: PreviewPageState["session"],
		owner: () => PreviewHost,
		nextSeq: (() => number) | null,
		id: string = randomUUID(),
		profile: PreviewProfileRef | null = null,
	): PreviewPage => {
		// A persistent profile is for this computer's own window and web pages only (never a visual).
		if (profile && (!win || kind !== "web"))
			throw new Error("A persistent profile's page is a web page of an app window");
		const pageSession = profile ? profileSession(profile.id) : sessions[kind];
		const webPreferences = {
			session: pageSession,
			nodeIntegration: false,
			contextIsolation: true,
			sandbox: true,
			webSecurity: true,
			navigateOnDragDrop: false,
		};
		const view = win ? new WebContentsView({ webPreferences }) : null;
		const osr = win
			? null
			: new BrowserWindow({
					show: false,
					width: DEFAULT_STREAM_GEOMETRY.rect.width,
					height: DEFAULT_STREAM_GEOMETRY.rect.height,
					useContentSize: true,
					webPreferences: { ...webPreferences, offscreen: true, backgroundThrottling: false },
				});
		const contents = view?.webContents ?? osr?.webContents;
		if (!contents) throw new Error("No preview surface");
		if (view && win) {
			view.setVisible(false);
			win.contentView.addChildView(view);
		}
		const stream =
			osr && nextSeq
				? new PageStream({ page: osrPage(contents), tab: id, geometry: DEFAULT_STREAM_GEOMETRY, nextSeq })
				: null;
		const page: PreviewPage = {
			id,
			view,
			osr,
			contents,
			state: { ...EMPTY_PREVIEW_PAGE, session: kind, profile },
			factor: 1,
			visual: null,
			lastInput: 0,
			stream,
			mapper: new InputMapper(),
			input: new InputSequence(),
			streamScale: 1,
			stopRetry: () => {},
			find: null,
			watchHover: () => {},
			answerAuth: null,
			freed: null,
			backgroundActivity: false,
			devtools: null,
			session: pageSession,
			profile,
		};
		if (stream) {
			// The page's dialogs wait for the viewer (preview-dialog.ts); leaving a page is never a question.
			const contentsId = contents.id;
			dialogStreams.set(contentsId, stream);
			contents.once("destroyed", () => dialogStreams.delete(contentsId));
			contents.on("will-prevent-unload", event => event.preventDefault());
		}
		const update = (patch?: Partial<PreviewPageState>) => publish(owner(), page, patch);
		const pageUpdated = () => {
			const agent = owner().agent;
			if (agent?.page === page) agent.extension.pageUpdated();
		};
		let problemsPending: NodeJS.Timeout | undefined;
		contents.on("console-message", ({ level, message, lineNumber, sourceId }) => {
			if (level !== "error" && level !== "warning") return;
			const problem = { level, message: message.slice(0, PROBLEM_TEXT_MAX), source: sourceId, line: lineNumber };
			page.state = { ...page.state, problems: [...page.state.problems, problem].slice(-PREVIEW_PROBLEM_LIMIT) };
			if (problemsPending) return;
			problemsPending = setTimeout(() => {
				problemsPending = undefined;
				update();
			}, AGENT_ACTIVITY_MS);
		});
		contents.on("unresponsive", () => update({ notice: { kind: "unresponsive" } }));
		contents.on("responsive", () => {
			if (page.state.notice?.kind === "unresponsive") update({ notice: null });
		});
		// A main-frame load still not committed after a while says so (M73); it ends with the commit, a failure or a stop.
		let stall: NodeJS.Timeout | undefined;
		const endStall = () => {
			clearTimeout(stall);
			stall = undefined;
			if (page.state.notice?.kind === "slow") update({ notice: null });
		};
		contents.on("did-start-navigation", details => {
			if (!details.isMainFrame || details.isSameDocument) return;
			clearTimeout(stall);
			stall = setTimeout(() => {
				stall = undefined;
				// Another notice (a refused download or link, an unresponsive page) is the more urgent one and stays.
				if (!page.state.notice) update({ notice: { kind: "slow" } });
			}, PREVIEW_LOAD_STALL_MS);
		});
		contents.once("destroyed", () => clearTimeout(stall));
		// WebRTC is no CSP directive: over UDP (STUN, TURN) it would leave a visual's page directly; over TCP it
		// takes the visual session's dead proxy.
		if (kind === "visual") contents.setWebRTCIPHandlingPolicy("disable_non_proxied_udp");
		// A web page's popup (window.open, target=_blank) becomes a web tab of this preview under the same URL
		// rules; it opens behind the agent's page while an agent drives, so the relay keeps its one page. A
		// visual's popup never opens.
		contents.setWindowOpenHandler(({ url }) => {
			const host = owner();
			if (kind === "visual") offerLink(host, page, url);
			else {
				const safe = allowed(host, url);
				// A page opening tabs in a burst (Orca's popup-storm guard, 25 Nov 2026): at most
				// `PAGE_OPENS_PER_WINDOW` in `PAGE_OPENS_WINDOW_MS`; the rest are refused. Tabs the person opens are not counted.
				const now = Date.now();
				host.pageOpens = host.pageOpens.filter(at => now - at < PAGE_OPENS_WINDOW_MS);
				if (safe && host.pages.length < PREVIEW_TAB_LIMIT && host.pageOpens.length < PAGE_OPENS_PER_WINDOW) {
					host.pageOpens.push(now);
					// A popup stays in its opener's profile (a sign-in window must reach the same cookies).
					loadInto(host, openPage(host, "web", !host.agent, page.profile), safe);
				}
			}
			return { action: "deny" };
		});
		// What the page itself starts (a link, `location`, a form, a meta refresh, a frame's load, a redirect):
		// a visual's page stays inside its visual, a web page keeps to web addresses.
		const mayGo = (url: string) =>
			kind === "visual" ? visualMayNavigate(page.visual?.id ?? null, url) : allowed(owner(), url) !== null;
		contents.on("will-frame-navigate", details => {
			if (mayGo(details.url)) return;
			details.preventDefault();
			if (kind === "visual" && details.isMainFrame) offerLink(owner(), page, details.url);
		});
		contents.on("will-redirect", details => {
			if (!mayGo(details.url)) details.preventDefault();
		});
		contents.on("will-attach-webview", event => event.preventDefault());
		// A server asks the person to sign in (Orca's HTTP auth prompt): the panel asks, the answer goes to this one
		// challenge and nothing keeps it. A newer challenge replaces an unanswered one; a proxy's is the computer's.
		contents.on("login", (event, details, authInfo, callback) => {
			if (kind !== "web" || authInfo.isProxy) return;
			event.preventDefault();
			page.answerAuth?.();
			const id = ++authPrompts;
			const timer = setTimeout(() => page.answerAuth?.(), AUTH_PROMPT_MS);
			page.answerAuth = (username, password) => {
				clearTimeout(timer);
				page.answerAuth = null;
				if (page.state.auth?.id === id) publish(owner(), page, { auth: null });
				callback(username, password);
			};
			publish(owner(), page, {
				auth: { id, origin: URL.canParse(details.url) ? new URL(details.url).origin : "", realm: authInfo.realm },
			});
		});
		// Real input reaching the page; a script's `dispatchEvent` never does. The agent's CDP input may, so
		// `choose` also refuses while the agent or any debugger holds the page.
		contents.on("input-event", (_event, input) => {
			if (input.type === "mouseUp" || input.type === "keyUp") page.lastInput = Date.now();
		});
		// A dev server that refused or dropped the load is tried again while the page shows (`RETRY_DELAYS_MS`); the
		// failure stays on screen meanwhile, saying so. A person's own navigation, a commit or the cap ends it.
		let retry: { url: string; attempts: number; timer: NodeJS.Timeout | undefined } | null = null;
		page.stopRetry = () => {
			if (!retry) return;
			clearTimeout(retry.timer);
			retry = null;
			if (page.state.retrying) update({ retrying: false });
		};
		const scheduleRetry = () => {
			const pending = retry;
			if (!pending) return;
			if (pending.attempts >= RETRY_MAX_ATTEMPTS) {
				page.stopRetry();
				return;
			}
			pending.timer = setTimeout(
				() => {
					if (retry !== pending || contents.isDestroyed()) return;
					const host = owner();
					// A page nobody sees is not loaded again; it waits its turn (Orca counts only real attempts).
					if (host.active !== page || !host.layout?.visible) {
						scheduleRetry();
						return;
					}
					pending.attempts += 1;
					void contents.loadURL(pending.url).catch(() => {});
				},
				RETRY_DELAYS_MS[Math.min(pending.attempts, RETRY_DELAYS_MS.length - 1)],
			);
		};
		contents.once("destroyed", () => clearTimeout(retry?.timer));
		// The link under the pointer, for the panel's status line (Orca's link status bubble): one waiting call on the
		// shown page answers each change; a navigation ends it and the next stop of loading starts it again.
		let hovering = false;
		page.watchHover = () => {
			if (hovering || kind === "visual") return;
			hovering = true;
			void (async () => {
				let last = "";
				while (!contents.isDestroyed() && owner().active === page && owner().pages.includes(page)) {
					const href = await Promise.resolve()
						.then(() => runOnPage(page, pageCall("hoverLink", last)))
						.catch(() => null);
					if (typeof href !== "string") break;
					last = href;
					const shown = previewUrl(href) ?? "";
					if (shown !== page.state.hoverUrl) update({ hoverUrl: shown });
				}
				hovering = false;
			})();
		};
		// A notice from the Preview check described the document that is now being replaced. A retry keeps its failure.
		contents.on("did-start-loading", () =>
			update({
				...(retry ? {} : { error: null }),
				crashed: false,
				hoverUrl: "",
				...(page.state.notice?.kind === "check" ? { notice: null } : {}),
			}),
		);
		// A web page the tab committed goes into this computer's history once it stops loading, with its title.
		let visit: string | null = null;
		contents.on("did-stop-loading", () => {
			endStall();
			update();
			if (owner().active === page) page.watchHover();
			// Memory Saver's edit watch starts with the page tools on each web document (page-scripts `memoryFacts`).
			else if (kind === "web") void runOnPage(page, pageCall("watchEdits"));
			const committed = visit;
			visit = null;
			if (committed && history && !page.state.error)
				void history.add(committed, contents.getTitle()).catch(() => undefined);
		});
		contents.on("did-navigate", (_event, url) => {
			page.backgroundActivity = false;
			if (kind === "web" && previewUrl(url)) visit = url;
			// The retried server answered: the page it committed replaces the failure. Chromium's own error page is no answer.
			if (retry && !url.startsWith("chrome-error:")) {
				clearTimeout(retry.timer);
				retry = null;
				update({ error: null, retrying: false });
			}
			// A visual's page that leaves its own address (for an empty document) no longer shows it; a web visual
			// browses on.
			if (page.visual) {
				const shown = visuals.parse(url);
				if (shown?.id === page.visual.id) page.visual = { id: shown.id, version: shown.version };
				else if (kind === "visual") page.visual = null;
			}
			// Chromium keeps zoom per origin; the user's level follows the page across origins.
			if (page === owner().active) place(owner());
			// A viewer's frame must show the new page now, not at the next paint tick.
			page.stream?.refresh();
			update({ problems: [] });
			endStall();
			pageUpdated();
		});
		contents.on("did-navigate-in-page", () => {
			update();
			pageUpdated();
		});
		// A title that changes while nobody sees the page and it is not loading (a chat's unread count, a build's state)
		// is background activity: Memory Saver leaves the page until its next commit. The first title is no change.
		let lastTitle: string | null = null;
		contents.on("page-title-updated", () => {
			const title = contents.getTitle();
			const host = owner();
			if (lastTitle !== null && title !== lastTitle && !contents.isLoading() && !shownNow(host, page))
				page.backgroundActivity = true;
			lastTitle = title;
			update();
			pageUpdated();
		});
		contents.on("did-fail-load", (_event, code, description, url, mainFrame) => {
			// -3 (aborted) is also a newer navigation replacing this one: its own wait stays; a Stop ends it at did-stop-loading.
			if (!mainFrame || code === -3) return;
			endStall();
			const again = kind === "web" && RETRYABLE_LOAD_ERRORS.has(code) && devServerUrl(url);
			if (!again) page.stopRetry();
			else if (retry?.url !== url) {
				if (retry) clearTimeout(retry.timer);
				retry = { url, attempts: 0, timer: undefined };
			}
			update({ error: description, loading: false, retrying: again });
			if (again) scheduleRetry();
		});
		contents.on("render-process-gone", () => {
			clearTimeout(stall);
			view?.setVisible(false);
			stream?.setVisible(false);
			// Its DevTools stay open (they show the page reconnect after a reload), out of the crash notice's way.
			page.devtools?.view.setVisible(false);
			update({ crashed: true, loading: false, notice: null });
		});
		return page;
	};
	function openPage(
		host: PreviewHost,
		kind: PreviewPageState["session"],
		show: boolean,
		profile: PreviewProfileRef | null = null,
	): PreviewPage {
		const page = createPage(host.win, host.sessions, kind, () => host, host.nextSeq, undefined, profile);
		host.pages.push(page);
		if (show) select(host, page);
		else {
			reportShown(host);
			send(host);
		}
		return page;
	}
	function select(host: PreviewHost, shown: PreviewPage): void {
		const page = shown.freed ? wake(host, shown) : shown;
		if ((host.agent && host.agent.page !== page) || (host.redial && host.redial !== page)) stopAgent(host);
		// A viewer's poll held on the page it leaves must not keep the next one waiting.
		if (host.active !== page) host.active.stream?.release();
		host.active = page;
		place(host);
		page.stream?.refresh();
		page.watchHover();
		send(host);
	}
	/** Close one tab; closing the last leaves a fresh empty one. */
	function removePage(host: PreviewHost, target: PreviewPage): void {
		const index = host.pages.indexOf(target);
		if (index < 0) return;
		closePage(host, target);
		host.pages.splice(index, 1);
		if (host.pages.length === 0) openPage(host, "web", true);
		else if (target === host.active) select(host, host.pages[Math.min(index, host.pages.length - 1)]);
		else send(host);
	}
	/** Put a new page of session `kind` in `old`'s place (shown if `old` was), and close `old`. */
	function replacePage(host: PreviewHost, old: PreviewPage, kind: PreviewPageState["session"]): PreviewPage {
		const page = createPage(host.win, host.sessions, kind, () => host, host.nextSeq);
		host.pages.splice(host.pages.indexOf(old), 1, page);
		closePage(host, old);
		if (host.active === old) select(host, page);
		else send(host);
		return page;
	}
	/**
	 * Show `visualId` (`version`, default latest) in the tab that shows it, else in an empty shown tab (only when
	 * `show`), else in a new tab; at the tab limit it replaces the shown page when `show` and is skipped otherwise.
	 * A tab already on that version keeps its page (and the user's tweaks). A file or inline visual needs a page of
	 * the visual session and a web visual one of the web session: a tab of the other kind is replaced, never
	 * reused, so no page ever holds both. Nor does a file or inline visual ever take over a page another one showed:
	 * each such page has its own cookie jar (the native host gives every visual page its own browser context), and a
	 * reused page would hand the old visual's cookies to the new one.
	 */
	function showVisual(host: PreviewHost, visualId: string, version: number | undefined, show: boolean): void {
		const wanted = visuals.view(visualId, version)?.version;
		const url = wanted === undefined ? null : visuals.url(visualId, wanted);
		if (wanted === undefined || !url) return;
		const kind = visuals.parse(url) ? "visual" : "web";
		// A persistent profile's page is never taken for a visual: the visual would see the profile's sign-ins.
		const inSession = (page: PreviewPage) =>
			page.state.session === kind &&
			!page.profile &&
			!(kind === "visual" && page.visual && page.visual.id !== visualId)
				? page
				: replacePage(host, page, kind);
		const shown = host.pages.find(candidate => candidate.visual?.id === visualId);
		let target: PreviewPage;
		if (shown) target = inSession(shown);
		else if (show && !host.active.state.url && !host.active.visual) target = inSession(host.active);
		else if (host.pages.length < PREVIEW_TAB_LIMIT) target = openPage(host, kind, false);
		else if (show) target = inSession(host.active);
		else return;
		if (target.visual?.id !== visualId || target.visual.version !== wanted)
			loadVisual(host, target, visualId, wanted);
		if (show) select(host, target);
	}
	/** Run one page tool in Momo's isolated world: its result, or null once the page navigates away or closes. */
	function runOnPage(page: PreviewPage, code: string): Promise<unknown> {
		const { contents } = page;
		if (contents.isDestroyed()) return Promise.resolve(null);
		const { promise, resolve } = Promise.withResolvers<unknown>();
		const gone = () => resolve(null);
		const navigated = (details: Electron.Event<Electron.WebContentsDidStartNavigationEventParams>) => {
			if (details.isMainFrame && !details.isSameDocument) resolve(null);
		};
		contents.once("destroyed", gone);
		contents.on("did-start-navigation", navigated);
		contents.executeJavaScriptInIsolatedWorld(PAGE_WORLD, [{ code }]).then(resolve, gone);
		return promise.finally(() => {
			if (contents.isDestroyed()) return;
			contents.off("destroyed", gone);
			contents.off("did-start-navigation", navigated);
		});
	}
	/** The owner's two in-memory sessions (its tabs share them, every host of the owner reuses them), set up once. */
	const sessionsOf = (owner: PreviewOwner): PreviewSessions => {
		const keyed = owner.win ?? owner.viewer;
		if (!keyed) throw new Error("Invalid preview owner");
		const known = windowSessions.get(keyed);
		if (known) return known;
		const label = owner.viewer ? `web-${Math.abs(owner.sender.id)}` : String(owner.win?.id);
		const web = session.fromPartition(`preview-${label}`);
		const visual = session.fromPartition(`preview-visual-${label}`);
		const senderId = owner.sender.id;
		for (const partition of [web, visual]) {
			partition.setPermissionRequestHandler((_contents, _permission, callback) => callback(false));
			partition.setPermissionCheckHandler(() => false);
		}
		// Pages see the user's languages, not the en-US the packaged locales leave Chromium (system-languages.ts).
		const languages = app.getPreferredSystemLanguages();
		applyAcceptLanguages(web, languages);
		seedSpellchecker(web, languages, process.platform);
		// Visual pages (C135): only the files `visuals` resolves for that visual, never cached across versions.
		visual.protocol.handle(VISUAL_SCHEME, request => visuals.serve(request.url));
		// Neither session saves files. A web page's download may go to the system browser instead; a visual's
		// never does (its address could carry what the page read).
		visual.on("will-download", download => download.preventDefault());
		web.on("will-download", (download, item, contents) => {
			download.preventDefault();
			const host = hosts.get(senderId);
			if (!host) return;
			const url = allowed(host, item.getURL());
			const page = host.pages.find(candidate => candidate.contents === contents) ?? host.active;
			if (url) publish(host, page, { notice: { kind: "download", url, filename: item.getFilename() } });
		});
		const sessions = { web, visual, ready: visual.setProxy(VISUAL_NO_ROUTE) };
		// A failed setup surfaces where a visual waits on it (it then never loads); nothing else awaits it.
		sessions.ready.catch(() => {});
		windowSessions.set(keyed, sessions);
		return sessions;
	};
	/** Each persistent profile's session: one for every window (the profile is the person's), set up once. */
	const profileSessions = new Map<string, Session>();
	const profileSession = (id: string): Session => {
		const known = profileSessions.get(id);
		if (known) return known;
		const kept = session.fromPartition(previewProfilePartition(id));
		kept.setPermissionRequestHandler((_contents, _permission, callback) => callback(false));
		kept.setPermissionCheckHandler(() => false);
		applyAcceptLanguages(kept, app.getPreferredSystemLanguages());
		// It saves no file either: the page's tab may offer the address to the system browser, as a web tab does.
		kept.on("will-download", (download, item, contents) => {
			download.preventDefault();
			for (const host of hosts.values()) {
				const page = host.pages.find(candidate => candidate.contents === contents);
				const url = page ? allowed(host, item.getURL()) : null;
				if (page && url) publish(host, page, { notice: { kind: "download", url, filename: item.getFilename() } });
			}
		});
		profileSessions.set(id, kept);
		return kept;
	};
	const shellProfiles = (): PreviewProfileHost => {
		if (!profileHost) throw new Error("Persistent Preview profiles need Momo's shell");
		return profileHost;
	};
	const listProfiles = async (): Promise<PreviewProfile[]> => (await shellProfiles().list()).profiles;
	/** The profile `id` a tab of `caller`'s may open in, under the one host policy. */
	const profileRef = async (caller: IpcCaller, id: string): Promise<PreviewProfileRef> => {
		const refusal = previewProfileRefusal(caller);
		if (refusal) throw new Error(refusal);
		const found = (await listProfiles()).find(profile => profile.id === id && !profile.deleting);
		if (!found) throw new Error("Unknown Preview profile");
		return { id: found.id, name: found.name };
	};
	/** `preview:profiles`, under the one host policy (`previewProfileRefusal`). */
	const profiles = async (caller: IpcCaller, raw: unknown): Promise<unknown> => {
		const refusal = previewProfileRefusal(caller);
		if (refusal) throw new Error(refusal);
		const request = parsePreviewProfilesRequest(raw);
		if (!request) throw new Error("Invalid Preview profiles request");
		const shell = shellProfiles();
		const known = async (id: string) => {
			if (!(await listProfiles()).some(profile => profile.id === id && !profile.deleting))
				throw new Error("Unknown Preview profile");
		};
		switch (request.action) {
			case "list":
				return listProfiles() satisfies Promise<PreviewProfilesResults["list"]>;
			case "create":
				await shell.create(request.name);
				return listProfiles();
			case "delete": {
				// Its tabs close in every window first, each one's DevTools before its page (`closePage`); the shell then
				// closes whatever is left the same way, ends the profile's browser and removes its folder for good.
				for (const host of [...hosts.values()])
					for (const page of host.pages.filter(candidate => candidate.profile?.id === request.id))
						removePage(host, page);
				profileSessions.delete(request.id);
				await shell.delete(request.id);
				return listProfiles();
			}
			case "pickExtension": {
				await known(request.profile);
				const win = caller.browserWindow;
				if (!win) throw new Error("Persistent Preview profiles are only for this computer's own Momo window");
				const picked = await dialog.showOpenDialog(win, { properties: ["openDirectory"] });
				const folder = picked.canceled ? undefined : picked.filePaths[0];
				if (!folder) return null;
				return (await shell.stageExtension(request.profile, folder))
					.review satisfies PreviewProfilesResults["pickExtension"];
			}
			case "addExtension":
				await shell.commitExtension(request.profile, request.token, request.consent);
				return listProfiles();
			case "discardExtension":
				await shell.discardExtension(request.profile, request.token);
				return listProfiles();
			case "revokeExtension":
				await shell.revokeExtension(request.profile, request.key);
				return listProfiles();
		}
	};
	/** Who a preview call is for: the app window that asked, or a paired viewer's virtual window. */
	const previewOwner = (caller: IpcCaller): PreviewOwner => {
		const win = caller.browserWindow;
		if (win) {
			if (win.webContents !== caller.sender) throw new Error("Invalid preview owner");
			const renderer = win.webContents;
			return {
				win,
				renderer,
				viewer: null,
				sender: renderer,
				remote: tabId => isRemote(renderer.id, tabId),
				tunnel: tabId => tunnel?.(win, tabId) ?? null,
			};
		}
		const viewer = caller.win;
		if (!viewers || !viewer || !isWebWindow(viewer.webContents.id)) throw new Error("Invalid preview owner");
		return {
			win: null,
			renderer: null,
			viewer,
			sender: {
				id: viewer.webContents.id,
				isDestroyed: () => viewer.isDestroyed(),
				send: (channel, ...args) => viewer.webContents.send(channel, ...args),
			},
			remote: tabId => viewers.isRemote(viewer, tabId),
			tunnel: tabId => tunnel?.(viewer, tabId) ?? null,
		};
	};
	const command = async (caller: IpcCaller, request: PreviewRequest): Promise<PreviewState> => {
		const owner = previewOwner(caller);
		const { sender } = owner;
		let host = hosts.get(sender.id);
		if (request.action === "dispose") {
			if (host) disposeHost(host);
			return EMPTY_PREVIEW;
		}
		if (!host) {
			const sessions = sessionsOf(owner);
			let frames = 0;
			const nextSeq = owner.viewer ? () => ++frames : null;
			const first = createPage(owner.win, sessions, "web", () => created, nextSeq);
			const created: PreviewHost = {
				win: owner.win,
				renderer: owner.renderer,
				viewer: owner.viewer,
				sender,
				remote: owner.remote,
				tunnel: owner.tunnel,
				sessions,
				pages: [first],
				active: first,
				agent: null,
				redial: null,
				pageOpens: [],
				layout: null,
				nextSeq,
				onClosed: () => disposeHost(created),
				// Re-apply layout when settled window dimensions arrive so the native view is never clipped by a stale size.
				onResized: () => {
					if (created.win && !created.win.isDestroyed()) place(created);
				},
				// Only the app renderer's own page load ends the preview, not a frame in it or an in-page change.
				onNavigated: details => {
					if (details.isMainFrame && !details.isSameDocument) disposeHost(created);
				},
			};
			host = created;
			hosts.set(sender.id, created);
			owner.win?.on("closed", created.onClosed);
			owner.win?.on("resize", created.onResized);
			owner.renderer?.on("did-start-navigation", created.onNavigated);
			// A revoked device's window closes: its pages go with it.
			owner.viewer?.once("closed", created.onClosed);
		}
		const current = host;
		// A freed tab comes back for anything done to it; what picks, opens or closes tabs, a hidden layout (`place` wakes
		// it once shown) and a sign-in answer (a page waiting on one is never freed) leave it freed.
		if (current.active.freed && !LEAVES_FREED.has(request.action)) wake(current, current.active);
		const page = current.active;
		if (request.action === "agentStart") {
			// The agent's browser drives web pages only; a visual's page has no network and its own rules.
			if (page.state.session === "visual") throw new Error("Agent browsing is for web pages, not visuals");
			const target = relayExtensionUrl(request.url, request.token);
			if (!target) throw new Error("Invalid browser relay endpoint");
			// The panel letting a host tab's agent back in after its link returned: the page it held is taken over
			// quietly, never shown released first (that would make the panel release the relay it just started).
			if (current.redial === page && page.state.agent?.tabId === request.tabId) current.redial = null;
			stopAgent(current);
			const { contents } = page;
			// A paired host's tab runs its agent there: its relay listens on the host's loopback, so the relay's frames
			// cross the link, and the page the agent drives is still this one. The target above is the host's, not dialed here.
			const remote = current.remote(request.tabId);
			const socket = remote ? current.tunnel(request.tabId) : localRelaySocket(target);
			if (!socket) throw new Error("Agent browsing is not available for this tab");
			let lastPublished = 0;
			let latest = "";
			let pending: NodeJS.Timeout | undefined;
			const flushActivity = () => {
				pending = undefined;
				lastPublished = Date.now();
				const agent = page.state.agent;
				if (current.agent?.socket !== socket || !agent) return;
				publish(current, page, {
					agent: { ...agent, attached: current.agent.extension.attached, lastAction: latest || agent.lastAction },
				});
			};
			const extension = new PreviewRelayExtension(
				{
					id: contents.id,
					url: () => contents.getURL(),
					title: () => contents.getTitle(),
					userAgent: () => contents.getUserAgent(),
					debugger: contents.debugger,
					ensureRenderer: async () => {
						if (!contents.getURL()) await contents.loadURL("about:blank").catch(() => {});
					},
				},
				message => {
					if (socket.isOpen) socket.send(JSON.stringify(message));
				},
				// "" = the agent let go of the debugger; the mark keeps its last action. Its mouse events move the pointer
				// drawn on the page (Orca's agent cursor); a screenshot waits until that pointer is out of the picture.
				(method, params, sessionId) => {
					if (method === "Input.dispatchMouseEvent" && !sessionId) {
						const point = mousePoint(params);
						if (point) void runOnPage(page, pageCall("cursor", point));
					}
					const hold =
						method === "Page.captureScreenshot" || method === ""
							? Promise.race([
									runOnPage(page, pageCall("cursor", null)),
									new Promise(resolve => setTimeout(resolve, CURSOR_HIDE_WAIT_MS)),
								]).then(() => {})
							: undefined;
					if (method) latest = method;
					if (!pending) {
						const wait = AGENT_ACTIVITY_MS - (Date.now() - lastPublished);
						if (wait <= 0) flushActivity();
						else pending = setTimeout(flushActivity, wait);
					}
					return hold;
				},
				// This computer's own addresses are never the host agent's to open (the Preview's rule for a host's tab); a
				// persistent profile's cookies (its sign-ins) are never the agent's to read or change.
				{ blockLoopback: remote, persistentProfile: page.profile !== null },
			);
			current.agent = { socket, extension, page };
			socket.onMessage(data => extension.handle(data));
			socket.onClose(lost => {
				clearTimeout(pending);
				if (current.agent?.socket !== socket) return;
				// The link under a host tab's agent dropped: the page stays the agent's until the panel lets it in again.
				if (lost && remote) holdForLink(current, page);
				else stopAgent(current);
			});
			publish(current, page, { agent: { tabId: request.tabId, attached: false, lastAction: "" } });
			try {
				await socket.ready;
			} catch (error) {
				if (current.agent?.socket === socket) stopAgent(current);
				throw error;
			}
			// Taken back, or another page shown, while the relay was being reached.
			if (current.agent?.socket !== socket) return windowState(current);
			socket.send(JSON.stringify(extension.hello(`momo-preview-${randomUUID()}`)));
			return windowState(current);
		}
		if (request.action === "agentStop") stopAgent(current);
		else if (request.action === "newTab") {
			if (current.pages.length >= PREVIEW_TAB_LIMIT) throw new Error("Too many preview tabs");
			const url = request.url === undefined ? null : allowed(current, request.url);
			if (request.url !== undefined && !url) throw new Error("Preview URL unavailable");
			const profile = request.profile === undefined ? null : await profileRef(caller, request.profile);
			// The preview may have closed, or another tab taken the last place, while the profile was looked up.
			if (hosts.get(sender.id) !== current) throw new Error("Preview closed");
			if (current.pages.length >= PREVIEW_TAB_LIMIT) throw new Error("Too many preview tabs");
			const opened = openPage(current, "web", true, profile);
			if (url) loadInto(current, opened, url);
		} else if (request.action === "selectTab" || request.action === "closeTab") {
			const target = current.pages.find(candidate => candidate.id === request.id);
			if (!target) throw new Error("Unknown preview tab");
			if (request.action === "selectTab") select(current, target);
			else removePage(current, target);
		} else if (
			request.action === "showVisual" ||
			request.action === "openVisual" ||
			request.action === "restoreVisuals"
		) {
			if (current.remote(request.tabId)) throw new Error("Visuals are for tabs on this computer");
			if (request.action === "openVisual" && !(await visuals.addToTab(request.tabId, request.visualId)))
				throw new Error("Unknown visual");
			await current.sessions.ready;
			const own = visuals.forTab(request.tabId);
			if (request.action === "restoreVisuals") {
				for (const [index, id] of own.entries()) showVisual(current, id, undefined, request.show && index === 0);
			} else {
				if (!own.includes(request.visualId)) throw new Error("Unknown visual");
				showVisual(current, request.visualId, request.action === "showVisual" ? request.version : undefined, true);
			}
		} else if (request.action === "layout") {
			const dpr = Number.isFinite(request.dpr) ? Math.min(4, Math.max(0.5, request.dpr ?? 1)) : 1;
			current.layout = { bounds: request.bounds, visible: request.visible, dpr };
			place(current);
		} else if (request.action === "zoom" || request.action === "zoomIn" || request.action === "zoomOut") {
			const zoom =
				request.action === "zoom" ? request.zoom : page.state.zoom + (request.action === "zoomIn" ? 0.1 : -0.1);
			page.state = { ...page.state, zoom: clampPreviewZoom(zoom) };
			place(current);
			publish(current, page);
		} else if (request.action === "viewport") {
			if (!Object.hasOwn(PREVIEW_VIEWPORTS, request.viewport)) throw new Error("Unknown preview viewport");
			page.state = { ...page.state, viewport: request.viewport };
			place(current);
			publish(current, page);
		} else if (request.action === "clearProblems") publish(current, page, { problems: [] });
		else if (request.action === "dismissNotice") publish(current, page, { notice: null });
		else if (request.action === "authAnswer") {
			// The answer may come after the person switched tabs: it goes to the page whose prompt it answers.
			const asked = current.pages.find(candidate => candidate.state.auth?.id === request.id);
			const { username, password } = request;
			if (typeof username === "string" && typeof password === "string") asked?.answerAuth?.(username, password);
			else asked?.answerAuth?.();
		} else if (request.action === "colorScheme") {
			if (!["system", "light", "dark"].includes(request.scheme)) throw new Error("Unknown color scheme");
			// Orca's per-page appearance (`toolbar/browser-toolbar-page-display-items.tsx`): Chromium's media emulation on
			// the page's own DevTools session, so the agent's debugger neither sees nor undoes it; it outlives navigation.
			await pageCdp(page.contents, "Emulation.setEmulatedMedia", {
				features: [{ name: "prefers-color-scheme", value: request.scheme === "system" ? "" : request.scheme }],
			});
			publish(current, page, { colorScheme: request.scheme });
		} else if (request.action === "devtools") {
			// Always the shown page's: with two pages open, only the one the person is looking at gets them.
			if (request.open) openDevtools(current, page);
			else closeDevtools(current, page);
			place(current);
			send(current);
		} else if (request.action === "load") {
			page.stopRetry();
			const url = allowed(current, request.url);
			if (!url) throw new Error("Preview URL unavailable");
			if (page.state.session === "web") {
				// An address the user types replaces whatever web visual the page showed.
				page.visual = null;
				loadInto(current, page, url);
			} else {
				// A visual's tab stays a visual: the address opens in a new web tab.
				if (current.pages.length >= PREVIEW_TAB_LIMIT) throw new Error("Too many preview tabs");
				loadInto(current, openPage(current, "web", true), url);
			}
		} else if (request.action === "back" && page.contents.navigationHistory.canGoBack()) {
			page.stopRetry();
			page.contents.navigationHistory.goBack();
		} else if (request.action === "forward" && page.contents.navigationHistory.canGoForward()) {
			page.stopRetry();
			page.contents.navigationHistory.goForward();
		} else if (request.action === "reload" || request.action === "hardReload") {
			page.stopRetry();
			if (request.action === "hardReload") page.contents.reloadIgnoringCache();
			else page.contents.reload();
		} else if (request.action === "stop") {
			page.stopRetry();
			page.contents.stop();
		}
		return windowState(current);
	};
	const savePdf = async (caller: IpcCaller): Promise<string | null> => {
		const win = caller.browserWindow;
		const host = hosts.get(caller.sender.id);
		if (!win || win.webContents !== caller.sender) throw new Error("Invalid preview owner");
		const page = host?.active.freed ? wake(host, host.active) : host?.active;
		if (!page?.state.url || page.state.crashed) throw new Error("No page to save");
		const { contents } = page;
		const name = pdfName(contents.getTitle());
		const choice = await dialog.showSaveDialog(win, {
			defaultPath: path.join(app.getPath("downloads"), `${name}.pdf`),
			filters: [{ name: "PDF", extensions: ["pdf"] }],
		});
		if (choice.canceled || !choice.filePath) return null;
		await writeFile(choice.filePath, await contents.printToPDF({ printBackground: true }));
		return choice.filePath;
	};
	// `preview:visuals` (`crates/base/src/visuals/store.rs`) and `preview:device` (`crates/core/src/emulator.rs`) route
	// directly from tauri-shell to momo-core.
	const page = async (caller: IpcCaller, raw: unknown): Promise<unknown> => {
		const request = pageRequestSchema.parse(raw);
		const host = hosts.get(caller.sender.id);
		const page = host?.active.freed ? wake(host, host.active) : host?.active;
		if (!page?.state.url || page.state.crashed) throw new Error("No page to work on");
		if (request.action === "find" || request.action === "findStop") {
			if (request.action === "findStop" || !request.query) {
				page.find = null;
				await runOnPage(page, pageCall("findStop"));
				return null;
			}
			// The page keeps nothing between calls: main says which match to show, the page wraps it around its count.
			const index =
				request.step === 0 || page.find?.query !== request.query ? 0 : (page.find?.index ?? 0) + request.step;
			const found = (await runOnPage(page, pageCall("find", request.query, index))) as {
				active: number;
				total: number;
			} | null;
			page.find = found ? { query: request.query, index: Math.max(0, found.active - 1) } : null;
			return found;
		}
		const args =
			request.action === "parent" || request.action === "highlight"
				? [request.selector]
				: request.action === "pins"
					? [request.pins]
					: request.action === "setVariable"
						? [request.name, request.value]
						: [];
		const result = await runOnPage(page, pageCall(request.action, ...args));
		if (request.action !== "region" || !result) return result ?? null;
		const { rect, elements } = result as {
			rect: { left: number; top: number; width: number; height: number };
			elements: unknown[];
		};
		const { contents } = page;
		// CSS pixels → the view's DIPs.
		const factor = contents.getZoomFactor();
		const shot = await contents.capturePage({
			x: Math.round(rect.left * factor),
			y: Math.round(rect.top * factor),
			width: Math.max(1, Math.round(rect.width * factor)),
			height: Math.max(1, Math.round(rect.height * factor)),
		});
		const image = await fitImage(shot, { width: REGION_MAX_WIDTH });
		return { image: image.toPNG().toString("base64"), elements };
	};

	/** A web viewer's host with its shown streamed page, or a refusal: an app window has no stream. */
	const streamOf = (caller: IpcCaller) => {
		const viewer = caller.win;
		const host =
			viewer && !caller.browserWindow && isWebWindow(viewer.webContents.id)
				? hosts.get(viewer.webContents.id)
				: undefined;
		const page = host?.active;
		if (!host || !page?.stream || !page.osr) throw new Error("No streamed preview page");
		return { host, page, stream: page.stream, osr: page.osr };
	};
	const streamPoll = async (caller: IpcCaller, raw: unknown): Promise<PreviewStreamPoll> => {
		const request = pollRequestSchema.parse(raw);
		let found: ReturnType<typeof streamOf>;
		try {
			found = streamOf(caller);
		} catch (error) {
			// The panel polls before its first layout made the page: say nothing happened, a moment from now.
			if (!caller.browserWindow && caller.win && isWebWindow(caller.win.webContents.id)) {
				await sleep(NO_PAGE_RETRY_MS);
				return { frame: null, dialogs: [] };
			}
			throw error;
		}
		return found.stream.poll({ ack: request.ack, ...(request.wait === undefined ? {} : { wait: request.wait }) });
	};
	const streamInput = (caller: IpcCaller, raw: unknown): void => {
		const batch = previewStreamBatchSchema.safeParse(raw);
		if (!batch.success) return;
		let found: ReturnType<typeof streamOf>;
		try {
			found = streamOf(caller);
		} catch {
			return;
		}
		const { host, page, osr } = found;
		if (page.state.crashed || osr.isDestroyed()) return;
		const [width, height] = osr.getContentSize();
		for (const input of batch.data) {
			page.input.push(page.mapper.map(input, { width, height, scale: page.streamScale }), {
				event: event => page.contents.sendInputEvent(event),
				text: text => page.contents.insertText(text),
				roundTrip: () => runOnPage(page, "0"),
				pinch: scale => {
					if (page.contents.isDestroyed()) return;
					page.state = { ...page.state, zoom: clampPreviewZoom(page.state.zoom * scale) };
					place(host);
					publish(host, page);
				},
			});
		}
	};
	const streamDialog = (caller: IpcCaller, raw: unknown): void => {
		const { id, accept, text } = dialogAnswerSchema.parse(raw);
		streamOf(caller).stream.answerDialog(id, { accept, text: text ?? null });
	};
	const streamCopy = async (caller: IpcCaller): Promise<string> => {
		const { page } = streamOf(caller);
		const text = await runOnPage(page, "String(window.getSelection?.() ?? '')");
		return typeof text === "string" ? text.slice(0, SELECTION_MAX_CHARS) : "";
	};
	const streamPdf = async (caller: IpcCaller): Promise<{ name: string; base64: string }> => {
		const { page } = streamOf(caller);
		if (!page.state.url || page.state.crashed) throw new Error("No page to save");
		const pdf = await page.contents.printToPDF({ printBackground: true });
		if (pdf.length > PDF_MAX_BYTES) throw new Error("The page's PDF is too large to send over this link");
		return { name: `${pdfName(page.contents.getTitle())}.pdf`, base64: pdf.toString("base64") };
	};
	bind({ command, savePdf, page, streamPoll, streamInput, streamDialog, streamCopy, streamPdf, profiles });
	if (viewers) {
		// A viewer's page opens `alert`, `confirm` and `prompt` in the Preview browser, which blocks the page; its
		// shell owner asks here (preview-dialog.ts) and answers the dialog with the viewer's answer. A sender that
		// is no streamed page gets a dismissal.
		ipcMain.on(DIALOG_CHANNEL, dialogChannel(dialogStreams));
	}

	/** The first page showing `visualId` (a window's shown page first), or null. */
	const findVisual = (visualId: string) => {
		for (const host of hosts.values()) {
			const page = [host.active, ...host.pages].find(candidate => candidate.visual?.id === visualId);
			if (page) return { host, page };
		}
		return null;
	};
	/**
	 * The preview page of the visual session showing `version` of `visualId`. A web visual (an http(s) address) is
	 * never one: it lives in the session the person browses, keeps `page.visual` after they navigate elsewhere and a
	 * re-open of the same version does not reload it, so its pixels may be a site they moved to.
	 */
	const visualSessionPage = (visualId: string, version: number) => {
		for (const host of hosts.values()) {
			const page = host.pages.find(
				candidate =>
					candidate.visual?.id === visualId &&
					candidate.visual.version === version &&
					candidate.state.session === "visual" &&
					!candidate.contents.isDestroyed(),
			);
			if (page) return { host, page };
		}
		return null;
	};
	/** The visual-session page showing `version` of `visualId` that is on screen, whether or not it finished loading. */
	const onScreenVisualPage = (visualId: string, version: number) => {
		const found = visualSessionPage(visualId, version);
		// A page that is not on screen captures as nothing or as a stale frame; it is never judged.
		return found && found.host.active === found.page && found.host.layout?.visible ? found : null;
	};
	/** The on-screen page that also finished loading. */
	const shownVisualPage = (visualId: string, version: number) => {
		const found = onScreenVisualPage(visualId, version);
		if (!found) return null;
		const { state } = found.page;
		return state.url && !state.loading && !state.error && !state.crashed ? found : null;
	};
	return {
		close(visualId) {
			for (const host of [...hosts.values()])
				for (const page of host.pages.filter(candidate => candidate.visual?.id === visualId))
					removePage(host, page);
		},
		inspect(visualId) {
			const page = findVisual(visualId)?.page;
			return page
				? {
						title: page.state.title,
						url: page.state.url,
						loading: page.state.loading,
						problems: page.state.problems,
					}
				: null;
		},
		async choose(visualId, timeoutMs) {
			const found = findVisual(visualId);
			if (!found) return "none";
			const { host, page } = found;
			const { contents } = page;
			// C143: the agent's browser (or any debugger) on the page could click for the user.
			const held = () => host.agent?.page === page || contents.debugger.isAttached();
			if (held()) return "agent";
			const deadline = Date.now() + timeoutMs;
			for (;;) {
				const remaining = deadline - Date.now();
				if (remaining <= 0) return "timeout";
				const { promise: expired, resolve: expire } = Promise.withResolvers<"timeout">();
				const timer = setTimeout(() => expire("timeout"), remaining);
				const picked = await Promise.race([runOnPage(page, pageCall("choose")), expired]);
				clearTimeout(timer);
				if (picked === "timeout") {
					if (!contents.isDestroyed()) void runOnPage(page, pageCall("cancel"));
					return "timeout";
				}
				if (contents.isDestroyed() || page.visual?.id !== visualId || !host.pages.includes(page)) return "closed";
				if (picked === null) {
					// A new version (or a reload) replaced the document: wait on the next one.
					if (!contents.isLoading()) return "closed";
					const { promise: loaded, resolve: settle } = Promise.withResolvers<void>();
					contents.once("did-stop-loading", () => settle());
					contents.once("destroyed", () => settle());
					setTimeout(settle, remaining);
					await loaded;
					continue;
				}
				if (held()) return "agent";
				// Only a click the user made counts: a script's click is not trusted (page-scripts), and a trusted one
				// needs a real release on this page just now.
				if (Date.now() - page.lastInput > GESTURE_WINDOW_MS) continue;
				return picked as { value: string; text: string };
			}
		},
		async capture(visualId, version, budgetMs, appearMs) {
			const started = Date.now();
			const deadline = started + budgetMs;
			for (;;) {
				const shown = shownVisualPage(visualId, version);
				if (shown) {
					await pause(PREVIEW_CHECK_SETTLE_MS);
					// A reload, a newer version or a tab switch during the settle starts the wait again.
					if (shownVisualPage(visualId, version)?.page === shown.page) {
						// Only this page's own pixels: the app window and the user's other windows are never captured.
						const picture = await withDeadline(
							shown.page.contents.capturePage().catch(() => null),
							Math.max(CAPTURE_MIN_MS, deadline - Date.now()),
						);
						// The page captures once more at the bound: `judgeImage` only ever sees a picture within it.
						return picture
							? judgeImage(
									await fitImage(picture, { width: PREVIEW_CHECK_IMAGE_MAX, height: PREVIEW_CHECK_IMAGE_MAX }),
								)
							: null;
					}
				} else if (!onScreenVisualPage(visualId, version) && Date.now() - started >= appearMs) {
					// No window has put it on screen within what the caller allows (preview-check.ts): waiting longer would only delay the tool.
					return null;
				}
				if (Date.now() + CAPTURE_POLL_MS >= deadline) return null;
				await pause(CAPTURE_POLL_MS);
			}
		},
		flag(visualId, version, problem) {
			const shown = shownVisualPage(visualId, version);
			// Another notice (a refused download or link, an unresponsive page) is the more urgent one and stays.
			if (shown && !shown.page.state.notice) publish(shown.host, shown.page, { notice: { kind: "check", problem } });
		},
	};
}
