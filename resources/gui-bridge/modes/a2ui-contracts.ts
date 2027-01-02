/**
 * A2UI (docs/design/a2ui.md): the contract between the bridge's `momo_ui` tool (modes/a2ui.ts) and the renderer that
 * draws its surfaces. Dependency-free: main and the renderer import it.
 *
 * The tool waits for the person through stock's blocking form channel: one `extension_ui_request {method: "form"}`
 * whose html is the marker form below. The renderer finds the call by the marker, draws the surface in the call's
 * card instead of an ask card, and answers `{data: {[A2UI_ANSWER_FIELD]: JSON.stringify(action)}}`. An Momo that does
 * not know the marker shows it as an ordinary one-field ask; its free text comes back as `{text}`.
 */

import { momoToolCall } from "./momo-tool-call";

/** On since the renderer draws its surfaces (A2uiRenderer); false takes the tool away, `MOMO_TEST_A2UI=1` keeps it for tests. */
export const A2UI_ENABLED = true;

/** Only the current name is advertised. Older calls still identify the same card on replay. */
export const A2UI_TOOL = "momo_ui";
export { A2UI_TOOL as A2UI_MCP_TOOL };
export const A2UI_LEGACY_TOOL = "a2ui";
export const A2UI_LEGACY_MCP_TOOL = "momo_a2ui";
/** Fallback marker prefix when a non-OMP MCP call arrives before the backend's toolCallId reaches the lane. */
export const A2UI_SURFACE_MARKER_PREFIX = "surface:";
export const A2UI_CATALOG_ID = "https://github.com/seuput-inc/momo/a2ui/v1";
export const A2UI_MARKER_ATTRIBUTE = "data-momo-a2ui";
export const A2UI_ANSWER_FIELD = "a2ui_answer";
/** The answer's length cap: stock refuses a longer textarea value (`maxlength`), well under its RPC frame limit. */
export const A2UI_ANSWER_MAX_CHARS = 65_536;

/**
 * When to reach for the tool, so a reply that shows progress, figures or a comparison draws them instead of falling
 * back to a markdown table. A bot's owner-approval question still goes through `momo_item`. `momo_ui` says the same
 * (agentctl `service/a2ui.rs`, byte-equal; chats there also get it in their Tools section, `sidecar/bot_rules.rs`).
 */
export const A2UI_USE_HINT =
	"Main and bot chats only. Use unprompted when clearer than prose. Show local images inline. Make Column, Row or the content root. Skip the outer Card. Compare two images (before/after screenshots) in one (ImageCompare) slider, never two Images. Use (Progress), (Stat), (KeyValue), (Table), (Chart), (Steps), (Accordion), (Gallery), (FileTree), (Diagram), (Media), (File), (Diff), .glb/.stl/.obj files (Model3D), (ChoicePicker, TextField) or grouped items (Card). In bot chats use this for status and lookups, momo_item for owner approvals. In replies, describe what you show. If naming the tool, say momo_ui. Never mention internal protocols.";

/** Match direct calls and Momo's own MCP names, including ACP titles. A suffix alone can belong to another server. */
export function isA2uiToolName(name: string): boolean {
	const tool = name.replace(/^(?:MCP Tool )?(?:default_api:)?(?:mcp__?momo__?|momo[/:])?/, "");
	return tool === A2UI_TOOL || tool === A2UI_LEGACY_TOOL || tool === A2UI_LEGACY_MCP_TOOL;
}

/** Resolves a direct tool call or an MCP dispatcher call to the A2UI arguments it carries.
 * An empty object keeps a recognized call in its chat row while its arguments are still arriving.
 */
export function a2uiToolArgs(name: string, args: Record<string, unknown> = {}): Record<string, unknown> | undefined {
	return momoToolCall(name, args, tool => (isA2uiToolName(tool) ? A2UI_TOOL : undefined))?.args;
}

/** The spec's error object (A2UI v1.0 "Standard validation error format", plus the integrity codes). */
export interface A2uiError {
	code: "VALIDATION_FAILED" | "INTEGRITY_ERROR" | "UNALLOWED_PARENT" | "UNALLOWED_CHILD";
	/** The surface the error concerns, when there is one. */
	surfaceId?: string;
	/** JSON Pointer into the tool's arguments (`/messages/0/createSurface/components/2/text`). */
	path: string;
	message: string;
}

/** What the person did: the spec's `action` message, plus the surface's whole data model when it set `sendDataModel`. */
export interface A2uiAction {
	name: string;
	surfaceId: string;
	sourceComponentId: string;
	timestamp?: string;
	userMessage?: string;
	context: Record<string, unknown>;
	/** That one surface's whole data model (present only with `sendDataModel`); the renderer re-applies it on replay. */
	dataModel?: Record<string, unknown>;
}

/**
 * The tool result's `details`, one shape per outcome. `errors` rides a result marked `isError` and nothing was shown
 * (the renderer drops the call from its fold); a stopped call is a thrown error and carries no details.
 */
type A2uiOutcome =
	| { errors: A2uiError[] }
	| { shown: string[] }
	| { action: A2uiAction }
	| { dismissed: true }
	/** Free text from an Momo that drew the marker form as an ordinary ask. */
	| { text: string };

export type A2uiToolDetails = A2uiOutcome & { imageSnapshots?: Record<string, string> };

function escapeAttribute(value: string): string {
	return value.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

/** The stock html-form the tool asks while its surface waits for the person. */
export function a2uiMarkerForm(toolCallId: string): string {
	return `<form ${A2UI_MARKER_ATTRIBUTE}="${escapeAttribute(toolCallId)}"><p>The agent is waiting for your answer in the form above.</p><textarea name="${A2UI_ANSWER_FIELD}" maxlength="${A2UI_ANSWER_MAX_CHARS}"></textarea></form>`;
}

const MARKER = new RegExp(`^<form ${A2UI_MARKER_ATTRIBUTE}="([^"]*)">`);

/** The tool call a form request waits for, when the request is an a2ui marker form. */
export function a2uiMarkerToolCallId(html: string): string | undefined {
	const id = MARKER.exec(html)?.[1];
	return id === undefined
		? undefined
		: id
				.replace(/&quot;/g, '"')
				.replace(/&lt;/g, "<")
				.replace(/&gt;/g, ">")
				.replace(/&amp;/g, "&");
}

/** Marker value encoding a surface id when a non-OMP MCP call has no toolCallId yet. */
export function a2uiSurfaceMarker(surfaceId: string): string {
	return `${A2UI_SURFACE_MARKER_PREFIX}${surfaceId}`;
}

/** Extracts the surface id from a `surface:` marker, or undefined for a plain toolCallId marker. */
export function a2uiMarkerSurfaceId(marker: string | undefined): string | undefined {
	return marker?.startsWith(A2UI_SURFACE_MARKER_PREFIX) ? marker.slice(A2UI_SURFACE_MARKER_PREFIX.length) : undefined;
}

export function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function extractText(result: unknown): string {
	if (typeof result === "string") return result;
	if (!isRecord(result)) return "";
	if (typeof result.text === "string") return result.text;
	if (Array.isArray(result.content)) {
		return result.content
			.flatMap(block =>
				isRecord(block) && block.type === "text" && typeof block.text === "string" ? [block.text] : [],
			)
			.join("\n");
	}
	return "";
}

function parseA2uiActionObject(value: unknown): A2uiAction | undefined {
	if (
		!isRecord(value) ||
		typeof value.name !== "string" ||
		typeof value.surfaceId !== "string" ||
		typeof value.sourceComponentId !== "string" ||
		!isRecord(value.context)
	) {
		return undefined;
	}
	return {
		name: value.name,
		surfaceId: value.surfaceId,
		sourceComponentId: value.sourceComponentId,
		...(typeof value.timestamp === "string" ? { timestamp: value.timestamp } : {}),
		...(typeof value.userMessage === "string" ? { userMessage: value.userMessage } : {}),
		context: value.context,
		...(isRecord(value.dataModel) ? { dataModel: value.dataModel } : {}),
	};
}

const SNAPSHOTS = "\nMomo image snapshots: ";

export function isImageSnapshot(value: unknown): value is string {
	return typeof value === "string" && /^momo-image:[0-9a-f]{64}$/.test(value);
}

/** Stock carries the map in details. A native text-only result puts it after the answer's last line. */
export function parseA2uiToolResult(result: unknown, isError?: boolean) {
	const details = isRecord(result) && isRecord(result.details) ? result.details : undefined;
	const failed = isError === true || (isRecord(result) && result.isError === true);
	const structured = details && parseDetails(details);
	let text = structured ? "" : extractText(result).trim();
	let imageSnapshots = details?.imageSnapshots;
	const marker = text.lastIndexOf(SNAPSHOTS);
	if (!failed && marker >= 0 && text.lastIndexOf("\n") === marker && !isRecord(imageSnapshots)) {
		try {
			const map: unknown = JSON.parse(text.slice(marker + SNAPSHOTS.length));
			if (isRecord(map) && Object.entries(map).some(([key, url]) => key.startsWith("/") && isImageSnapshot(url))) {
				imageSnapshots = map;
				text = text.slice(0, marker).trimEnd();
			}
		} catch {
			// An ordinary answer can mention the marker too.
		}
	}
	const outcome = structured ?? parseTextOutcome(text, failed);
	if (failed || !isRecord(imageSnapshots) || (outcome && "errors" in outcome)) return outcome;
	// Native display-only results have no structured outcome. The renderer checks each reference
	// against the corresponding literal in the call before using it.
	return { ...outcome, imageSnapshots };
}

function parseDetails(details: Record<string, unknown>): A2uiOutcome | undefined {
	if (Array.isArray(details.errors)) return { errors: details.errors as A2uiError[] };
	if (isRecord(details.action)) {
		const action = parseA2uiActionObject(details.action);
		if (action) return { action };
	}
	if (details.dismissed === true) return { dismissed: true };
	if (Array.isArray(details.shown)) return { shown: details.shown.map(String) };
	if (typeof details.text === "string") return { text: details.text };
	return undefined;
}

function parseTextOutcome(text: string, failed: boolean): A2uiOutcome | undefined {
	if (!text) return undefined;
	if (failed) {
		if (text.startsWith("Not shown:")) {
			const errors: A2uiError[] = [];
			for (const line of text.split("\n").slice(1)) {
				try {
					const parsed = JSON.parse(line);
					if (isRecord(parsed) && typeof parsed.code === "string" && typeof parsed.message === "string") {
						errors.push(parsed as unknown as A2uiError);
					}
				} catch {
					// ignore non-JSON lines
				}
			}
			return { errors };
		}
		return undefined;
	}
	if (text === "The person dismissed the surface without acting.") return { dismissed: true };
	if (text.startsWith("The person pressed ")) {
		const lines = text.split("\n");
		const lastLine = lines[lines.length - 1];
		if (lastLine) {
			try {
				const action = parseA2uiActionObject(JSON.parse(lastLine));
				if (action) return { action };
			} catch {
				// ignore malformed JSON
			}
		}
	}
	if (text.startsWith("The person answered in text")) {
		const newline = text.indexOf("\n");
		if (newline >= 0) return { text: text.slice(newline + 1) };
	}
	return undefined;
}
