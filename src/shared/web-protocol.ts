/**
 * The paired web client's wire contract (mobile web over Tailscale): the JSON frames its WebSocket carries,
 * the permissions a device is granted, and the features a host offers. The renderer's calls keep their
 * Electron channels and payloads (`createOmpApi` over a WebSocket transport); these frames only carry them.
 */
import type { IpcErrorCode } from "./ipc-error-codes";

/**
 * Bumped only by a change an older page cannot follow; added frames and fields keep it. 2: v0.119.0 replaced the
 * channels a page read its rows' live state from (`sessions:hosted`, `sessions:live`) with the session summaries, so
 * an older page against a newer host showed a session's run only once a tap opened its tab. 3: a large picture of a
 * transcript reaches the page as `ImageContent.blobUrl`, not as bytes inside a frame (main/web/page-images.ts); an
 * older page would draw such a picture as unavailable. 4: metered invokes need a logical request id. 5:
 * `web:device.uiPrefs.set` takes one key (`{key, value}`), not the whole record: an older host would store the pair as
 * the record and lose the device's other prefs, and a newer host refuses an older page's whole record. 6: a running
 * call's output after its first update reaches the page as what follows the output it holds (`{"~output": …}` in place
 * of `partialResult.content`, tool-output-delta.ts); an older page would draw that output as empty.
 */
export const WEB_PROTOCOL_VERSION = 6;

/** Where a paired page fetches what the host keeps for it instead of sending it in a frame (`/blob/<token>`). */
export const WEB_BLOB_URL_PREFIX = "/blob/";

/**
 * The `<meta name>` in `web.html` that names its page build (scripts/pwa-plugin.ts: the id its service worker carries
 * too). The page reads its own from its document; the host reads the file it serves and says it in `hello.build`.
 */
export const WEB_BUILD_META = "omp-build";
/** The same build's retryable dialogs entry, written into desktop and web HTML. */
export const ON_DEMAND_DIALOGS_META = "omp-on-demand-dialogs";

/**
 * What a call may do, declared per channel (main/web/ipc-policy.ts). `workspace` already runs code as the
 * host user, so the others are guard rails rather than a sandbox; the real boundary is pairing (Tailscale identity,
 * the device cookie, blocks). A paired device gets every one, `pairing-admin` too (item 216, the owner's rule), unless
 * a person narrows it on the computer.
 */
export const WEB_PERMISSIONS = [
	/** Sessions, prompts, answers, files, git, terminal, preview, tabs, uploads, launch profiles. */
	"workspace",
	/** Preferences, agent settings, models.yml. */
	"settings-write",
	/** Provider accounts and sign-ins, GitHub sign-in, account rotation. */
	"accounts-admin",
	/** Extensions, skills, MCP servers, schedules, SSH tools. */
	"extensions-admin",
	/** Updates, installs, restart and quit, paired desktop hosts. */
	"host-admin",
	/** Acting on the host's own screen: open a path or link there. */
	"desktop-control",
	/** This device's own name, passkey, revocation. */
	"device-self",
	/** Pairing codes, devices and their grants, allowed Tailscale users, turning mobile web off. */
	"pairing-admin",
] as const;

export type WebPermission = (typeof WEB_PERMISSIONS)[number];

/** A paired device's default grants: every permission (item 216). */
export const DEFAULT_WEB_GRANTS: readonly WebPermission[] = WEB_PERMISSIONS;

/** What this host offers a web page, sent in `hello`; a page hides what is missing. */
export interface WebFeatures {
	preview: boolean;
	upload: boolean;
	passkey: boolean;
}

/** `id` correlates replies on this page; `requestId` identifies the invocation across pages and connections. */
export type WebClientFrame =
	| { t: "inv"; id: number; requestId: string; ch: string; a: unknown[] }
	| { t: "snd"; ch: string; a: unknown[] }
	/** The last event `seq` the page applied. */
	| { t: "ack"; seq: number }
	/** The page became hidden (the host stops the full streams) or visible again. */
	| { t: "presence"; visible: boolean }
	| { t: "ping" }
	| { t: "pong" };

/**
 * An image block (`{type: "image", data, mimeType}`) of a page's call whose bytes went to the host by
 * `POST /upload` instead of riding the frame (a phone photo is larger than a frame may be): `upload` is the host
 * path `/upload` answered. The host reads it back into `data` before the call runs (ws-router.ts).
 */
export interface WebUploadedImage {
	type: "image";
	mimeType: string;
	upload: string;
}

export function isWebUploadedImage(value: unknown): value is WebUploadedImage {
	if (typeof value !== "object" || value === null) return false;
	const block = value as Record<string, unknown>;
	return (
		block.type === "image" &&
		typeof block.mimeType === "string" &&
		typeof block.upload === "string" &&
		block.data === undefined
	);
}

/** How deep a call's arguments are searched for image blocks (a prompt's images sit 4 levels down). */
const BLOCK_SEARCH_DEPTH = 8;

function isPlainObject(value: unknown): value is Record<string, unknown> {
	if (typeof value !== "object" || value === null) return false;
	const proto = Object.getPrototypeOf(value);
	return proto === Object.prototype || proto === null;
}

/** Whether `match` accepts a value anywhere in `value` (arrays and plain objects, {@link BLOCK_SEARCH_DEPTH} deep). */
export function holdsBlock(value: unknown, match: (value: unknown) => boolean, depth = 0): boolean {
	if (match(value)) return true;
	if (depth >= BLOCK_SEARCH_DEPTH) return false;
	if (Array.isArray(value)) return value.some(item => holdsBlock(item, match, depth + 1));
	if (isPlainObject(value)) return Object.values(value).some(item => holdsBlock(item, match, depth + 1));
	return false;
}

/**
 * `value` with every value `match` accepts replaced by what `replace` makes of it, all at once; arrays and plain
 * objects on the way are copied, everything else is kept as it is. Rejects with the first failed replacement.
 */
export async function replaceBlocks<T>(
	value: unknown,
	match: (value: unknown) => value is T,
	replace: (block: T) => Promise<unknown>,
	depth = 0,
): Promise<unknown> {
	if (match(value)) return replace(value);
	if (depth >= BLOCK_SEARCH_DEPTH) return value;
	if (Array.isArray(value)) return Promise.all(value.map(item => replaceBlocks(item, match, replace, depth + 1)));
	if (!isPlainObject(value)) return value;
	const entries = await Promise.all(
		Object.entries(value).map(async ([key, item]) => [key, await replaceBlocks(item, match, replace, depth + 1)]),
	);
	return Object.fromEntries(entries);
}

/** A failed `inv`, shaped so the renderer's `ipcErrorCode()` reads its code as it reads Electron's. */
export interface WebInvokeError {
	message: string;
	code?: IpcErrorCode;
}

/** Host → page. `evt` carries a push channel's payload unchanged. */
export type WebServerFrame =
	| { t: "res"; id: number; ok: true; v: unknown }
	| { t: "res"; id: number; ok: false; e: WebInvokeError }
	| { t: "evt"; seq: number; ch: string; d: unknown }
	| {
			t: "hello";
			protocol: number;
			/** The oldest page protocol this host still serves; an older page reloads. */
			minClient: number;
			connId: string;
			/** The connection continued an earlier one without losing events. */
			resumed: boolean;
			features: WebFeatures;
			/** What this device may call as of this connection; a page hides what it would be refused. */
			grants: WebPermission[];
			/**
			 * The page build this host serves (`web.html`'s `WEB_BUILD_META`); a page that runs another is behind the
			 * host and moves to it at its next unused moment (web-boot.ts). Absent from a dev run and older hosts.
			 */
			build?: string;
	  }
	| { t: "ping" }
	| { t: "pong" };
