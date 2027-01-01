import type { PreviewProfileRef, PreviewProfilesRequest, PreviewProfilesResults } from "./preview-profiles";

export const PREVIEW_COMMAND = "preview:command";
/**
 * The shell's answer when this computer has no browser Preview can run (`BROWSER_MISSING` in
 * native/momo/crates/tauri-shell/src/runtime_inputs.rs, whose test pins this spelling): Momo ships no browser of its
 * own and runs the installed Chrome, Edge or Chromium (Brave only when `MOMO_PREVIEW_BROWSER` names it).
 */
export const PREVIEW_BROWSER_MISSING =
	"Preview needs Google Chrome, Microsoft Edge or Chromium installed on this computer";
/** Where the missing-browser notice sends a person for one. */
export const PREVIEW_BROWSER_DOWNLOAD = "https://www.google.com/chrome/";
export const PREVIEW_SAVE_PDF = "preview:save-pdf";
export const PREVIEW_STATE = "preview:state";
/** Renderer → main: one page interaction on the shown preview page (element picker, pins, tweaks). */
export const PREVIEW_PAGE = "preview:page";
/** Renderer → main: every visual the agent showed, newest first (C141 "All visuals"). */
export const PREVIEW_VISUALS = "preview:visuals";
/** Main → renderer: the agent showed (or updated) a visual for a tab (`PreviewVisualEvent`). */
export const PREVIEW_VISUAL = "preview:visual";
/** Renderer → main: the Preview's browsing history on this computer (served by the core, `browsing.rs` `ipc_history`). */
export const PREVIEW_HISTORY = "preview:history";
/** Renderer → main: show a file of a tab's folder (an .html or .svg page) in the Preview as a visual of that tab. */
export const PREVIEW_OPEN_FILE = "preview:open-file";
/** The local address that shows a paired host tab's dev server (remotebytes/ports.rs). */
export const PREVIEW_HOST_PORT = "preview:host-port";
/** Renderer → main: this computer's running iOS Simulators and Android devices, their screens and input (core `emulator.*`). */
export const PREVIEW_DEVICE = "preview:device";
/** Opt-in persistent Preview profiles and their extensions (`preview-profiles.ts`): this computer's own window only. */
export const PREVIEW_PROFILES = "preview:profiles";
/** Native app window to the local shell only. The password travels once, on save. */
export const PREVIEW_VAULT = "preview:vault";
export interface PreviewVaultEntry {
	route?: { mode: "iframe" | "sso"; start: string };
	id: string;
	url: string;
	account: string;
	field: string;
}
export type PreviewVaultRequest =
	| { action: "vaultList" }
	| ({ action: "vaultSave"; secret: string } & Omit<PreviewVaultEntry, "id">)
	| { action: "vaultRemove"; id: string };
/**
 * Web viewers only (a paired phone or tablet): its page is an offscreen page on this computer streamed as JPEG
 * frames over the socket (the shell's stream, tauri-shell/src/preview/stream.rs). `POLL` acknowledges the last frame and holds until the
 * next one (the pacer sends none before the ack); the rest carry the viewer's input, a JS dialog's answer, the
 * page's selected text and its PDF. An Electron window never calls them.
 */
export const PREVIEW_STREAM_POLL = "preview:stream-poll";
export const PREVIEW_STREAM_INPUT = "preview:stream-input";
export const PREVIEW_STREAM_DIALOG = "preview:stream-dialog";
export const PREVIEW_STREAM_COPY = "preview:stream-copy";
export const PREVIEW_STREAM_PDF = "preview:stream-pdf";

export interface PreviewBounds {
	x: number;
	y: number;
	width: number;
	height: number;
}
/** The chat sharing the page through Preview's agent link. */
export interface PreviewAgentState {
	/** Tab whose agent was let in. */
	tabId: string;
	/** The agent holds the page's debugger right now (between its browser calls it may not). */
	attached: boolean;
	/** Last CDP method the agent sent, e.g. `Page.navigate`; "" before the first. */
	lastAction: string;
	/**
	 * The paired link under a host tab's agent dropped and main is dialing the relay again (host.ts `redialAgent`): the
	 * page stays the agent's, and the panel says it is reconnecting instead of dropping the agent.
	 */
	reconnecting?: boolean;
}
/** A console error or warning the page logged (C144), newest last. */
export interface PreviewProblem {
	level: "error" | "warning";
	message: string;
	/** Script URL and line, "" when the page gave none. */
	source: string;
	line: number;
}
/** Something the page asked for that the preview does not do itself. */
export type PreviewNotice =
	/** A download the isolated preview refused; the system browser can fetch it. */
	| { kind: "download"; url: string; filename: string }
	/**
	 * A visual's page tried to leave for `url` (a link, `location`, a popup) right after the user's own click or
	 * key on it. Visuals never leave by themselves; the user may open the full address in a new web tab.
	 */
	| { kind: "link"; url: string }
	/** The page has stopped responding to input. */
	| { kind: "unresponsive" }
	/** The page's main-frame load has not committed for `PREVIEW_LOAD_STALL_MS`; it goes once it commits, fails or stops. */
	| { kind: "slow" }
	/**
	 * The judge model (main/preview/preview-check.ts, only while a native judge answers) looked at the page an agent
	 * visual just loaded and saw an error message or nothing. A quiet line; the page shows as usual.
	 */
	| { kind: "check"; problem: "error" | "blank" }
	/** Memory Saver freed this tab's page while it was hidden (main/preview/memory-saver.ts); shown again, it loaded again. */
	| { kind: "freed" };
/** A main-frame load that has not committed after this long gets the `slow` notice (Orca's stall watchdog: 5 s). */
export const PREVIEW_LOAD_STALL_MS = 5000;
/** Responsive frame sizes (CSS px); `fill` uses the whole panel. */
export const PREVIEW_VIEWPORTS = {
	fill: null,
	phone: { width: 390, height: 844 },
	tablet: { width: 768, height: 1024 },
	laptop: { width: 1366, height: 768 },
} as const;
export type PreviewViewport = keyof typeof PREVIEW_VIEWPORTS;
export const PREVIEW_ZOOM_MIN = 0.5;
export const PREVIEW_ZOOM_MAX = 2;
/** Clamp to the zoom range on 10 % steps, so repeated steps never drift. */
export function clampPreviewZoom(value: number): number {
	if (!Number.isFinite(value)) return 1;
	return Math.round(Math.min(PREVIEW_ZOOM_MAX, Math.max(PREVIEW_ZOOM_MIN, value)) * 10) / 10;
}
/** One page of the preview's tab strip (C119). */
export interface PreviewTab {
	id: string;
	title: string;
	url: string;
	loading: boolean;
	/** The agent's visual this tab shows (`gui_visualize`), if any. */
	visual?: string;
	/** The persistent profile the tab lives in (its name); absent for the ephemeral default. */
	profile?: string;
}
/** Tabs one window's preview may hold; a page's popups beyond it are dropped. */
export const PREVIEW_TAB_LIMIT = 10;
/** The shown tab's page, plus the strip (`tabs`, `activeTab`; empty before the first page exists). */
export interface PreviewState {
	/** Returned only by agentPrepare. A takeover invalidates this single-use permit. */
	agentPermit?: number;
	url: string;
	title: string;
	loading: boolean;
	canGoBack: boolean;
	canGoForward: boolean;
	error: string | null;
	/**
	 * The page's dev server refused or dropped the load and main tries it again until it answers (Orca's load-failure
	 * auto-retry): the failure shows meanwhile, saying so.
	 */
	retrying: boolean;
	/** The `prefers-color-scheme` the page is shown with: the system's, or forced light or dark (Orca's page display). */
	colorScheme: PreviewColorScheme;
	/** The link under the pointer, shown in a status line at the panel's foot (Orca's link status bubble); "" for none. */
	hoverUrl: string;
	/** The page's renderer died; a reload restores it. */
	crashed: boolean;
	agent: PreviewAgentState | null;
	/**
	 * A server asks the person to sign in to load the page (HTTP basic or digest auth, Orca's HTTP auth prompt): the
	 * panel asks, `authAnswer` gives the name and password once, and nothing keeps them.
	 */
	auth: PreviewAuthPrompt | null;
	/** The user's zoom (1 = 100 %), on top of the scale a viewport frame needs to fit. */
	zoom: number;
	viewport: PreviewViewport;
	/** Console errors and warnings since the last full navigation (at most `PREVIEW_PROBLEM_LIMIT`). */
	problems: PreviewProblem[];
	notice: PreviewNotice | null;
	/** The visual this page shows, with its versions (C135/C141). */
	visual: PreviewVisualView | null;
	/**
	 * `visual`: the page lives in the window's visual session (only `omp-visual:` documents, no network, never the
	 * agent's browser); `web`: every other page.
	 */
	session: "web" | "visual";
	/**
	 * Chromium's own DevTools for this page are docked under it (desktop only): they inspect this page alone, stay
	 * with it while other tabs show, and close with it (`PreviewRequest` `devtools`).
	 */
	devtools: boolean;
	/**
	 * The opt-in persistent profile the page lives in (its own browser keeps its sign-ins); null for the ephemeral
	 * default, which keeps nothing past its window.
	 */
	profile: PreviewProfileRef | null;
	tabs: PreviewTab[];
	activeTab: string;
}
/** What one tab's page reports; the strip fields come from the window. */
export type PreviewPageState = Omit<PreviewState, "tabs" | "activeTab">;
export const PREVIEW_PROBLEM_LIMIT = 50;
/** The count a panel shows for `count` kept problems: at the cap older ones were dropped, so it reads "50+". */
export function previewProblemCount(count: number): string {
	return count >= PREVIEW_PROBLEM_LIMIT ? `${count}+` : String(count);
}
export const EMPTY_PREVIEW_PAGE: PreviewPageState = {
	url: "",
	title: "",
	loading: false,
	canGoBack: false,
	canGoForward: false,
	error: null,
	retrying: false,
	colorScheme: "system",
	hoverUrl: "",
	crashed: false,
	agent: null,
	auth: null,
	zoom: 1,
	viewport: "fill",
	problems: [],
	notice: null,
	visual: null,
	session: "web",
	devtools: false,
	profile: null,
};
export const EMPTY_PREVIEW: PreviewState = { ...EMPTY_PREVIEW_PAGE, tabs: [], activeTab: "" };
export type PreviewColorScheme = "system" | "light" | "dark";
/** One server sign-in the page waits on. */
export interface PreviewAuthPrompt {
	id: number;
	/** The asking server, as `https://host:port`. */
	origin: string;
	/** What the server calls the protected area; "" when it named none. */
	realm: string;
}
type PreviewAgentTarget = { tabId: string; pageId: string; reconnect?: true };
export type PreviewRequest =
	/** `dpr`: a web viewer's device pixel ratio (its frames are capped at 2); an Electron window never sends it. */
	| { action: "layout"; bounds: PreviewBounds; visible: boolean; dpr?: number }
	| { action: "load"; url: string }
	/** Reserve the selected page ("" requests a first blank page) without granting control. */
	| ({ action: "agentPrepare" } & PreviewAgentTarget)
	/** Share only the prepared page. Native agents need no stock socket. */
	| ({ action: "agentStart"; permit: number } & PreviewAgentTarget &
			({ native: true } | { url: string; token: string }))
	/** Take the page back: the agent's connection closes and its debugger detaches. */
	| { action: "agentStop" }
	| { action: "zoom"; zoom: number }
	/** Apply a step to the host's current zoom, not the renderer's last received snapshot. */
	| { action: "zoomIn" | "zoomOut" }
	| { action: "viewport"; viewport: PreviewViewport }
	/**
	 * Open a tab (an empty one without `url`) and show it; with `profile`, in that persistent profile (this computer's own
	 * window only) instead of the ephemeral default.
	 */
	| { action: "newTab"; url?: string; profile?: string }
	/** Show or close one tab; closing the last one leaves a fresh empty tab. Either releases an agent on another page. */
	| { action: "selectTab" | "closeTab"; id: string }
	| { action: "clearProblems" | "dismissNotice" }
	/** Show `visualId` (one of `tabId`'s visuals) in its tab, opening one when none shows it; `version` default latest. */
	| { action: "showVisual"; tabId: string; visualId: string; version?: number }
	/** After a tab switch: open `tabId`'s visuals as tabs, showing the first when `show`. */
	| { action: "restoreVisuals"; tabId: string; show: boolean }
	/** Add a visual from "All visuals" to `tabId` and show it. */
	| { action: "openVisual"; tabId: string; visualId: string }
	| { action: "back" | "forward" | "reload" | "stop" | "dispose" }
	/** Reload past the cache (Orca's hard reload). */
	| { action: "hardReload" }
	| { action: "colorScheme"; scheme: PreviewColorScheme }
	/** Dock or close the shown page's DevTools; a paired web page has none. */
	| { action: "devtools"; open: boolean }
	/** The person's answer to `auth`: a name and password used once, or nothing to cancel (the page shows the 401). */
	| { action: "authAnswer"; id: number; username?: string; password?: string };
export interface PreviewApi {
	command(request: PreviewRequest): Promise<PreviewState>;
	/** Ask where to save, then print the page to that PDF: the saved path, or `null` when the user cancelled. */
	savePdf(): Promise<string | null>;
	onState(callback: (state: PreviewState) => void): () => void;
	/** One interaction with the shown page (element picker, region, pins, CSS variables). */
	page<R extends PreviewPageRequest>(request: R): Promise<PreviewPageResults[R["action"]]>;
	/** "All visuals" (C141), newest first. */
	visuals(): Promise<PreviewVisualRecord[]>;
	/** This computer's browsing history: address suggestions, recent sites, removing one, clearing all. */
	history<R extends PreviewHistoryRequest>(request: R): Promise<PreviewHistoryResults[R["action"]]>;
	/**
	 * Show `path` (a page or picture inside `tabId`'s folder on this computer) in that tab's Preview, through the same
	 * confined, network-less visual session the agent's `gui_visualize` uses (Orca's workspace document preview).
	 */
	openFile(tabId: string, path: string): Promise<void>;
	/**
	 * The address on this computer that shows `port` of `tabId`, a tab that runs on a paired host: a stand-in here for
	 * the host's loopback, which the host connects only to a port the tab's own processes listen on.
	 */
	hostPort(tabId: string, port: number): Promise<string>;
	/** This computer's running mobile devices (Orca's emulator pane): list, a screen stream, Android taps and keys, Simulator text. */
	device<R extends PreviewDeviceRequest>(request: R): Promise<PreviewDeviceResults[R["action"]]>;
	/** Opt-in persistent profiles and their extensions; this computer's own window only (`preview-profiles.ts`). */
	profiles<R extends PreviewProfilesRequest>(request: R): Promise<PreviewProfilesResults[R["action"]]>;
	/** Present only on the desktop. All three actions return management metadata alone. */
	vault?(request: PreviewVaultRequest): Promise<PreviewVaultEntry[]>;
	/** The agent showed or updated a visual for a tab. */
	onVisual(callback: (event: PreviewVisualEvent) => void): () => void;
	/** A web viewer's streamed page (see `PREVIEW_STREAM_POLL`); a desktop window's calls are refused. */
	stream: PreviewStreamApi;
}

/** One address the Preview committed on this computer (Orca's browser history; no cookies, no page content). */
export interface PreviewHistoryEntry {
	url: string;
	title: string;
	/** The last visit, epoch ms. */
	at: number;
	visits: number;
}
export type PreviewHistoryRequest =
	/** Suggestions for `query` (the newest with none), at most `limit` (default 8). */
	{ action: "list"; query: string; limit?: number } | { action: "remove"; url: string } | { action: "clear" };
export interface PreviewHistoryResults {
	list: PreviewHistoryEntry[];
	remove: null;
	clear: null;
}

/** A running iOS Simulator or Android device on this computer. */
export interface PreviewDevice {
	platform: "ios" | "android";
	id: string;
	name: string;
}
/** Android's hardware keys (`back`, `home`, `apps`) and the editing keys a text field takes (both platforms). */
export type PreviewDeviceKey =
	"back" | "home" | "apps" | "backspace" | "delete" | "enter" | "tab" | "escape" | "left" | "right" | "up" | "down";
export type PreviewDeviceRequest =
	| { action: "list" }
	| { action: "screen"; platform: PreviewDevice["platform"]; id: string }
	/** Android only: a tap at the screen's pixel. */
	| { action: "tap"; id: string; x: number; y: number }
	/** A key; `platform` is Android when left out. */
	| { action: "key"; platform?: PreviewDevice["platform"]; id: string; key: PreviewDeviceKey }
	/** iOS only: text typed into the Simulator (at most 4000 characters; newline is Return). */
	| { action: "text"; platform: "ios"; id: string; text: string }
	/**
	 * The screen as a stream for this page's `view` (a panel): one started for the same view ends the one before.
	 * `prefer: "frames"` asks for pictures even where scrcpy's video could run.
	 */
	| {
			action: "streamStart";
			platform: PreviewDevice["platform"];
			id: string;
			view: string;
			prefer?: "video" | "frames";
	  }
	/** What is newer than `after` (the last answer's `seq`), waiting up to 10 s for it. */
	| { action: "streamNext"; stream: number; after: number }
	| { action: "streamStop"; stream: number };
export interface PreviewDeviceStreamStarted {
	stream: number;
	/** `video`: scrcpy's H.264 packets; `frames`: one PNG after each one fetched. */
	mode: "video" | "frames";
	/** Why a video stream became pictures (`scrcpy_missing`, or scrcpy's own failure). */
	fallback?: { code: string; message: string };
	/** Video: the display's pixels in its natural orientation (`wm size`), for mapping a tap. */
	display?: { width: number; height: number };
}
/** One H.264 access unit (Annex B, base64); a key frame after a new config carries its `codec` (`avc1.…`). */
export interface PreviewDeviceVideoPacket {
	key: boolean;
	pts: number;
	codec?: string;
	data: string;
}
export interface PreviewDeviceStreamUpdate {
	seq: number;
	frame?: { png: string; width: number; height: number; orientation: "portrait" | "landscape" };
	packets?: PreviewDeviceVideoPacket[];
	/** Packets were dropped: the decoder starts again at the next key frame. */
	reset?: boolean;
	/** The last picture failed; the stream goes on trying. */
	error?: string;
	/** The stream is over (stopped, the device went away, scrcpy ended). */
	ended?: { code: string; message: string };
}
export interface PreviewDeviceResults {
	list: PreviewDevice[];
	/** PNG, base64. */
	screen: string;
	tap: null;
	key: null;
	text: null;
	streamStart: PreviewDeviceStreamStarted;
	streamNext: PreviewDeviceStreamUpdate;
	streamStop: null;
}

/** One JPEG frame of the viewer's offscreen page. */
export interface PreviewStreamFrame {
	/** Counts up from 1 for this page stream; the next poll's `ack` names it. */
	seq: number;
	/** The tab (`PreviewTab.id`) the frame shows: a frame of another tab is stale after a switch. */
	tab: string;
	/** The image's pixels. */
	width: number;
	height: number;
	/** Where the frame sits in the viewer's surface, in CSS px (a phone-sized frame is centred in a wide panel). */
	rect: PreviewBounds;
	/** JPEG, base64. */
	jpeg: string;
}

/** A JS dialog the page opened and is blocked on until `PREVIEW_STREAM_DIALOG` answers it. */
export interface PreviewStreamDialog {
	id: number;
	kind: "alert" | "confirm" | "prompt";
	message: string;
	/** A prompt's default text. */
	initial: string | null;
}

export interface PreviewStreamPollRequest {
	/** The last frame this viewer decoded; no frame follows before it. null after a reconnect or on the first poll. */
	ack: number | null;
	/** Longest hold in ms, default and cap 20 000: a still page answers `frame: null` and the viewer polls again. */
	wait?: number;
}

export interface PreviewStreamPoll {
	frame: PreviewStreamFrame | null;
	/** Dialogs opened since the last poll, oldest first. */
	dialogs: PreviewStreamDialog[];
}

/**
 * One phone gesture or key, already read by the viewer. `x`/`y` are fractions (0–1) of the frame, so no scale
 * crosses the wire; `dx`/`dy` are CSS px with the DOM's wheel sign (positive scrolls the content up).
 */
export type PreviewStreamInput =
	| { t: "tap"; x: number; y: number; count?: 1 | 2 | 3 }
	/** A long press without movement: the page's context menu. */
	| { t: "context"; x: number; y: number }
	/** A press, drag and release with the left button (text selection, sliders, drag and drop). */
	| { t: "drag"; phase: "start" | "move" | "end"; x: number; y: number }
	| { t: "hover"; x: number; y: number }
	| { t: "wheel"; x: number; y: number; dx: number; dy: number }
	/** A pinch's size change since the last event: the page's zoom is multiplied by it. */
	| { t: "pinch"; scale: number }
	/** A key press (down, char, up): a special key, a shortcut, or a hardware keyboard's key. */
	| { t: "key"; key: string; mods?: Array<"shift" | "control" | "alt" | "meta"> }
	/** Text the viewer committed (soft keyboard, IME composition result, paste): inserted at the caret. */
	| { t: "text"; text: string };

export interface PreviewStreamApi {
	poll(request: PreviewStreamPollRequest): Promise<PreviewStreamPoll>;
	/** Fire and forget; order is kept. */
	input(events: PreviewStreamInput[]): void;
	answerDialog(id: number, answer: { accept: boolean; text?: string }): Promise<void>;
	/** The page's selected text (for the viewer's own clipboard). */
	selectedText(): Promise<string>;
	/** The page printed to PDF as base64, for the viewer to keep. */
	pdf(): Promise<{ name: string; base64: string }>;
}

export interface PreviewVisualVersion {
	version: number;
	/** Epoch ms. */
	createdAt: number;
}
/** A visual as one page shows it. */
export interface PreviewVisualView {
	id: string;
	label: string;
	/** The version this page shows. */
	version: number;
	/** Oldest first; a web address visual has none (it always shows the live page). */
	versions: PreviewVisualVersion[];
}
/** "All visuals" (C141): every visual the agent showed on this computer, kept across launches. */
export interface PreviewVisualRecord {
	id: string;
	label: string;
	kind: "file" | "inline" | "url";
	/** The file path or web address it shows ("" for inline content). */
	target: string;
	cwd: string;
	createdAt: number;
	updatedAt: number;
	versions: number;
}
export interface PreviewVisualEvent {
	tabId: string;
	visualId: string;
}
/** An element on the shown page, as the picker reports it. */
export interface PreviewElement {
	selector: string;
	tag: string;
	/** The element's text, collapsed and cut to 120 characters. */
	text: string;
}
export interface PreviewCssVariable {
	name: string;
	value: string;
}
export type PreviewPageRequest =
	/** Wait for the user to click an element (Escape cancels → null). */
	| { action: "pick" }
	/** Drag a rectangle; its screenshot (PNG base64) and the elements under it (Escape cancels → null). */
	| { action: "region" }
	| { action: "cancel" }
	| { action: "parent"; selector: string }
	/** Numbered markers over these elements (an empty list removes them). */
	| { action: "pins"; pins: Array<{ n: number; selector: string }> }
	| { action: "highlight"; selector: string }
	/** The page's CSS custom properties on :root. */
	| { action: "tweaks" }
	| { action: "setVariable"; name: string; value: string }
	| { action: "clearVariables" }
	/**
	 * Find `query` in the page (Orca's find bar): `step` 1 the next match, -1 the previous, 0 the first from the top
	 * (a new query). Matches select and scroll into view; case is ignored.
	 */
	| { action: "find"; query: string; step: -1 | 0 | 1 }
	/** End the find: the page's selection is cleared. */
	| { action: "findStop" };
/** Where a find stands: the match shown (1-based, 0 for none) of how many. */
export interface PreviewFindResult {
	active: number;
	total: number;
}
export interface PreviewPageResults {
	pick: PreviewElement | null;
	region: { image: string; elements: PreviewElement[] } | null;
	cancel: null;
	parent: PreviewElement | null;
	pins: null;
	highlight: null;
	tweaks: PreviewCssVariable[];
	setVariable: null;
	clearVariables: null;
	find: PreviewFindResult | null;
	findStop: null;
}
export function previewUrl(value: string): string | null {
	try {
		const url = new URL(value);
		return (url.protocol === "http:" || url.protocol === "https:") && !url.username && !url.password
			? url.href
			: null;
	} catch {
		return null;
	}
}
/**
 * Schemes the address field never opens nor searches for: script, local file, inline document and browser-internal
 * addresses (`javascript:alert(1)`, `file:///etc/passwd`, `data:text/html,…`). `javascript:`/`vbscript:` count with
 * anything after the colon; the others only with no space after it, so words like "data: why" still search.
 */
const REFUSED_SCHEMES =
	/^(?:(?:java|vb)script:|(?:data|file|blob|filesystem|about|chrome|chrome-extension|chrome-untrusted|devtools|view-source|brave|edge|omp-visual|intent|content|jar|ws|wss|ftp):(?!\s))/i;
/**
 * Address-bar text → URL: a scheme passes through `previewUrl`, a host (`localhost:3000`, `example.com/a`, an IPv4)
 * gets http:// on loopback and https:// elsewhere, a refused scheme (`REFUSED_SCHEMES`) is null, and anything else
 * goes to `search` (the Preview's search engine, `preview-search.ts`); without `search` plain words are null too.
 */
export function previewAddress(input: string, search?: (query: string) => string): string | null {
	const text = input.trim();
	if (!text) return null;
	// The URL parser drops tabs and newlines anywhere and controls in front before it reads a scheme; so does this.
	if (REFUSED_SCHEMES.test(text.replace(/[\t\n\r]/g, "").replace(/^[\u0000-\u0020]+/, ""))) return null;
	if (/^[a-z][a-z\d+.-]*:\/\//i.test(text)) return previewUrl(text);
	const host = /^(localhost|\d{1,3}(\.\d{1,3}){3}|\[::1\]|[\w-]+(\.[\w-]+)*\.[a-z]{2,})(:\d+)?([/?#]\S*)?$/i.exec(
		text,
	);
	if (host) return previewUrl(`${loopbackHost(host[1]) ? "http" : "https"}://${text}`);
	return search ? search(text) : null;
}
/**
 * A host name this computer reaches on itself: `localhost` and any `*.localhost` (Chromium resolves those to
 * loopback, RFC 6761), 127.0.0.0/8, `::1`, and the wildcard binds a server may print (`0.0.0.0`, `::`).
 */
function loopbackHost(hostname: string): boolean {
	const host = hostname
		.toLowerCase()
		.replace(/^\[|\]$/g, "")
		.replace(/\.$/, "");
	return (
		host === "localhost" ||
		host.endsWith(".localhost") ||
		/^127(\.\d{1,3}){3}$/.test(host) ||
		host === "::1" ||
		host === "0.0.0.0" ||
		host === "::"
	);
}
export function isLoopbackUrl(value: string): boolean {
	try {
		return loopbackHost(new URL(value).hostname);
	} catch {
		return false;
	}
}
/**
 * The host a worktree's dev server opens under in the Preview (Orca's localhost worktree labels,
 * `shared/workspace/ports/localhost-worktree-labels.ts:67-88`, MIT): `<worktree>.localhost`, which Chromium sends to
 * loopback, so each worktree's pages keep their own cookies and storage. Only a linked worktree gets one; the main
 * checkout stays on `localhost`. Lowercase letters, digits and `-`, at most 48 characters.
 */
export function worktreeLocalhost(worktreeFolder: string): string {
	const name = worktreeFolder.split(/[\\/]/).findLast(part => part.trim()) ?? worktreeFolder;
	const slug = name
		.trim()
		.toLowerCase()
		.replace(/['"]/g, "")
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-+|-+$/g, "")
		.slice(0, 48)
		.replace(/-+$/g, "");
	return `${slug || "worktree"}.localhost`;
}
/** The address a port a session's process listens on opens at: `http://localhost:<port>/`, or its worktree's host. */
export function portAddress(port: number, worktreeFolder?: string | null): string {
	return `http://${worktreeFolder ? worktreeLocalhost(worktreeFolder) : "localhost"}:${port}/`;
}
export function reducePreviewState(state: PreviewState, patch: Partial<PreviewState>): PreviewState {
	return { ...state, ...patch };
}
