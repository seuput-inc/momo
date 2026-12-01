/**
 * Opt-in persistent Preview profiles and their extensions (absorb item 77 unit 19, P03·P04; owner-approved 1 Dec 2026).
 *
 * The Preview's default stays ephemeral: every window's pages live in in-memory sessions that keep nothing. A person
 * may make named persistent profiles; a tab opened in one keeps that profile's sign-ins across restarts, in a browser
 * of its own whose cookies, storage, HTTP sign-ins, DevTools and extensions no other profile and no ephemeral tab
 * shares. Deleting a profile closes its tabs and removes everything it kept. Extensions run only in the profile they
 * were added to.
 *
 * Only this computer's own Momo window manages them (`preview:profiles` is a `boundary` channel and main's host
 * policy refuses any paired device or web page); nothing here carries a path, a cookie or a password.
 */

import { SESSION_TAG_PATTERN } from "../../resources/gui-bridge/runtime-identifiers";

export { PREVIEW_PROFILES } from "./preview";
/** The longest name a profile may have (the shell's `MAX_NAME`). */
export const PREVIEW_PROFILE_NAME_MAX = 40;
/** The most profiles one computer keeps (the shell's `MAX_PROFILES`). */
export const PREVIEW_PROFILE_LIMIT = 16;

export interface PreviewExtension {
	/** Momo's key for the extension's copy inside its profile. */
	key: string;
	name: string;
	version: string;
	/** Every permission and site pattern it asks for. */
	permissions: string[];
	/** Those that reach past one page (all sites, cookies, tabs, debugger…): added only with the owner's consent. */
	dangerous: string[];
}

export interface PreviewProfile {
	id: string;
	name: string;
	/** Epoch ms. */
	created: number;
	/** Its files could not all be removed yet; the next start removes them. */
	deleting: boolean;
	extensions: PreviewExtension[];
}

/** A picked extension folder, checked and copied into the profile, waiting for the owner's decision. */
export interface PreviewExtensionReview {
	token: string;
	profile: string;
	name: string;
	version: string;
	permissions: string[];
	dangerous: string[];
}

/** The profile a Preview tab lives in; absent for the ephemeral default. */
export interface PreviewProfileRef {
	id: string;
	name: string;
}

export type PreviewProfilesRequest =
	| { action: "list" }
	| { action: "create"; name: string }
	/** Closes its tabs (their DevTools first) and removes everything it kept. */
	| { action: "delete"; id: string }
	/** Main asks for the extension's folder in this window, checks and stages it: its review, or null when cancelled. */
	| { action: "pickExtension"; profile: string }
	/** Keep a staged extension; `consent` must be true when its review names dangerous permissions. */
	| { action: "addExtension"; profile: string; token: string; consent: boolean }
	| { action: "discardExtension"; profile: string; token: string }
	/** Off at once in the profile's running browser, then its record and copy are removed. */
	| { action: "revokeExtension"; profile: string; key: string };

export interface PreviewProfilesResults {
	list: PreviewProfile[];
	create: PreviewProfile[];
	delete: PreviewProfile[];
	pickExtension: PreviewExtensionReview | null;
	addExtension: PreviewProfile[];
	discardExtension: PreviewProfile[];
	revokeExtension: PreviewProfile[];
}

/** A profile id, extension key or review token: 32 lowercase hex (the shell's own ids), never a name or a path. */
export function isPreviewProfileKey(value: unknown): value is string {
	return typeof value === "string" && SESSION_TAG_PATTERN.test(value);
}

/** The session partition of profile `id` (the shell's `preview-profile-<id>`). */
export function previewProfilePartition(id: string): string {
	if (!isPreviewProfileKey(id)) throw new Error("Invalid Preview profile");
	return `preview-profile-${id}`;
}

/** A name a profile may have: trimmed, 1 to `PREVIEW_PROFILE_NAME_MAX` characters, no control characters. */
export function previewProfileName(value: unknown): string | null {
	if (typeof value !== "string") return null;
	const name = value.trim();
	// biome-ignore lint/suspicious/noControlCharactersInRegex: a control character is exactly what is refused.
	if (!name || [...name].length > PREVIEW_PROFILE_NAME_MAX || /[\u0000-\u001f\u007f-\u009f]/.test(name)) return null;
	return name;
}

/** The request `raw` names when it is exactly one well-formed request, else null. */
export function parsePreviewProfilesRequest(raw: unknown): PreviewProfilesRequest | null {
	if (!raw || typeof raw !== "object") return null;
	const request = raw as Record<string, unknown>;
	const keys = Object.keys(request).sort().join(",");
	switch (request.action) {
		case "list":
			return keys === "action" ? { action: "list" } : null;
		case "create": {
			const name = previewProfileName(request.name);
			return keys === "action,name" && name ? { action: "create", name } : null;
		}
		case "delete":
			return keys === "action,id" && isPreviewProfileKey(request.id) ? { action: "delete", id: request.id } : null;
		case "pickExtension":
			return keys === "action,profile" && isPreviewProfileKey(request.profile)
				? { action: "pickExtension", profile: request.profile }
				: null;
		case "addExtension":
			return keys === "action,consent,profile,token" &&
				isPreviewProfileKey(request.profile) &&
				isPreviewProfileKey(request.token) &&
				typeof request.consent === "boolean"
				? { action: "addExtension", profile: request.profile, token: request.token, consent: request.consent }
				: null;
		case "discardExtension":
			return keys === "action,profile,token" && isPreviewProfileKey(request.profile) && isPreviewProfileKey(request.token)
				? { action: "discardExtension", profile: request.profile, token: request.token }
				: null;
		case "revokeExtension":
			return keys === "action,key,profile" && isPreviewProfileKey(request.profile) && isPreviewProfileKey(request.key)
				? { action: "revokeExtension", profile: request.profile, key: request.key }
				: null;
		default:
			return null;
	}
}
