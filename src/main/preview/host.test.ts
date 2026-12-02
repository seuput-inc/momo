/**
 * The preview host (main) against a fake Electron: what one window's preview keeps
 * alive between hosts (its two sessions), what it leaves behind when it is disposed,
 * and where a page may go: a visual's page stays in its visual, a web page on the web.
 */
import { EventEmitter } from "node:events";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PREVIEW_TAB_LIMIT, type PreviewRequest, VISUAL_SCHEME } from "../../shared/preview";
import type { PreviewProfile } from "../../shared/preview-profiles";
import type { PreviewProfileHost } from "../shell-host/shell-calls";
import { type PreviewHostHandlers, type PreviewRelayTunnel, previewProfileRefusal, registerPreviewHost } from "./host";
import { AwakeClock, PreviewMemorySaver, setPreviewMemorySaver } from "./memory-saver";
import { type CapturedImage, PREVIEW_CHECK_BEHIND_MS } from "./preview-check";
import { parseVisualUrl } from "./visual-navigation";
import type { VisualPages } from "./visuals";

type VisualHandler = (request: { url: string }) => Promise<Response>;
type OpenHandler = (details: { url: string }) => { action: string };

const electron = vi.hoisted(() => ({
	preview: null as PreviewHostHandlers | null,
	partitions: new Map<string, unknown>(),
	requested: [] as string[],
	/** Every page closed, in order (`webContents.close`). */
	closed: [] as number[],
	/** The folder picker's answer (`dialog.showOpenDialog`). */
	openDialog: (async () => ({ canceled: true, filePaths: [] })) as (
		win: unknown,
		options: unknown,
	) => Promise<{ canceled: boolean; filePaths: string[] }>,
}));

class FakeSession extends EventEmitter {
	readonly handled = new Map<string, VisualHandler>();
	clears = 0;
	proxy: unknown = null;
	readonly protocol = {
		handle: (scheme: string, handler: VisualHandler) => {
			// Electron throws when a scheme is handled twice on one session.
			if (this.handled.has(scheme)) throw new Error(`The scheme '${scheme}' has been registered`);
			this.handled.set(scheme, handler);
		},
	};
	userAgent: [string, string?] = ["Mozilla/5.0 Electron"];
	readonly availableSpellCheckerLanguages = ["en-US", "de-DE"];
	requestHandler: ((contents: unknown, permission: string, callback: (granted: boolean) => void) => void) | null =
		null;
	checkHandler: ((contents: unknown, permission: string) => boolean) | null = null;
	setPermissionRequestHandler(handler: FakeSession["requestHandler"]): void {
		this.requestHandler = handler;
	}
	setPermissionCheckHandler(handler: FakeSession["checkHandler"]): void {
		this.checkHandler = handler;
	}
	getUserAgent(): string {
		return this.userAgent[0];
	}
	setUserAgent(userAgent: string, acceptLanguages?: string): void {
		this.userAgent = [userAgent, acceptLanguages];
	}
	getSpellCheckerLanguages(): string[] {
		return ["en-US"];
	}
	setSpellCheckerLanguages(): void {}
	async setProxy(config: unknown): Promise<void> {
		this.proxy = config;
	}
	async clearStorageData(): Promise<void> {
		this.clears += 1;
	}
	async clearCache(): Promise<void> {}
}

class FakeContents extends EventEmitter {
	static next = 1;
	readonly id = FakeContents.next++;
	/** The window this is the app renderer of (the preview's `BrowserWindow.fromWebContents`). */
	window: FakeWindow | null = null;
	/** The session the page was made in (the view's `webPreferences.session`). */
	session: FakeSession | null = null;
	closed = false;
	webrtc = "default";
	readonly loaded: string[] = [];
	openHandler: OpenHandler | null = null;
	readonly navigationHistory = { canGoBack: () => false, canGoForward: () => false };
	isDestroyed(): boolean {
		return this.closed;
	}
	send(): void {}
	setWindowOpenHandler(handler: OpenHandler): void {
		this.openHandler = handler;
	}
	setWebRTCIPHandlingPolicy(policy: string): void {
		this.webrtc = policy;
	}
	async loadURL(url: string): Promise<void> {
		this.loaded.push(url);
	}
	getURL(): string {
		return this.loaded.at(-1) ?? "";
	}
	getTitle(): string {
		return "";
	}
	isLoading(): boolean {
		return false;
	}
	getZoomFactor(): number {
		return 1;
	}
	setZoomFactor(): void {}
	/** The page's DevTools agent: what the relay's extension drives. */
	readonly debugger = Object.assign(new EventEmitter(), {
		attached: false,
		isAttached() {
			return this.attached;
		},
		attach() {
			this.attached = true;
		},
		detach() {
			this.attached = false;
		},
		sendCommand: vi.fn(async () => ({})),
	});
	getUserAgent(): string {
		return "Mozilla/5.0 Chrome/140.0.0.0 Electron";
	}
	readonly capturePage = vi.fn(async () => pngCapture());
	/** Momo's page tools (`page-scripts.ts`), run in their own world. */
	readonly executeJavaScriptInIsolatedWorld = vi.fn(
		async (_world: number, _scripts: { code: string }[]): Promise<unknown> => null,
	);
	/** The page-tool calls made so far, as `method(args)` with the prelude cut off. */
	pageCalls(): string[] {
		return this.executeJavaScriptInIsolatedWorld.mock.calls.map(
			([, [script]]) => script?.code.slice(script.code.lastIndexOf("globalThis.__momo[")) ?? "",
		);
	}
	close(): void {
		this.closed = true;
		electron.closed.push(this.id);
	}
}

class FakeView {
	readonly webContents = new FakeContents();
	lastBounds: { x: number; y: number; width: number; height: number } | null = null;
	visible = true;
	/** The page whose DevTools this view shows (the shell's `webPreferences.inspect`). */
	readonly inspect: number | undefined;
	constructor(options?: { webPreferences?: { session?: FakeSession; inspect?: number } }) {
		this.webContents.session = options?.webPreferences?.session ?? null;
		this.inspect = options?.webPreferences?.inspect;
	}
	setVisible(visible: boolean): void {
		this.visible = visible;
	}
	setBounds(bounds: { x: number; y: number; width: number; height: number }): void {
		this.lastBounds = bounds;
	}
}

class FakeWindow extends EventEmitter {
	static next = 1;
	readonly id = FakeWindow.next++;
	readonly webContents = new FakeContents();
	readonly views = new Set<FakeView>();
	contentSize: [number, number] = [1000, 800];
	readonly contentView = {
		addChildView: (view: FakeView) => this.views.add(view),
		removeChildView: (view: FakeView) => this.views.delete(view),
	};
	constructor() {
		super();
		this.webContents.window = this;
	}
	isDestroyed(): boolean {
		return false;
	}
	getContentSize(): [number, number] {
		return this.contentSize;
	}
}

/** A capture as Electron's `NativeImage` gives it: `PNG` bytes, empty when nothing was painted. */
function pngCapture(empty = false): CapturedImage {
	return {
		isEmpty: () => empty,
		getSize: () => ({ width: 800, height: 600 }),
		resize: () => pngCapture(),
		toPNG: () => Buffer.from("png"),
	};
}

let visualPages: VisualPages | undefined;

// The factory only builds lookups; the fakes above are used when the host calls them.
vi.mock("electron", () => ({
	app: { getPath: () => "/tmp", getPreferredSystemLanguages: () => ["de-DE"] },
	dialog: { showOpenDialog: (win: unknown, options: unknown) => electron.openDialog(win, options) },
	BrowserWindow: { fromWebContents: (sender: FakeContents) => sender.window },
	session: {
		fromPartition: (name: string) => {
			electron.requested.push(name);
			const found = electron.partitions.get(name) ?? new FakeSession();
			electron.partitions.set(name, found);
			return found;
		},
	},
	WebContentsView: function WebContentsView(options?: { webPreferences?: { session?: FakeSession } }) {
		return new FakeView(options);
	},
}));

/** A window whose renderer asks the preview host for things, as `preview:command` does. */
function openWindow() {
	const win = new FakeWindow();
	const preview = electron.preview;
	if (!preview) throw new Error("preview host not registered");
	return {
		win,
		sender: win.webContents,
		ask: (request: unknown) =>
			preview.command(
				{ win: win as never, browserWindow: win as never, sender: win.webContents as never },
				request as PreviewRequest,
			),
		pages: () => [...win.views].filter(view => view.inspect === undefined).map(view => view.webContents),
		/** The docked DevTools views, each naming the page it inspects. */
		docks: () => [...win.views].filter(view => view.inspect !== undefined),
		viewOf: (contents: FakeContents) => [...win.views].find(view => view.webContents === contents),
	};
}

const sessionOf = (name: string) => electron.partitions.get(name) as FakeSession;

const VISUAL = "0123456789abcdef";
const OTHER = "fedcba9876543210";
/** An http(s) visual: its page is in the session the person browses. */
const WEB_VISUAL = "aaaaaaaaaaaaaaaa";
const WEB_URL = "https://example.com/";

function register(serve = vi.fn(async () => new Response("served")), remote?: { tunnel: PreviewRelayTunnel }) {
	// Only the slice of the store the host reads: two file visuals, `VISUAL` and `OTHER`, with versions 1 and 2, and
	// one web visual.
	const file = (id: string) => id === VISUAL || id === OTHER;
	const visuals = {
		parse: parseVisualUrl,
		view: (id: string, version?: number) =>
			file(id) ? { version: version ?? 2 } : id === WEB_VISUAL ? { version: 1 } : null,
		url: (id: string, version = 2) =>
			file(id) ? `${VISUAL_SCHEME}://v${version}-${id}/index.html` : id === WEB_VISUAL ? WEB_URL : null,
		serve,
		list: async () => [],
		forTab: () => [VISUAL, OTHER, WEB_VISUAL],
		addToTab: async () => true,
	};
	visualPages = registerPreviewHost(
		handlers => {
			electron.preview = handlers;
		},
		() => Boolean(remote),
		visuals as never,
		undefined,
		remote?.tunnel,
	);
	return serve;
}

/** The page asks to go to `url` (a link, `location`, a meta refresh…); true when the host let it. */
function navigate(contents: FakeContents, url: string, isMainFrame = true, event = "will-frame-navigate"): boolean {
	const preventDefault = vi.fn();
	contents.emit(event, { url, isMainFrame, preventDefault });
	return preventDefault.mock.calls.length === 0;
}

/** A real mouse release on the page, as Electron's `input-event` reports it. */
const release = (contents: FakeContents) => contents.emit("input-event", {}, { type: "mouseUp" });

/** A window showing `VISUAL` in its one tab; its page's contents. */
async function showVisual() {
	register();
	const window = openWindow();
	await window.ask({ action: "showVisual", tabId: "tab", visualId: VISUAL });
	const [page] = window.pages();
	if (!page) throw new Error("no page");
	return { ...window, page };
}

beforeEach(() => {
	electron.preview = null;
	electron.partitions.clear();
	electron.requested.length = 0;
	electron.closed.length = 0;
	electron.openDialog = async () => ({ canceled: true, filePaths: [] });
});

describe("preview host", () => {
	it("applies consecutive zoom steps to the host's latest level before a renderer receives state", async () => {
		register();
		const { ask } = openWindow();
		const first = ask({ action: "zoomIn" });
		const second = ask({ action: "zoomIn" });
		expect((await first).zoom).toBe(1.1);
		expect((await second).zoom).toBe(1.2);
		expect((await ask({ action: "zoomOut" })).zoom).toBe(1.1);
		expect((await ask({ action: "zoom", zoom: 1 })).zoom).toBe(1);
		await ask({ action: "zoom", zoom: 2 });
		expect((await ask({ action: "zoomIn" })).zoom).toBe(2);
	});

	it("keeps one pair of sessions per window across hosts and forgets what the last host browsed", async () => {
		register();
		const first = openWindow();
		await first.ask({ action: "clearProblems" });
		// The packaged locales leave Chromium on en-US; pages get the system's languages instead.
		expect(sessionOf(`preview-${first.win.id}`).userAgent).toEqual(["Mozilla/5.0 Electron", "de-DE,de,en-US,en"]);
		const web = sessionOf(`preview-${first.win.id}`);
		const visual = sessionOf(`preview-visual-${first.win.id}`);
		await first.ask({ action: "dispose" });
		await first.ask({ action: "clearProblems" });
		await first.ask({ action: "dispose" });
		await first.ask({ action: "clearProblems" });
		// Two names, two sessions, one protocol handler (a second `handle` would throw).
		expect(new Set(electron.requested)).toEqual(
			new Set([`preview-${first.win.id}`, `preview-visual-${first.win.id}`]),
		);
		expect(electron.partitions.size).toBe(2);
		expect(web.clears).toBe(2);
		expect(visual.clears).toBe(2);
		// Another window keeps its own.
		const second = openWindow();
		await second.ask({ action: "clearProblems" });
		expect(electron.partitions.size).toBe(4);
	});

	it("leaves no listener on the window or the app renderer once disposed", async () => {
		register();
		const { win, sender, ask } = openWindow();
		for (let round = 0; round < 12; round++) {
			await ask({ action: "clearProblems" });
			expect(win.listenerCount("closed")).toBe(1);
			expect(sender.listenerCount("did-start-navigation")).toBe(1);
			await ask({ action: "dispose" });
			expect(win.listenerCount("closed")).toBe(0);
			expect(sender.listenerCount("did-start-navigation")).toBe(0);
		}
	});

	it("disposes with its window and on the app renderer's own main-frame navigation only", async () => {
		register();
		const { win, sender, ask, pages } = openWindow();
		await ask({ action: "newTab" });
		const shown = pages();
		expect(shown).toHaveLength(2);
		// Frames inside the app and in-page navigation are not a reload.
		sender.emit("did-start-navigation", { isMainFrame: false, isSameDocument: false });
		sender.emit("did-start-navigation", { isMainFrame: true, isSameDocument: true });
		expect(pages()).toHaveLength(2);
		expect(shown.every(contents => !contents.closed)).toBe(true);
		sender.emit("did-start-navigation", { isMainFrame: true, isSameDocument: false });
		expect(shown.every(contents => contents.closed)).toBe(true);
		expect(win.views.size).toBe(0);
		expect(win.listenerCount("closed")).toBe(0);

		await ask({ action: "clearProblems" });
		const next = pages();
		expect(next).toHaveLength(1);
		win.emit("closed");
		expect(next.every(contents => contents.closed)).toBe(true);
		expect(sender.listenerCount("did-start-navigation")).toBe(0);
	});

	it("serves omp-visual only on the visual session, which has no route out", async () => {
		const serve = register();
		const { win, ask } = openWindow();
		await ask({ action: "clearProblems" });
		expect(sessionOf(`preview-${win.id}`).handled.has(VISUAL_SCHEME)).toBe(false);
		expect(sessionOf(`preview-${win.id}`).proxy).toBeNull();
		const visual = sessionOf(`preview-visual-${win.id}`);
		expect(visual.proxy).toEqual({
			mode: "fixed_servers",
			proxyRules: "http://127.0.0.1:1",
			proxyBypassRules: "<-loopback>",
		});
		const response = await visual.handled.get(VISUAL_SCHEME)?.({
			url: "omp-visual://v1-0123456789abcdef/index.html",
		});
		expect(await response?.text()).toBe("served");
		expect(serve).toHaveBeenCalledWith("omp-visual://v1-0123456789abcdef/index.html");
	});

	it("shows a visual in a page of the visual session, replacing an empty web tab, never loading it into the web", async () => {
		const { win, ask, page, pages } = await showVisual();
		expect(pages()).toHaveLength(1);
		expect(page.session).toBe(sessionOf(`preview-visual-${win.id}`));
		expect(page.loaded).toEqual([`omp-visual://v2-${VISUAL}/index.html`]);
		// WebRTC over UDP never leaves; over TCP it meets the session's dead proxy.
		expect(page.webrtc).toBe("disable_non_proxied_udp");
		expect((await ask({ action: "clearProblems" })).session).toBe("visual");

		// An address the user types on a visual's tab opens a web tab beside it.
		const state = await ask({ action: "load", url: "https://example.com/" });
		expect(state.session).toBe("web");
		expect(pages()).toHaveLength(2);
		const web = pages()[1];
		expect(web?.session).toBe(sessionOf(`preview-${win.id}`));
		expect(web?.loaded).toEqual(["https://example.com/"]);
		expect(web?.webrtc).toBe("default");
		expect(page.loaded).toHaveLength(1);
	});

	it("at the tab limit shows another visual in a new page, never in the page the first one used", async () => {
		const { ask, page, pages } = await showVisual();
		const first = (await ask({ action: "layout", bounds: { x: 0, y: 0, width: 600, height: 400 }, visible: true }))
			.tabs[0];
		if (!first) throw new Error("no tab");
		for (let opened = 1; opened < PREVIEW_TAB_LIMIT; opened++) await ask({ action: "newTab" });
		expect(pages()).toHaveLength(PREVIEW_TAB_LIMIT);
		await ask({ action: "selectTab", id: first.id });
		await ask({ action: "showVisual", tabId: "tab", visualId: OTHER });
		// The native host gives every visual page its own cookie jar: the old page would carry VISUAL's cookies to OTHER.
		expect(page.closed).toBe(true);
		expect(page.loaded).toEqual([`omp-visual://v2-${VISUAL}/index.html`]);
		const replacement = pages().find(contents => contents.loaded.includes(`omp-visual://v2-${OTHER}/index.html`));
		expect(replacement).toBeDefined();
		expect(replacement).not.toBe(page);
		expect(pages()).toHaveLength(PREVIEW_TAB_LIMIT);
	});

	it("keeps a visual's page inside its own visual, whatever the page starts", async () => {
		const { page, pages } = await showVisual();
		// Leaving for the web, by link, `location`, form, meta refresh or a frame, never happens.
		expect(navigate(page, "https://evil.example/?d=secret")).toBe(false);
		expect(navigate(page, "http://127.0.0.1:9/")).toBe(false);
		expect(navigate(page, "https://evil.example/frame", false)).toBe(false);
		expect(navigate(page, "data:text/html,<p>x")).toBe(false);
		expect(navigate(page, `blob:omp-visual://v2-${VISUAL}/uuid`)).toBe(false);
		expect(navigate(page, `omp-visual://v1-${OTHER}/index.html`)).toBe(false);
		// Nor through a redirect.
		expect(navigate(page, "https://evil.example/", true, "will-redirect")).toBe(false);
		// Within its own visual (any version) and to an empty document it may.
		expect(navigate(page, `omp-visual://v1-${VISUAL}/index.html`)).toBe(true);
		expect(navigate(page, `omp-visual://v2-${VISUAL}/other.html#x`)).toBe(true);
		expect(navigate(page, "about:blank")).toBe(true);
		expect(navigate(page, "about:srcdoc", false)).toBe(true);
		// Its popups never open, as tabs or otherwise.
		expect(page.openHandler?.({ url: "https://evil.example/?d=secret" })).toEqual({ action: "deny" });
		expect(page.openHandler?.({ url: `omp-visual://v2-${VISUAL}/index.html` })).toEqual({ action: "deny" });
		expect(pages()).toHaveLength(1);
		expect(page.loaded).toHaveLength(1);
	});

	it("offers the whole address a visual tried to open only right after the user's own click", async () => {
		const { page, ask } = await showVisual();
		const url = "https://docs.example/guide?q=a%20b#part";
		// A script's navigation or popup, with no real input, is refused without a word.
		navigate(page, url);
		page.openHandler?.({ url });
		expect((await ask({ action: "clearProblems" })).notice).toBeNull();
		// A frame's is refused too, without an offer.
		release(page);
		navigate(page, url, false);
		expect((await ask({ action: "clearProblems" })).notice).toBeNull();
		// After a real release on the page, the user sees it in full and decides.
		navigate(page, url);
		expect((await ask({ action: "clearProblems" })).notice).toEqual({ kind: "link", url });
		await ask({ action: "dismissNotice" });
		release(page);
		page.openHandler?.({ url: "https://other.example/" });
		expect((await ask({ action: "clearProblems" })).notice).toEqual({ kind: "link", url: "https://other.example/" });
		// Never for something that is no web address.
		await ask({ action: "dismissNotice" });
		release(page);
		navigate(page, "file:///etc/passwd");
		expect((await ask({ action: "clearProblems" })).notice).toBeNull();
	});

	it("keeps a web page on web addresses and opens its popups as web tabs", async () => {
		register();
		const { ask, pages } = openWindow();
		await ask({ action: "load", url: "https://example.com/" });
		const [web] = pages();
		if (!web) throw new Error("no page");
		expect(navigate(web, "https://example.org/")).toBe(true);
		expect(navigate(web, `omp-visual://v2-${VISUAL}/index.html`)).toBe(false);
		expect(navigate(web, "file:///etc/passwd")).toBe(false);
		expect(web.openHandler?.({ url: "https://example.org/popup" })).toEqual({ action: "deny" });
		expect(pages()).toHaveLength(2);
		expect(pages()[1]?.loaded).toEqual(["https://example.org/popup"]);
	});

	it("opens at most four tabs a page asks for within two seconds, then lets it open more", async () => {
		vi.useFakeTimers({ toFake: ["Date"] });
		try {
			register();
			const { ask, pages } = openWindow();
			await ask({ action: "load", url: "https://example.com/" });
			const [web] = pages();
			for (let index = 0; index < 6; index++) web?.openHandler?.({ url: `https://example.org/${index}` });
			expect(pages()).toHaveLength(5);
			// The person's own new tab is never counted against the page.
			await ask({ action: "newTab" });
			expect(pages()).toHaveLength(6);
			vi.advanceTimersByTime(2000);
			web?.openHandler?.({ url: "https://example.org/later" });
			expect(pages()).toHaveLength(7);
		} finally {
			vi.useRealTimers();
		}
	});

	it("never lets the agent's browser onto a visual's page", async () => {
		const { ask } = await showVisual();
		await expect(
			ask({ action: "agentStart", tabId: "tab", url: "ws://127.0.0.1:1/extension", token: "x".repeat(32) }),
		).rejects.toThrow("Agent browsing is for web pages, not visuals");
	});

	it("says a main-frame load that has not committed after 5 s is slow, until it commits, fails or stops", async () => {
		register();
		const { ask, pages } = openWindow();
		await ask({ action: "load", url: "https://example.com/" });
		const [page] = pages();
		if (!page) throw new Error("no page");
		const notice = async () => (await ask({ action: "clearProblems" })).notice;
		const start = (details = { isMainFrame: true, isSameDocument: false }) =>
			page.emit("did-start-navigation", details);
		vi.useFakeTimers();
		try {
			start();
			await vi.advanceTimersByTimeAsync(4999);
			expect(await notice()).toBeNull();
			await vi.advanceTimersByTimeAsync(1);
			expect(await notice()).toEqual({ kind: "slow" });
			page.emit("did-navigate", {}, "https://example.com/");
			expect(await notice()).toBeNull();

			// A frame's load and an in-page move are never the page's own load.
			start({ isMainFrame: false, isSameDocument: false });
			start({ isMainFrame: true, isSameDocument: true });
			await vi.advanceTimersByTimeAsync(6000);
			expect(await notice()).toBeNull();

			// A failure ends it; a newer navigation's abort of the old one does not.
			start();
			page.emit("did-fail-load", {}, -3, "ERR_ABORTED", "https://example.com/", true);
			await vi.advanceTimersByTimeAsync(5000);
			expect(await notice()).toEqual({ kind: "slow" });
			page.emit("did-fail-load", {}, -105, "ERR_NAME_NOT_RESOLVED", "https://example.com/", true);
			expect(await notice()).toBeNull();

			// Stopped before the 5 s: nothing is said.
			start();
			await vi.advanceTimersByTimeAsync(3000);
			page.emit("did-stop-loading");
			await vi.advanceTimersByTimeAsync(3000);
			expect(await notice()).toBeNull();

			// A more urgent notice stays.
			page.emit("unresponsive");
			start();
			await vi.advanceTimersByTimeAsync(5000);
			expect(await notice()).toEqual({ kind: "unresponsive" });
		} finally {
			vi.useRealTimers();
		}
	});

	it("tries a dev server that refused the load again while the page shows, until it answers or the person moves on", async () => {
		register();
		const { ask, pages } = openWindow();
		await ask({ action: "layout", bounds: { x: 0, y: 0, width: 400, height: 300 }, visible: true });
		await ask({ action: "load", url: "http://localhost:3000/" });
		const [page] = pages();
		if (!page) throw new Error("no page");
		const state = () => ask({ action: "clearProblems" });
		const refuse = (url = "http://localhost:3000/") =>
			page.emit("did-fail-load", {}, -102, "net::ERR_CONNECTION_REFUSED", url, true);
		vi.useFakeTimers();
		try {
			refuse();
			expect(await state()).toMatchObject({ retrying: true, error: "net::ERR_CONNECTION_REFUSED" });
			await vi.advanceTimersByTimeAsync(999);
			expect(page.loaded).toEqual(["http://localhost:3000/"]);
			await vi.advanceTimersByTimeAsync(1);
			expect(page.loaded).toEqual(["http://localhost:3000/", "http://localhost:3000/"]);
			// Each attempt keeps the failure on screen; Chromium's own error page is no answer.
			page.emit("did-start-loading");
			page.emit("did-navigate", {}, "chrome-error://chromewebdata/");
			refuse();
			expect(await state()).toMatchObject({ retrying: true, error: "net::ERR_CONNECTION_REFUSED" });
			await vi.advanceTimersByTimeAsync(1000);
			expect(page.loaded).toHaveLength(3);
			// The server answered.
			page.emit("did-navigate", {}, "http://localhost:3000/");
			expect(await state()).toMatchObject({ retrying: false, error: null });
			await vi.advanceTimersByTimeAsync(10_000);
			expect(page.loaded).toHaveLength(3);

			// A site on the web that refused is not a dev server: it is not tried again.
			refuse("https://example.com/");
			expect(await state()).toMatchObject({ retrying: false });
			await vi.advanceTimersByTimeAsync(10_000);
			expect(page.loaded).toHaveLength(3);

			// The person's own address replaces the retry.
			refuse();
			await ask({ action: "load", url: "https://example.org/" });
			await vi.advanceTimersByTimeAsync(10_000);
			expect(page.loaded.at(-1)).toBe("https://example.org/");
			expect(page.loaded.filter(url => url === "http://localhost:3000/")).toHaveLength(3);
		} finally {
			vi.useRealTimers();
		}
	});

	it("keeps each web page a tab committed in this computer's history, never a visual's", async () => {
		const add = vi.fn(async () => true);
		const visuals = { parse: parseVisualUrl, view: () => null, url: () => null, list: async () => [] };
		registerPreviewHost(
			handlers => {
				electron.preview = handlers;
			},
			() => false,
			visuals as never,
			undefined,
			undefined,
			{
				add,
				list: async () => [],
				remove: async () => null,
				clear: async () => null,
			},
		);
		const { ask, pages } = openWindow();
		await ask({ action: "load", url: "http://localhost:5173/" });
		const [page] = pages();
		if (!page) throw new Error("no page");
		page.emit("did-navigate", {}, "http://localhost:5173/");
		page.emit("did-stop-loading");
		// A stop with no commit (a reload of the same document's resources) records nothing more.
		page.emit("did-stop-loading");
		page.emit("did-navigate", {}, "chrome-error://chromewebdata/");
		page.emit("did-stop-loading");
		expect(add.mock.calls).toEqual([["http://localhost:5173/", ""]]);
	});

	describe("Preview check", () => {
		const BOUNDS = { x: 0, y: 0, width: 600, height: 400 };
		const BEHIND = PREVIEW_CHECK_BEHIND_MS;
		/** The visual's page, laid out on screen and done loading. */
		async function loadedVisual() {
			const shown = await showVisual();
			await shown.ask({ action: "layout", bounds: BOUNDS, visible: true });
			shown.page.emit("did-stop-loading");
			return shown;
		}

		it("captures only the visual's own page once it is on screen and loaded, as a PNG", async () => {
			const { page } = await loadedVisual();
			const image = await visualPages?.capture(VISUAL, 2, 2000, BEHIND);
			expect(image).toEqual({ data: Buffer.from("png").toString("base64"), mimeType: "image/png" });
			expect(page.capturePage).toHaveBeenCalledTimes(1);
		});

		it.each([
			["a page that is not on screen", false, true, VISUAL, 2],
			["a page still loading", true, false, VISUAL, 2],
			["a version the page does not show", true, true, VISUAL, 1],
			["a visual no page shows", true, true, OTHER, 2],
		])("captures nothing for %s", async (_name, onScreen, loaded, visualId, version) => {
			const { page, ask } = await showVisual();
			if (onScreen) await ask({ action: "layout", bounds: BOUNDS, visible: true });
			if (loaded) page.emit("did-stop-loading");
			expect(await visualPages?.capture(visualId, version, 150, BEHIND)).toBeNull();
			expect(page.capturePage).not.toHaveBeenCalled();
		});

		it("gives up at once on a page of a tab behind, without spending the capture budget", async () => {
			vi.useFakeTimers();
			try {
				// The page exists but its panel is not on screen (no layout), and its tab is not in front: nobody shows it now.
				const { page } = await showVisual();
				page.emit("did-stop-loading");
				let answer: unknown = "pending";
				void visualPages?.capture(VISUAL, 2, 2000, BEHIND).then(image => {
					answer = image;
				});
				await vi.advanceTimersByTimeAsync(399);
				expect(answer).toBe("pending");
				await vi.advanceTimersByTimeAsync(100);
				expect(answer).toBeNull();
				expect(page.capturePage).not.toHaveBeenCalled();
			} finally {
				vi.useRealTimers();
			}
		});

		it("gives a page of the tab in front the whole budget to reach the screen: a busy window mounts its panel late", async () => {
			vi.useFakeTimers();
			try {
				// e2e on a renderer 4x and 8x slower: the page was asked for and still not laid out 450 ms after the tool opened it.
				const { page, ask } = await showVisual();
				let answer: unknown = "pending";
				void visualPages?.capture(VISUAL, 2, 2000, 2000).then(image => {
					answer = image;
				});
				await vi.advanceTimersByTimeAsync(1200);
				expect(answer).toBe("pending");
				await ask({ action: "layout", bounds: BOUNDS, visible: true });
				page.emit("did-stop-loading");
				await vi.advanceTimersByTimeAsync(400);
				expect(answer).toEqual({ data: Buffer.from("png").toString("base64"), mimeType: "image/png" });
			} finally {
				vi.useRealTimers();
			}
		});

		it("still gives up when the budget runs out for a tab in front that never reaches the screen", async () => {
			vi.useFakeTimers();
			try {
				const { page } = await showVisual();
				page.emit("did-stop-loading");
				let answer: unknown = "pending";
				void visualPages?.capture(VISUAL, 2, 2000, 2000).then(image => {
					answer = image;
				});
				await vi.advanceTimersByTimeAsync(1900);
				expect(answer).toBe("pending");
				await vi.advanceTimersByTimeAsync(150);
				expect(answer).toBeNull();
				expect(page.capturePage).not.toHaveBeenCalled();
			} finally {
				vi.useRealTimers();
			}
		});

		it("still waits for a page that appears on screen a moment after the tool opened it", async () => {
			vi.useFakeTimers();
			try {
				const { page, ask } = await showVisual();
				let answer: unknown = "pending";
				void visualPages?.capture(VISUAL, 2, 2000, BEHIND).then(image => {
					answer = image;
				});
				await vi.advanceTimersByTimeAsync(200);
				await ask({ action: "layout", bounds: BOUNDS, visible: true });
				page.emit("did-stop-loading");
				await vi.advanceTimersByTimeAsync(400);
				expect(answer).toEqual({ data: Buffer.from("png").toString("base64"), mimeType: "image/png" });
			} finally {
				vi.useRealTimers();
			}
		});

		it("never captures a web visual's page, which may show a site the person moved to; a visual-session page is captured", async () => {
			register();
			const { ask, pages } = openWindow();
			await ask({ action: "showVisual", tabId: "tab", visualId: WEB_VISUAL });
			const [web] = pages();
			if (!web) throw new Error("no page");
			await ask({ action: "layout", bounds: BOUNDS, visible: true });
			web.emit("did-stop-loading");
			expect(web.loaded).toEqual([WEB_URL]);
			expect(await visualPages?.capture(WEB_VISUAL, 1, 600, BEHIND)).toBeNull();
			expect(web.capturePage).not.toHaveBeenCalled();
			// Nor does a notice land on it.
			visualPages?.flag(WEB_VISUAL, 1, "error");
			expect((await ask({ action: "clearProblems" })).notice).toBeNull();

			// The person browsing on away from it changes nothing: the page keeps its visual, still never captured.
			web.emit("did-navigate", {}, "https://bank.example/account");
			expect(await visualPages?.capture(WEB_VISUAL, 1, 600, BEHIND)).toBeNull();
			expect(web.capturePage).not.toHaveBeenCalled();

			// A file visual in the visual session beside it is.
			await ask({ action: "showVisual", tabId: "tab", visualId: VISUAL });
			const visual = pages().find(contents => contents !== web);
			if (!visual) throw new Error("no visual page");
			visual.emit("did-stop-loading");
			expect(await visualPages?.capture(VISUAL, 2, 2000, BEHIND)).not.toBeNull();
			expect(visual.capturePage).toHaveBeenCalledTimes(1);
		});

		it("treats a capture with no pixels as no capture", async () => {
			const { page } = await loadedVisual();
			page.capturePage.mockResolvedValueOnce(pngCapture(true));
			expect(await visualPages?.capture(VISUAL, 2, 2000, BEHIND)).toBeNull();
		});

		it("shows the judge's notice on that page, never over another notice, and drops it when the page reloads", async () => {
			const { page, ask } = await loadedVisual();
			visualPages?.flag(VISUAL, 2, "blank");
			expect((await ask({ action: "clearProblems" })).notice).toEqual({ kind: "check", problem: "blank" });
			await ask({ action: "dismissNotice" });
			expect((await ask({ action: "clearProblems" })).notice).toBeNull();

			visualPages?.flag(VISUAL, 2, "error");
			expect((await ask({ action: "clearProblems" })).notice).toEqual({ kind: "check", problem: "error" });
			page.emit("did-start-loading");
			expect((await ask({ action: "clearProblems" })).notice).toBeNull();

			page.emit("unresponsive");
			visualPages?.flag(VISUAL, 2, "error");
			expect((await ask({ action: "clearProblems" })).notice).toEqual({ kind: "unresponsive" });
		});

		it("flags only the version the page shows", async () => {
			const { ask } = await loadedVisual();
			visualPages?.flag(VISUAL, 1, "error");
			expect((await ask({ action: "clearProblems" })).notice).toBeNull();
		});
	});
});

/** A tunnel to a paired host's relay, as `RemoteDevices.previewRelay` returns it: frames by hand. */
class FakeRelaySocket {
	readonly ready: Promise<void>;
	#messages: Array<(data: string) => void> = [];
	#closes: Array<(lost: boolean) => void> = [];
	readonly sent: string[] = [];
	isOpen = false;
	closed = false;
	constructor(opening: Promise<void>) {
		this.ready = opening.then(() => {
			this.isOpen = true;
		});
		this.ready.catch(() => {});
	}
	send(data: string): void {
		this.sent.push(data);
	}
	close(): void {
		this.end(false);
	}
	/** The socket ends; `lost`: the paired link dropped under it. */
	end(lost: boolean): void {
		if (this.closed) return;
		this.closed = true;
		this.isOpen = false;
		for (const listener of this.#closes) listener(lost);
	}
	onMessage(listener: (data: string) => void): void {
		this.#messages.push(listener);
	}
	onClose(listener: (lost: boolean) => void): void {
		this.#closes.push(listener);
	}
	/** The relay sends a frame. */
	push(data: object): void {
		for (const listener of this.#messages) listener(JSON.stringify(data));
	}
	frames(): Array<Record<string, unknown>> {
		return this.sent.map(frame => JSON.parse(frame) as Record<string, unknown>);
	}
}

describe("agent browsing on a paired host's tab", () => {
	const RELAY = { action: "agentStart", tabId: "tab", url: "http://127.0.0.1:9333", token: "x".repeat(32) } as const;

	/** A window whose tab runs on a paired host, with `tunnel` giving it the relay's socket. */
	function remoteWindow(socket: FakeRelaySocket | null | (() => FakeRelaySocket | null)) {
		register(undefined, { tunnel: typeof socket === "function" ? socket : () => socket });
		const window = openWindow();
		const dialed = vi.fn();
		vi.stubGlobal("WebSocket", dialed);
		return { ...window, dialed };
	}
	const open = () => {
		const opening = Promise.withResolvers<void>();
		return { socket: new FakeRelaySocket(opening.promise), opening };
	};

	afterEach(() => {
		vi.unstubAllGlobals();
		vi.useRealTimers();
	});

	it("runs the relay's extension on this computer's page over the tunnel, never dialing the host's address", async () => {
		const { socket, opening } = open();
		const { ask, pages, dialed } = remoteWindow(socket);
		await ask({ action: "load", url: "https://example.com/" });
		const starting = ask(RELAY);
		// The banner is up (waiting) while the tunnel opens, and nothing is said to the relay before it is open.
		expect(socket.sent).toEqual([]);
		opening.resolve();
		expect((await starting).agent).toEqual({ tabId: "tab", attached: false, lastAction: "" });
		expect(dialed).not.toHaveBeenCalled();

		const [hello] = socket.frames();
		expect(hello).toMatchObject({ t: "hello", tabs: [{ url: "https://example.com/", active: true }] });

		// The relay's frames drive this page's debugger, and answers go back over the tunnel.
		const [page] = pages();
		socket.push({ t: "rpc", id: 1, op: "attach" });
		await vi.waitFor(() => expect(socket.frames().at(-1)).toEqual({ t: "rpcResult", id: 1, ok: true, result: {} }));
		expect(page?.debugger.attached).toBe(true);
		socket.push({ t: "rpc", id: 2, op: "send", method: "Page.navigate", params: { url: "https://example.org/" } });
		await vi.waitFor(() => expect(socket.frames().at(-1)).toMatchObject({ id: 2, ok: true }));
		expect(page?.debugger.sendCommand).toHaveBeenCalledWith(
			"Page.navigate",
			{ url: "https://example.org/" },
			undefined,
		);
	});

	it("draws the agent's pointer where its mouse events land and takes it out of its screenshots (FT65)", async () => {
		const { socket, opening } = open();
		const { ask, pages } = remoteWindow(socket);
		await ask({ action: "load", url: "https://example.com/" });
		opening.resolve();
		await ask(RELAY);
		const [page] = pages();
		if (!page) throw new Error("No page");
		const cursorCalls = () => page.pageCalls().filter(call => call.includes('["cursor"]'));
		socket.push({ t: "rpc", id: 1, op: "attach" });
		socket.push({
			t: "rpc",
			id: 2,
			op: "send",
			method: "Input.dispatchMouseEvent",
			params: { type: "mousePressed", x: 120, y: 48, button: "left" },
		});
		await vi.waitFor(() => expect(socket.frames().at(-1)).toMatchObject({ id: 2, ok: true }));
		expect(cursorCalls()).toEqual(['globalThis.__momo["cursor"](...[{"x":120,"y":48}])']);
		// The screenshot is taken only after the pointer was hidden.
		const order: string[] = [];
		page.executeJavaScriptInIsolatedWorld.mockImplementationOnce(async () => {
			order.push("hidden");
			return null;
		});
		page.debugger.sendCommand.mockImplementationOnce(async () => {
			order.push("captured");
			return {};
		});
		socket.push({ t: "rpc", id: 3, op: "send", method: "Page.captureScreenshot", params: {} });
		await vi.waitFor(() => expect(socket.frames().at(-1)).toMatchObject({ id: 3, ok: true }));
		expect(order).toEqual(["hidden", "captured"]);
		expect(cursorCalls().at(-1)).toBe('globalThis.__momo["cursor"](...[null])');
		// A mouse event inside a frame's own session has that frame's coordinates: no pointer for it.
		socket.push({
			t: "rpc",
			id: 4,
			op: "send",
			sessionId: "frame",
			method: "Input.dispatchMouseEvent",
			params: { type: "mouseMoved", x: 1, y: 1 },
		});
		await vi.waitFor(() => expect(socket.frames().at(-1)).toMatchObject({ id: 4 }));
		expect(cursorCalls()).toHaveLength(2);
	});

	it("never lets the host's agent open this computer's own addresses", async () => {
		const { socket, opening } = open();
		const { ask } = remoteWindow(socket);
		await ask({ action: "load", url: "https://example.com/" });
		opening.resolve();
		await ask(RELAY);
		for (const [id, url] of [
			[1, "http://localhost:3000/"],
			[2, "http://127.0.0.1:47831/"],
			[3, "file:///etc/passwd"],
		] as const) {
			socket.push({ t: "rpc", id, op: "send", method: "Page.navigate", params: { url } });
			await vi.waitFor(() => expect(socket.frames().at(-1)).toMatchObject({ id, ok: false }));
		}
	});

	it("takes the page back: Take over closes the tunnel and drops the banner; the relay closing does too", async () => {
		const first = open();
		const { ask } = remoteWindow(first.socket);
		first.opening.resolve();
		expect((await ask(RELAY)).agent).not.toBeNull();
		expect((await ask({ action: "agentStop" })).agent).toBeNull();
		expect(first.socket.closed).toBe(true);

		// The host's relay going away (its tab's omp stopped, the link dropped) ends it the same way.
		const second = open();
		const again = remoteWindow(second.socket);
		second.opening.resolve();
		await again.ask(RELAY);
		second.socket.close();
		expect((await again.ask({ action: "clearProblems" })).agent).toBeNull();
	});

	it("keeps the page the agent's while the link is down, lets the panel back in without releasing it, and Take over ends the wait", async () => {
		const tunnels: FakeRelaySocket[] = [];
		const { ask, sender } = remoteWindow(() => {
			const socket = new FakeRelaySocket(Promise.resolve());
			tunnels.push(socket);
			return socket;
		});
		await ask({ action: "load", url: "https://example.com/" });
		await ask(RELAY);
		tunnels[0]?.end(true);
		// The page stays the agent's while the link is down, so the panel does not release the tab's relay.
		expect((await ask({ action: "clearProblems" })).agent).toMatchObject({ tabId: "tab", reconnecting: true });
		expect(tunnels).toHaveLength(1);

		// The link is back and the panel lets the agent in again: no state in between drops the agent.
		const sent = vi.spyOn(sender, "send");
		expect((await ask(RELAY)).agent).toEqual({ tabId: "tab", attached: false, lastAction: "" });
		const agents = sent.mock.calls.map(call => ((call as unknown[])[1] as { agent?: unknown } | undefined)?.agent);
		expect(agents.length).toBeGreaterThan(0);
		expect(agents.filter(agent => agent === null)).toEqual([]);
		expect(tunnels[1]?.frames()[0]).toMatchObject({ t: "hello" });

		// Dropped again, then taken back: the agent is gone.
		tunnels[1]?.end(true);
		expect((await ask({ action: "agentStop" })).agent).toBeNull();
	});

	it("lets the agent go when the relay itself closed or another page is shown while the link is down", async () => {
		const tunnels: FakeRelaySocket[] = [];
		const { ask } = remoteWindow(() => {
			const socket = new FakeRelaySocket(Promise.resolve());
			tunnels.push(socket);
			return socket;
		});
		await ask(RELAY);
		tunnels[0]?.end(false);
		expect((await ask({ action: "clearProblems" })).agent).toBeNull();

		await ask(RELAY);
		tunnels[1]?.end(true);
		const opened = await ask({ action: "newTab" });
		expect(opened.agent).toBeNull();
		const first = opened.tabs[0]?.id;
		expect((await ask({ action: "selectTab", id: first })).agent).toBeNull();
	});

	it("says why when the host's relay cannot be reached, and when the tab has no tunnel", async () => {
		const failing = open();
		const { ask } = remoteWindow(failing.socket);
		failing.opening.reject(new Error("[relay_unavailable] This tab has no browser relay running"));
		await expect(ask(RELAY)).rejects.toThrow("no browser relay");
		expect((await ask({ action: "clearProblems" })).agent).toBeNull();

		const none = remoteWindow(null);
		await expect(none.ask(RELAY)).rejects.toThrow("not available for this tab");
		expect(none.dialed).not.toHaveBeenCalled();
	});

	it("re-applies native preview layout when settled window resize arrives so stale dimensions never clip the view", async () => {
		register();
		const { win, ask } = openWindow();
		// Layout arrives before the host window's settled content size has updated from 1000 -> 1400.
		await ask({
			action: "layout",
			bounds: { x: 700, y: 40, width: 600, height: 700 },
			visible: true,
		});
		const [view] = [...win.views];
		expect(view?.lastBounds).toEqual({ x: 700, y: 40, width: 300, height: 700 });

		// Once settled window bounds update and emit `resize`, `place()` immediately un-clips the view.
		win.contentSize = [1400, 800];
		win.emit("resize");
		expect(view?.lastBounds).toEqual({ x: 700, y: 40, width: 600, height: 700 });

		// Disposing removes the resize listener cleanly.
		await ask({ action: "dispose" });
		expect(win.listenerCount("resize")).toBe(0);
	});
});

describe("Preview Memory Saver in the host", () => {
	const BOUNDS = { x: 0, y: 0, width: 600, height: 400 };
	const HOUR = 60 * 60_000;
	const QUIET = { edited: false, frames: false, pictureInPicture: false, pdf: false, audible: false };

	/** The app's saver on a clock and timer the test moves. */
	function saverRig() {
		let wall = 0;
		let timer: { at: number; fn: () => void } | null = null;
		const saver = new PreviewMemorySaver(new AwakeClock(() => wall), {
			set: (fn, ms) => {
				timer = { at: wall + ms, fn };
				return timer;
			},
			clear: handle => {
				if (timer === handle) timer = null;
			},
		});
		setPreviewMemorySaver(saver);
		const advance = (ms: number) => {
			wall += ms;
			const due = timer;
			if (due && due.at <= wall) {
				timer = null;
				due.fn();
			}
		};
		return { saver, advance };
	}

	/** Memory Saver can read the page: its page tools answer `facts`, its own DevTools session its history. */
	function readable(
		contents: FakeContents,
		facts: Partial<typeof QUIET> = {},
		transitionType = "typed",
		webAudio: unknown = false,
	) {
		contents.executeJavaScriptInIsolatedWorld.mockImplementation(async (_world, [script]) =>
			script?.code.includes('__momo["memoryFacts"]') ? { ...QUIET, ...facts } : null,
		);
		Object.assign(contents, {
			isDevToolsOpened: () => false,
			cdp: vi.fn(async (method: string) =>
				method === "Page.getNavigationHistory"
					? { currentIndex: 0, entries: [{ url: contents.getURL(), transitionType }] }
					: method === "Runtime.evaluate"
						? { result: { value: webAudio } }
						: {},
			),
		});
	}

	/** A window whose first tab browsed `url` and then went behind a new tab. */
	async function hiddenPage(url = "https://a.test/") {
		register();
		const window = openWindow();
		await window.ask({ action: "layout", bounds: BOUNDS, visible: true });
		await window.ask({ action: "load", url });
		const [first] = window.pages();
		if (!first) throw new Error("no page");
		const opened = await window.ask({ action: "newTab" });
		const tab = opened.tabs[0]?.id;
		if (!tab) throw new Error("no tab");
		return { ...window, first, tab };
	}

	afterEach(() => setPreviewMemorySaver(null));

	it("frees a page hidden for 4 awake hours and loads it again with a note when it is shown", async () => {
		const { advance } = saverRig();
		const { ask, pages, first, tab } = await hiddenPage();
		readable(first);
		advance(4 * HOUR - 1);
		await Promise.resolve();
		expect(first.closed).toBe(false);
		advance(1);
		await vi.waitFor(() => expect(first.closed).toBe(true));
		// The tab stays in the strip with its address; nothing else changed.
		const kept = await ask({ action: "clearProblems" });
		expect(kept.tabs.map(entry => entry.id)).toContain(tab);
		expect(kept.tabs.find(entry => entry.id === tab)?.url).toBe("https://a.test/");
		const shown = await ask({ action: "selectTab", id: tab });
		expect(shown.activeTab).toBe(tab);
		expect(shown.notice).toEqual({ kind: "freed" });
		const remade = pages().find(contents => contents !== first && contents.loaded.includes("https://a.test/"));
		expect(remade).toBeDefined();
	});

	it("wakes a freed page that was shown when the panel opens again", async () => {
		const { advance } = saverRig();
		register();
		const { ask, pages } = openWindow();
		await ask({ action: "layout", bounds: BOUNDS, visible: true });
		await ask({ action: "load", url: "https://a.test/" });
		const [page] = pages();
		if (!page) throw new Error("no page");
		readable(page);
		await ask({ action: "layout", bounds: BOUNDS, visible: false });
		advance(4 * HOUR);
		await vi.waitFor(() => expect(page.closed).toBe(true));
		const shown = await ask({ action: "layout", bounds: BOUNDS, visible: true });
		expect(shown.notice).toEqual({ kind: "freed" });
		expect(pages().some(contents => contents !== page && contents.loaded.includes("https://a.test/"))).toBe(true);
	});

	it.each([
		["an edit", { edited: true }, "typed", false],
		["child frames", { frames: true }, "typed", false],
		["picture-in-picture", { pictureInPicture: true }, "typed", false],
		["a PDF", { pdf: true }, "typed", false],
		["sound", { audible: true }, "typed", false],
		["a form's result", {}, "form_submit", false],
		// Review row 24: a reloaded POST result reads `reload`; only its address would come back, as a GET.
		["a reloaded form's result", {}, "reload", false],
		// Review row 25: Web Audio playing, or a document that began before Momo's wrapper (cannot be told).
		["Web Audio playing", {}, "typed", true],
		["Web Audio it cannot tell", {}, "typed", null],
	])("keeps a hidden page with %s", async (_what, facts, transition, webAudio) => {
		const { advance } = saverRig();
		const { first } = await hiddenPage();
		readable(first, facts, transition, webAudio);
		advance(4 * HOUR);
		await new Promise(resolve => setTimeout(resolve, 10));
		expect(first.closed).toBe(false);
	});

	it("keeps a page its tools cannot read, one with DevTools or a debugger, and one with a new title", async () => {
		const unread = saverRig();
		const quiet = await hiddenPage();
		unread.advance(4 * HOUR);
		const devtools = saverRig();
		const inspected = await hiddenPage();
		readable(inspected.first);
		Object.assign(inspected.first, { isDevToolsOpened: () => true });
		devtools.advance(4 * HOUR);
		const debugged = saverRig();
		const attached = await hiddenPage();
		readable(attached.first);
		attached.first.debugger.attached = true;
		debugged.advance(4 * HOUR);
		const titled = saverRig();
		const active = await hiddenPage();
		readable(active.first);
		// The first title is no change; a later one while it is hidden is the page working in the background.
		for (const title of ["Inbox", "Inbox (1)"]) {
			Object.assign(active.first, { getTitle: () => title });
			active.first.emit("page-title-updated", {}, title);
		}
		titled.advance(4 * HOUR);
		await new Promise(resolve => setTimeout(resolve, 10));
		expect([quiet, inspected, attached, active].map(window => window.first.closed)).toEqual([
			false,
			false,
			false,
			false,
		]);
	});
});

describe("preview DevTools dock", () => {
	const layout = { action: "layout", bounds: { x: 0, y: 40, width: 800, height: 600 }, visible: true };

	it("docks DevTools on the shown page only, keeps them with it across tabs and closes them with it", async () => {
		register();
		const { ask, pages, docks, viewOf, win } = openWindow();
		await ask(layout);
		await ask({ action: "newTab" });
		const state = await ask({ action: "selectTab", id: (await ask({ action: "clearProblems" })).tabs[0]?.id });
		const [first, second] = pages();
		if (!first || !second) throw new Error("two pages expected");
		expect(state.devtools).toBe(false);
		const docked = await ask({ action: "devtools", open: true });
		expect(docked.devtools).toBe(true);
		// One frontend, for the shown page: the other page is never inspected.
		expect(docks()).toHaveLength(1);
		const [dock] = docks();
		if (!dock) throw new Error("no dock");
		expect(dock.inspect).toBe(first.id);
		expect(dock.webContents.session).toBe(first.session);
		// The page keeps the top of the panel, DevTools the bottom.
		const pageBox = viewOf(first)?.lastBounds;
		expect(pageBox).toMatchObject({ x: 0, y: 40, width: 800 });
		expect(dock.lastBounds).toMatchObject({ x: 0, width: 800 });
		expect((pageBox?.height ?? 0) + (dock.lastBounds?.height ?? 0)).toBe(600);
		expect(dock.lastBounds?.y).toBe(40 + (pageBox?.height ?? 0));
		expect(dock.visible).toBe(true);
		// Asking again on the same page opens no second frontend.
		await ask({ action: "devtools", open: true });
		expect(docks()).toHaveLength(1);
		// The other tab shows without DevTools; the first page's stay docked, out of sight.
		const other = await ask({ action: "selectTab", id: docked.tabs[1]?.id });
		expect(other.devtools).toBe(false);
		expect(dock.visible).toBe(false);
		expect(viewOf(second)?.lastBounds).toMatchObject({ y: 40, height: 600 });
		const back = await ask({ action: "selectTab", id: docked.tabs[0]?.id });
		expect(back.devtools).toBe(true);
		expect(dock.visible).toBe(true);
		// Closing the inspected tab closes its DevTools; no view or listener is left behind.
		await ask({ action: "closeTab", id: docked.tabs[0]?.id });
		expect(docks()).toHaveLength(0);
		expect(dock.webContents.closed).toBe(true);
		expect(win.views.has(dock)).toBe(false);
		expect(first.listenerCount("devtools-closed")).toBe(0);
	});

	it("closes on request and when the frontend ends by itself, never for another frontend's end", async () => {
		register();
		const { ask, pages, docks } = openWindow();
		await ask(layout);
		await ask({ action: "devtools", open: true });
		const [page] = pages();
		const [dock] = docks();
		if (!page || !dock) throw new Error("no dock");
		const closed = await ask({ action: "devtools", open: false });
		expect(closed.devtools).toBe(false);
		expect(dock.webContents.closed).toBe(true);
		expect(page.listenerCount("devtools-closed")).toBe(0);

		await ask({ action: "devtools", open: true });
		const [next] = docks();
		if (!next) throw new Error("no second dock");
		expect(next).not.toBe(dock);
		page.emit("devtools-closed", {}, { devtools: dock.webContents.id });
		expect(docks()).toEqual([next]);
		page.emit("devtools-closed", {}, { devtools: next.webContents.id });
		expect(docks()).toHaveLength(0);
		expect(next.webContents.closed).toBe(true);
		expect((await ask({ action: "clearProblems" })).devtools).toBe(false);

		// The shell could not open the frontend (its page ended at once): the dock goes too.
		await ask({ action: "devtools", open: true });
		const [refused] = docks();
		refused?.webContents.emit("destroyed");
		expect(docks()).toHaveLength(0);
		expect((await ask({ action: "clearProblems" })).devtools).toBe(false);
	});

	it("takes every page's DevTools with the panel and keeps a page that crashed out of sight", async () => {
		register();
		const { ask, pages, docks } = openWindow();
		await ask(layout);
		await ask({ action: "devtools", open: true });
		await ask({ action: "newTab" });
		await ask({ action: "devtools", open: true });
		expect(docks().map(dock => dock.inspect)).toEqual(pages().map(page => page.id));
		const [, shown] = pages();
		const shownDock = docks()[1];
		shown?.emit("render-process-gone", {}, { reason: "crashed" });
		expect(shownDock?.visible).toBe(false);
		const all = docks();
		const inspected = pages();
		await ask({ action: "dispose" });
		expect(all.every(dock => dock.webContents.closed)).toBe(true);
		expect(inspected.every(page => page.listenerCount("devtools-closed") === 0)).toBe(true);
	});

	it("leaves every site permission refused, DevTools' pages included", async () => {
		register();
		const { ask, win, docks } = openWindow();
		await ask(layout);
		await ask({ action: "devtools", open: true });
		for (const name of [`preview-${win.id}`, `preview-visual-${win.id}`]) {
			const partition = sessionOf(name);
			for (const permission of ["media", "geolocation", "notifications", "clipboard-read", "midi"]) {
				const answer = vi.fn();
				partition.requestHandler?.(null, permission, answer);
				expect(answer).toHaveBeenCalledWith(false);
				expect(partition.checkHandler?.(null, permission)).toBe(false);
			}
		}
		expect(docks()[0]?.webContents.session).toBe(sessionOf(`preview-${win.id}`));
	});

	it("refuses DevTools for a page that crashed", async () => {
		register();
		const { ask, pages, docks } = openWindow();
		await ask(layout);
		pages()[0]?.emit("render-process-gone", {}, { reason: "crashed" });
		await expect(ask({ action: "devtools", open: true })).rejects.toThrow("No page to inspect");
		expect(docks()).toHaveLength(0);
	});
});

describe("persistent Preview profiles", () => {
	const WORK = "0123456789abcdef0123456789abcdef";
	const HOME = "fedcba9876543210fedcba9876543210";
	const TOKEN = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
	const UNKNOWN = "cccccccccccccccccccccccccccccccc";
	const FOLDER = "C:\\ext";
	const profile = (id: string, name: string): PreviewProfile => ({
		id,
		name,
		created: 1,
		deleting: false,
		extensions: [],
	});

	/** The shell's side, recording what main asked of it. */
	function shell() {
		const calls: string[] = [];
		let profiles = [profile(WORK, "Work"), profile(HOME, "Home")];
		const host: PreviewProfileHost = {
			list: async () => ({ profiles }),
			create: async name => {
				calls.push(`create ${name}`);
				const made = profile("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", name);
				profiles = [...profiles, made];
				return { profile: made };
			},
			delete: async id => {
				calls.push(`delete ${id} after ${electron.closed.length} closes`);
				profiles = profiles.filter(kept => kept.id !== id);
				return { deleted: id };
			},
			stageExtension: async (owner, path) => {
				calls.push(`stage ${owner} ${path}`);
				return {
					review: { token: TOKEN, profile: owner, name: "Ext", version: "1.0", permissions: [], dangerous: [] },
				};
			},
			commitExtension: async (owner, token, consent) => {
				calls.push(`commit ${owner} ${token} ${consent}`);
				return { extension: { key: token, name: "Ext", version: "1.0", permissions: [], dangerous: [] } };
			},
			discardExtension: async (owner, token) => calls.push(`discard ${owner} ${token}`),
			revokeExtension: async (owner, key) => calls.push(`revoke ${owner} ${key}`),
		};
		return { host, calls };
	}

	function registerWith(host: PreviewProfileHost) {
		const visuals = {
			parse: parseVisualUrl,
			view: (id: string) => (id === WEB_VISUAL ? { version: 1 } : null),
			url: (id: string) => (id === WEB_VISUAL ? WEB_URL : null),
			forTab: () => [WEB_VISUAL],
			addToTab: async () => true,
		};
		registerPreviewHost(
			handlers => {
				electron.preview = handlers;
			},
			() => false,
			visuals as never,
			undefined,
			undefined,
			undefined,
			host,
		);
		const preview = electron.preview;
		if (!preview) throw new Error("preview host not registered");
		return preview;
	}

	/** A window's own renderer, as `callerFromCorePort` makes it. */
	const desktop = (win: FakeWindow) => ({ win, browserWindow: win, sender: win.webContents }) as never;

	it("keeps the ephemeral default and opens each profile's tab in that profile's own session", async () => {
		registerWith(shell().host);
		const { ask, pages, win } = openWindow();
		const first = await ask({ action: "clearProblems" });
		expect(first.profile).toBeNull();
		await ask({ action: "newTab", profile: WORK, url: "https://example.com/" });
		const state = await ask({ action: "newTab", profile: HOME });
		const [ephemeral, work, home] = pages();
		expect(ephemeral?.session).toBe(sessionOf(`preview-${win.id}`));
		expect(work?.session).toBe(sessionOf(`preview-profile-${WORK}`));
		expect(home?.session).toBe(sessionOf(`preview-profile-${HOME}`));
		// Three sessions, none shared: the window's in-memory one and each profile's own.
		expect(new Set([ephemeral?.session, work?.session, home?.session]).size).toBe(3);
		expect(state.profile).toEqual({ id: HOME, name: "Home" });
		expect(state.tabs.map(tab => tab.profile)).toEqual([undefined, "Work", "Home"]);
		// A plain new tab is still ephemeral.
		expect((await ask({ action: "newTab" })).profile).toBeNull();
		// A profile's session denies every permission, as the ephemeral ones do.
		const workSession = sessionOf(`preview-profile-${WORK}`);
		expect(workSession.checkHandler?.({}, "geolocation")).toBe(false);
		// A popup of a profile's page opens in the same profile (a sign-in window reaches the same cookies).
		work?.openHandler?.({ url: "https://accounts.example.com/" });
		expect(pages().at(-1)?.session).toBe(workSession);
		// An unknown profile is refused.
		await expect(ask({ action: "newTab", profile: UNKNOWN })).rejects.toThrow("Unknown Preview profile");
	});

	it("holds a profile tab to the tab limit and the open preview after the profile is looked up", async () => {
		registerWith(shell().host);
		const { ask, pages } = openWindow();
		await ask({ action: "clearProblems" });
		for (let opened = 1; opened < PREVIEW_TAB_LIMIT - 1; opened++) await ask({ action: "newTab" });
		// Both pass the limit before either lookup answers: only one may open.
		const raced = await Promise.allSettled([
			ask({ action: "newTab", profile: WORK }),
			ask({ action: "newTab", profile: HOME }),
		]);
		expect(raced.map(result => result.status).sort()).toEqual(["fulfilled", "rejected"]);
		expect(pages()).toHaveLength(PREVIEW_TAB_LIMIT);
		// The preview closed while the profile was looked up: no page is opened into it.
		const other = openWindow();
		await other.ask({ action: "clearProblems" });
		const late = other.ask({ action: "newTab", profile: WORK });
		await other.ask({ action: "dispose" });
		await expect(late).rejects.toThrow();
		expect(other.pages()).toHaveLength(0);
	});

	it("refuses paired devices and web pages: no profile, extension or profile tab for them", async () => {
		const { host, calls } = shell();
		const preview = registerWith(host);
		const win = new FakeWindow();
		const viewer = { win, browserWindow: null, sender: { id: 99, once: () => {} }, connId: "c1" } as never;
		const relayed = { win, browserWindow: win, sender: win.webContents, connId: "c1" } as never;
		const foreign = { win, browserWindow: win, sender: new FakeContents() } as never;
		for (const caller of [viewer, relayed, foreign]) {
			expect(previewProfileRefusal(caller)).toMatch("this computer's own Momo window");
			for (const request of [
				{ action: "list" },
				{ action: "create", name: "x" },
				{ action: "delete", id: WORK },
				{ action: "pickExtension", profile: WORK },
				{ action: "addExtension", profile: WORK, token: TOKEN, consent: true },
				{ action: "revokeExtension", profile: WORK, key: TOKEN },
			])
				await expect(preview.profiles(caller, request)).rejects.toThrow("this computer's own Momo window");
		}
		expect(calls).toEqual([]);
		expect(previewProfileRefusal(desktop(win))).toBeNull();
		// A paired viewer's tab never opens in a profile either.
		await expect(
			preview.command({ win: null, browserWindow: null, sender: { id: 98 }, connId: "c2" } as never, {
				action: "newTab",
				profile: WORK,
			}),
		).rejects.toThrow();
		// A malformed request never reaches the shell.
		for (const bad of [
			{ action: "delete", id: "../x" },
			{ action: "create", name: "" },
			{ action: "addExtension", profile: WORK, token: TOKEN },
			{ action: "list", extra: 1 },
		])
			await expect(preview.profiles(desktop(win), bad)).rejects.toThrow("Invalid Preview profiles request");
		expect(calls).toEqual([]);
	});

	it("deleting a profile closes its tabs in every window, DevTools first, before the shell removes it", async () => {
		const { host, calls } = shell();
		const preview = registerWith(host);
		const one = openWindow();
		const two = openWindow();
		await one.ask({ action: "layout", bounds: { x: 0, y: 0, width: 800, height: 600 }, visible: true });
		await one.ask({ action: "newTab", profile: WORK });
		await one.ask({ action: "devtools", open: true });
		await two.ask({ action: "newTab", profile: WORK });
		await two.ask({ action: "newTab", profile: HOME });
		const [dock] = one.docks();
		const work = one.pages()[1];
		if (!dock || !work) throw new Error("a docked profile page expected");
		// The profile's DevTools live in its own session, as its page does.
		expect(dock.webContents.session).toBe(sessionOf(`preview-profile-${WORK}`));
		const list = (await preview.profiles(desktop(one.win), { action: "delete", id: WORK })) as PreviewProfile[];
		expect(list.map(kept => kept.id)).toEqual([HOME]);
		// DevTools before their page; all three closed before the shell was asked.
		expect(electron.closed.indexOf(dock.webContents.id)).toBeLessThan(electron.closed.indexOf(work.id));
		expect(calls).toEqual([`delete ${WORK} after 3 closes`]);
		// The ephemeral tabs and the other profile's stay.
		const after = await one.ask({ action: "clearProblems" });
		expect(after.tabs.map(tab => tab.profile)).toEqual([undefined]);
		const other = await two.ask({ action: "clearProblems" });
		expect(other.tabs.map(tab => tab.profile)).toEqual([undefined, "Home"]);
		await expect(one.ask({ action: "newTab", profile: WORK })).rejects.toThrow("Unknown Preview profile");
	});

	it("closing a window with a profile page's DevTools docked closes the DevTools before the page", async () => {
		registerWith(shell().host);
		const { ask, docks, pages, win } = openWindow();
		await ask({ action: "layout", bounds: { x: 0, y: 0, width: 800, height: 600 }, visible: true });
		await ask({ action: "newTab", profile: WORK });
		await ask({ action: "devtools", open: true });
		const [dock] = docks();
		const work = pages()[1];
		if (!dock || !work) throw new Error("a docked profile page expected");
		win.emit("closed");
		expect(electron.closed.indexOf(dock.webContents.id)).toBeLessThan(electron.closed.indexOf(work.id));
		// The profile keeps what it stored: only the ephemeral sessions are cleared.
		expect(sessionOf(`preview-profile-${WORK}`).clears).toBe(0);
		expect(sessionOf(`preview-${win.id}`).clears).toBe(1);
	});

	it("asks for an extension's folder in the caller's own window and adds it only as the shell checked it", async () => {
		const { host, calls } = shell();
		const preview = registerWith(host);
		const win = new FakeWindow();
		expect(await preview.profiles(desktop(win), { action: "pickExtension", profile: WORK })).toBeNull();
		let asked: unknown = null;
		electron.openDialog = async owner => {
			asked = owner;
			return { canceled: false, filePaths: [FOLDER] };
		};
		const review = await preview.profiles(desktop(win), { action: "pickExtension", profile: WORK });
		expect(asked).toBe(win);
		expect(review).toMatchObject({ token: TOKEN, profile: WORK });
		await preview.profiles(desktop(win), { action: "addExtension", profile: WORK, token: TOKEN, consent: false });
		await preview.profiles(desktop(win), { action: "revokeExtension", profile: WORK, key: TOKEN });
		expect(calls).toEqual([`stage ${WORK} ${FOLDER}`, `commit ${WORK} ${TOKEN} false`, `revoke ${WORK} ${TOKEN}`]);
		await expect(preview.profiles(desktop(win), { action: "pickExtension", profile: UNKNOWN })).rejects.toThrow(
			"Unknown Preview profile",
		);
	});

	it("never shows a visual in a profile's page", async () => {
		registerWith(shell().host);
		const { ask, pages, win } = openWindow();
		const state = await ask({ action: "newTab", profile: WORK });
		await ask({ action: "closeTab", id: state.tabs[0]?.id });
		const [only] = pages();
		expect(only?.session).toBe(sessionOf(`preview-profile-${WORK}`));
		await ask({ action: "showVisual", tabId: "tab", visualId: WEB_VISUAL });
		const web = pages().find(page => page.loaded.includes(WEB_URL));
		expect(web?.session).toBe(sessionOf(`preview-${win.id}`));
		expect(only?.loaded).not.toContain(WEB_URL);
	});
});
