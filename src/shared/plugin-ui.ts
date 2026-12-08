/**
 * Plugin UI contributions: the side-panel views and file editors a plugin declares in its manifest's `gui` key, as
 * the core checks them and keeps the person's consent (`native/momo/crates/core/src/ext/plugin_ui.rs`). Main answers
 * the commands (`src/main/local/plugin-ui.ts`); the renderer mounts only `approved` ones (`stores/plugin-ui.ts`,
 * `components/plugins/`).
 *
 * A panel's surface is an A2UI v1.0 message list drawn by the catalog-only A2UI views, inert; an editor's surface is
 * an HTML page run in a script-only sandboxed frame ({@link PLUGIN_FRAME_URL}) under {@link PLUGIN_FRAME_CSP}, which
 * talks to the host only through the bounded {@link PluginFrameMessage} protocol.
 */

export type PluginUiKind = "panel" | "editor";
/** `held`: approved before, and an update asks for more (`growth`); it stays unmounted until approved again. */
export type PluginUiState = "approved" | "pending" | "held" | "declined" | "invalid";
/** What an editor may ask for beyond reading the open file's text: `edit` hands edited text to the host's Save. */
export type PluginUiPermission = "edit";

export interface PluginUiGrowth {
	patterns: string[];
	permissions: string[];
	/** A pattern now matches every file. */
	wildcard: boolean;
	/** The contribution changed kind (a panel turned editor or back). */
	kind: boolean;
}

export interface PluginUiContribution {
	/** The plugin's package name. */
	plugin: string;
	version: string;
	id: string;
	/** `null` only for an invalid `gui` key as a whole. */
	kind: PluginUiKind | null;
	title: string;
	/** An editor's file-name globs (lowercase). */
	patterns: string[];
	permissions: string[];
	/** A pattern matches every file: approval needs its own acknowledgement. */
	wildcard: boolean;
	state: PluginUiState;
	growth?: PluginUiGrowth;
	/** Why an `invalid` contribution is refused. */
	problem?: string;
}

export interface PluginUiListing {
	contributions: PluginUiContribution[];
}

export interface PluginUiSurface {
	plugin: string;
	id: string;
	kind: PluginUiKind;
	title: string;
	permissions: string[];
	content: string;
}

export type PluginUiDecision = "approve" | "decline";

/** Where one contribution lives: its plugin and id. */
export interface PluginUiRef {
	plugin: string;
	id: string;
}

export function pluginUiKey(ref: PluginUiRef): string {
	return `${ref.plugin}\u0000${ref.id}`;
}

/** Whether the file name `name` matches the glob `pattern` (`*`, `?`; case-insensitive, the whole name). */
export function matchesPluginPattern(name: string, pattern: string): boolean {
	const text = name.toLowerCase();
	const glob = pattern.toLowerCase();
	// Iterative wildcard match: no regular expression is built from a plugin's string.
	let t = 0;
	let g = 0;
	let star = -1;
	let mark = 0;
	while (t < text.length) {
		if (g < glob.length && (glob[g] === "?" || glob[g] === text[t])) {
			t++;
			g++;
		} else if (g < glob.length && glob[g] === "*") {
			star = g++;
			mark = t;
		} else if (star >= 0) {
			g = star + 1;
			t = ++mark;
		} else return false;
	}
	while (g < glob.length && glob[g] === "*") g++;
	return g === glob.length;
}

function baseName(path: string): string {
	return path.slice(Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1);
}

/**
 * The approved editor that opens `path`: one naming the file's type beats one whose pattern matches every file, and
 * among equals the first by plugin and id, so every window picks the same one.
 */
export function pluginEditorFor(
	path: string,
	contributions: readonly PluginUiContribution[],
): PluginUiContribution | undefined {
	const name = baseName(path);
	if (!name) return undefined;
	const candidates = contributions
		.filter(c => c.kind === "editor" && c.state === "approved")
		.filter(c => c.patterns.some(pattern => matchesPluginPattern(name, pattern)))
		.sort(
			(a, b) =>
				Number(a.wildcard) - Number(b.wildcard) ||
				a.plugin.localeCompare(b.plugin, "en") ||
				a.id.localeCompare(b.id, "en"),
		);
	return candidates[0];
}

/** The approved panels, in plugin and id order. */
export function pluginPanels(contributions: readonly PluginUiContribution[]): PluginUiContribution[] {
	return contributions
		.filter(c => c.kind === "panel" && c.state === "approved")
		.sort((a, b) => a.plugin.localeCompare(b.plugin, "en") || a.id.localeCompare(b.id, "en"));
}

// ------------------------------------------------------------------------------------------------------------------
// The editor frame
// ------------------------------------------------------------------------------------------------------------------

/**
 * The policy every editor frame starts with, ahead of the plugin's page (a later policy can only narrow it): inline
 * script and style only, pictures and fonts from `data:`/`blob:`, no network, no forms, no nested frames, no base URL.
 * The desktop shell and the paired page's server send it as {@link PLUGIN_FRAME_URL}'s header with `sandbox
 * allow-scripts` added (`PLUGIN_FRAME_POLICY` in `tauri-shell/src/assets.rs` and `remote/src/web/assets.rs`, whose
 * tests hold them to this string).
 */
export const PLUGIN_FRAME_CSP =
	"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; worker-src 'none'; form-action 'none'; base-uri 'none'";

/**
 * The editor frame's own document (`src/renderer/public/plugin-frame.html`), the one file the page's `frame-src`
 * allows. It is served with the frame's policy as a header, so it never inherits the page's `script-src 'self'`, which
 * an `about:srcdoc` (or `blob:`/`data:`) frame does and which, met with this policy, lets no script run at all. It
 * takes the {@link pluginFrameDocument} from its parent once (a `page` message) and writes it in place.
 */
export const PLUGIN_FRAME_URL = "/plugin-frame.html";

/** The frame's sandbox: scripts in an opaque origin, nothing else (no same-origin, top navigation, popups, forms or modals). */
export const PLUGIN_FRAME_SANDBOX = "allow-scripts";

/** The tag every message of the bridge carries. */
export const PLUGIN_FRAME_TAG = "momo-plugin-ui";
export const PLUGIN_FRAME_VERSION = 1;
/** The longest text the frame may hand back: main's text write cap. */
export const PLUGIN_FRAME_TEXT_MAX = 2 * 1024 * 1024;
/** Messages the host takes from one frame per second; more are dropped. */
export const PLUGIN_FRAME_RATE = 30;

/**
 * What the host sends the frame: once, the document to write (`page`, taken by {@link PLUGIN_FRAME_URL} alone); then
 * the file (`init`) when the page has loaded and again at each `ready`.
 */
export type PluginFrameHostMessage =
	| { tag: typeof PLUGIN_FRAME_TAG; v: typeof PLUGIN_FRAME_VERSION; type: "page"; html: string }
	| PluginFrameInit;

export type PluginFrameInit = {
	tag: typeof PLUGIN_FRAME_TAG;
	v: typeof PLUGIN_FRAME_VERSION;
	type: "init";
	/** The file's name, never its folder. */
	name: string;
	text: string;
	/** The frame may not hand text back (no `edit` permission, or the file is not editable text). */
	readOnly: boolean;
	theme: "light" | "dark";
};

/** What the frame may send the host; anything else is ignored. */
export type PluginFrameMessage =
	| { tag: typeof PLUGIN_FRAME_TAG; v: typeof PLUGIN_FRAME_VERSION; type: "ready" }
	| { tag: typeof PLUGIN_FRAME_TAG; v: typeof PLUGIN_FRAME_VERSION; type: "edit"; text: string };

/** The frame's message as the host takes it, or `null` for anything outside the protocol. */
export function parsePluginFrameMessage(data: unknown): PluginFrameMessage | null {
	if (typeof data !== "object" || data === null || Array.isArray(data)) return null;
	const message = data as Record<string, unknown>;
	if (message.tag !== PLUGIN_FRAME_TAG || message.v !== PLUGIN_FRAME_VERSION) return null;
	if (message.type === "ready") return { tag: PLUGIN_FRAME_TAG, v: PLUGIN_FRAME_VERSION, type: "ready" };
	if (message.type === "edit" && typeof message.text === "string" && message.text.length <= PLUGIN_FRAME_TEXT_MAX)
		return { tag: PLUGIN_FRAME_TAG, v: PLUGIN_FRAME_VERSION, type: "edit", text: message.text };
	return null;
}

/** The frame's document: the policy first, then the plugin's page as it is. */
export function pluginFrameDocument(page: string): string {
	// The policy holds no double quote, so it sits in the attribute as it is.
	return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${PLUGIN_FRAME_CSP}"><meta name="referrer" content="no-referrer"></head><body>${page}</body></html>`;
}
