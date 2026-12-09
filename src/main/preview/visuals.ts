/**
 * C135/C141/C143: the agent's `gui_visualize` host tool. It shows a page, an
 * SVG or an image from the tab's folder, inline HTML it wrote, or a web address
 * in the user's Preview panel as a tab of its own, keeps a version per change
 * (`<userData>/visuals/<id>/v<N>.<ext>`) and every visual across launches
 * ("All visuals", `history.json`), reports the shown page's title and console
 * problems, and waits for the user to click one of the page's `data-choice`
 * elements with a real click (main/preview/host.ts gates it).
 *
 * Files load through `omp-visual://v<N>-<id>/<path>` on the window's visual
 * session only (main/preview/host.ts): the visual's entry file comes from its
 * snapshot, every other path from the entry file's folder, symlinks resolved
 * and never outside it.
 */

import * as path from "node:path";
import { z } from "zod";
import {
	type PreviewProblem,
	type PreviewVisualRecord,
	type PreviewVisualView,
	previewUrl,
} from "../../shared/preview";
import type { HostToolDefinition } from "../../shared/rpc-types";
import { core } from "../core/process";
import { type PreviewCheckOutcome, type PreviewImage, type PreviewVerdict, previewHint } from "./preview-check";
import { parseVisualUrl } from "./visual-navigation";

export const VISUALIZE_TOOL = "gui_visualize";
const MAX_HTML_BYTES = 2 * 1024 * 1024;
const CHOICE_DEFAULT_SECONDS = 120;
const CHOICE_MAX_SECONDS = 600;

/**
 * The policy on every `omp-visual:` response. A visual's page loads only from its own origin (the entry and
 * the assets `VisualStore.resolve` allows) and from `data:`/`blob:`, so it cannot send what it reads to
 * another site by `fetch`, `sendBeacon`, `<a ping>`, a WebSocket, an image, a stylesheet, a prefetch, a form
 * or a frame. `default-src 'none'` is stricter than `'self'`: every allowed kind is named below. Inline script
 * and style stay (agent-written pages are one file) and so does `unsafe-eval`, which adds nothing to what
 * inline script can do. What CSP does not cover (navigation, popups, WebRTC) the visual session in
 * main/preview/host.ts refuses.
 */
const VISUAL_CSP = [
	"default-src 'none'",
	"script-src 'self' 'unsafe-inline' 'unsafe-eval' blob:",
	"style-src 'self' 'unsafe-inline'",
	"img-src 'self' data: blob:",
	"media-src 'self' data: blob:",
	"font-src 'self' data:",
	"connect-src 'self' data: blob:",
	"worker-src 'self' blob:",
	"frame-src 'none'",
	"object-src 'none'",
	"base-uri 'self'",
	"form-action 'none'",
].join("; ");

export const VISUALIZE_DEFINITION: HostToolDefinition = {
	name: VISUALIZE_TOOL,
	label: "Visualize",
	description:
		"Show the user a page, SVG or image in Momo's Preview panel beside the chat.\n" +
		"Show the user a page, SVG or image you made, or a web page, in Momo's Preview panel beside the chat, and keep each change as a version they can flip through. " +
		"open: show `target` (a .html/.svg/image file inside the working directory, or an http(s) URL) or `html` (a complete HTML document you write); opening the same file, URL or visual id again adds a version. " +
		"The user can comment on elements or regions of the page and tweak its CSS variables; that feedback arrives as their next message. " +
		"check: the shown page's title and console errors. choose: wait for the user to click an element with a data-choice attribute in the page and return its value (use it to let them pick between options you drew). close: remove a visual.",
	parameters: {
		type: "object",
		properties: {
			action: { type: "string", enum: ["open", "check", "choose", "close"] },
			target: { type: "string", description: "open: file path (relative to the working directory) or http(s) URL." },
			html: { type: "string", description: "open: a complete HTML document instead of target." },
			label: { type: "string", description: "open: tab title; default the file name or page title." },
			visual: { type: "string", description: "Visual id from an earlier open (required for check, choose, close)." },
			timeout_seconds: {
				type: "integer",
				minimum: 10,
				maximum: CHOICE_MAX_SECONDS,
				description: `choose: how long to wait; default ${CHOICE_DEFAULT_SECONDS}.`,
			},
		},
		required: ["action"],
		additionalProperties: false,
	},
};

const argsSchema = z.discriminatedUnion("action", [
	z.object({
		action: z.literal("open"),
		target: z.string().trim().min(1).max(4096).optional(),
		html: z.string().min(1).optional(),
		label: z.string().trim().min(1).max(120).optional(),
		visual: z.string().optional(),
	}),
	z.object({ action: z.literal("check"), visual: z.string() }),
	z.object({
		action: z.literal("choose"),
		visual: z.string(),
		timeout_seconds: z.number().int().min(10).max(CHOICE_MAX_SECONDS).optional(),
	}),
	z.object({ action: z.literal("close"), visual: z.string() }),
]);

interface OpenInput {
	target?: string;
	html?: string;
	label?: string;
	visual?: string;
}

interface OpenResult {
	record: PreviewVisualRecord;
	version: number;
	added: boolean;
}

/** A visual's view at one version and the address its page loads (`visual.show`). */
export interface VisualShown {
	view: PreviewVisualView;
	url: string;
}

class VisualError extends Error {}

interface VisualFile {
	file: string;
	type: string;
}

/**
 * The visuals of this computer and file serving for the scheme: a client of the core's catalog
 * (`crates/base/src/visuals/store.rs`), which keeps the records on disk, which tabs show which, and runs opens one at a
 * time.
 */
export class VisualStore {
	readonly #dir: string;

	constructor(dir: string) {
		this.#dir = dir;
	}

	async #call<T>(method: string, params: Record<string, unknown>, bin?: Buffer) {
		return core().call<T>(method, { dir: this.#dir, ...params }, bin ? { bin } : undefined);
	}

	async list(): Promise<PreviewVisualRecord[]> {
		return (await this.#call<PreviewVisualRecord[]>("visual.history", {})).result;
	}

	async #tab<T>(tabId: string, action: { action: "list" } | { action: "add" | "remove"; id: string }): Promise<T> {
		return (await this.#call<T>("visual.tab", { tab: tabId, ...action })).result;
	}

	/** The visuals `tabId` shows, oldest first. */
	forTab(tabId: string): Promise<string[]> {
		return this.#tab(tabId, { action: "list" });
	}

	/** Show a visual from "All visuals" in `tabId` too: false when there is no such visual. */
	addToTab(tabId: string, id: string): Promise<boolean> {
		return this.#tab(tabId, { action: "add", id });
	}

	removeFromTab(tabId: string, id: string): Promise<void> {
		return this.#tab(tabId, { action: "remove", id });
	}

	/** The view of `version` (default, or when not kept, the latest) and the address its page loads; null when unknown. */
	async show(id: string, version?: number): Promise<VisualShown | null> {
		return (await this.#call<VisualShown | null>("visual.show", { id, version: version ?? null })).result;
	}

	/** Which visual and version an `omp-visual:` address names, or null. */
	parse(url: string): { id: string; version: number } | null {
		return parseVisualUrl(url);
	}

	/** The file an `omp-visual:` request reads, or null (unknown visual, outside its folder, missing). */
	async resolve(url: string): Promise<VisualFile | null> {
		return (await this.#file(url, false))?.result ?? null;
	}

	async #file(url: string, bytes: boolean) {
		const named = this.parse(url);
		if (!named) return null;
		let relative: string;
		try {
			relative = decodeURIComponent(new URL(url).pathname).replace(/^\/+/, "");
		} catch {
			return null;
		}
		return this.#call<VisualFile | null>("visual.file", {
			id: named.id,
			version: Number.isSafeInteger(named.version) ? named.version : null,
			relative,
			bytes,
		});
	}

	/** The response for an `omp-visual:` request: the file `resolve` allows, or 404; both limited to the page's own origin. */
	async serve(url: string): Promise<Response> {
		const served = await this.#file(url, true).catch(() => null);
		const headers = {
			"Content-Security-Policy": VISUAL_CSP,
			"Cache-Control": "no-store",
			"X-Content-Type-Options": "nosniff",
		};
		if (!served?.result || !(served.bin?.buffer instanceof ArrayBuffer)) {
			return new Response("Not found", {
				status: 404,
				headers: { ...headers, "Content-Type": "text/plain; charset=utf-8" },
			});
		}
		const mime = served.result.type;
		const type = mime.startsWith("text/") ? `${mime}; charset=utf-8` : mime;
		return new Response(served.bin.buffer, { headers: { ...headers, "Content-Type": type } });
	}

	/** `open`: a new visual or a new version of the tab's matching one (the core runs opens in the order they come). */
	async open(tabId: string, cwd: string, input: OpenInput): Promise<OpenResult> {
		if (Boolean(input.target) === Boolean(input.html)) throw new VisualError("Give either target or html");
		let source:
			| { kind: "inline" }
			| { kind: "url"; url: string; host: string }
			| { kind: "file"; raw: string; path: string };
		let bin: Buffer | undefined;
		const raw = input.target ?? "";
		if (input.html !== undefined) {
			if (Buffer.byteLength(input.html) > MAX_HTML_BYTES) throw new VisualError("html is larger than 2 MB");
			source = { kind: "inline" };
			bin = Buffer.from(input.html);
		} else if (/^https?:\/\//i.test(raw)) {
			const url = previewUrl(raw);
			if (!url) throw new VisualError(`Not a web address the preview opens: ${raw}`);
			source = { kind: "url", url, host: new URL(url).host };
		} else {
			source = { kind: "file", raw, path: path.resolve(cwd, raw) };
		}
		const params = { cwd, label: input.label, visual: input.visual, tab: tabId, input: source };
		return (await this.#call<OpenResult>("visual.open", params, bin)).result;
	}
}

/** The user's `data-choice` pick, or why there is none. */
export type VisualChoice = { value: string; text: string } | "none" | "timeout" | "closed" | "agent";

/** What the preview reports about the page that shows a visual (main/preview/host.ts). */
export interface VisualPages {
	/** Close every preview tab showing it. */
	close(visualId: string): void;
	/** The first page showing it, or null when none is on screen. */
	inspect(visualId: string): { title: string; url: string; loading: boolean; problems: PreviewProblem[] } | null;
	/**
	 * Wait for a real click on one of its page's `data-choice` elements: the choice, or why there is none
	 * (`none` = no page shows it, `agent` = the agent's browser drives that page).
	 */
	choose(visualId: string, timeoutMs: number): Promise<VisualChoice>;
	/**
	 * The PNG of the one page showing `version` of the visual (the page only, never the window), once it is on screen,
	 * loaded and settled; null when none is within `budgetMs`, or when no window has put it on screen within
	 * `appearMs` (preview-check.ts).
	 */
	capture(visualId: string, version: number, budgetMs: number, appearMs: number): Promise<PreviewImage | null>;
	/** A quiet notice on the page showing `version` of the visual: what the judge saw. */
	flag(visualId: string, version: number, problem: PreviewVerdict): void;
}

export interface VisualizeContext {
	tabId: string;
	cwd: string;
	store: VisualStore;
	pages: VisualPages;
	/** Ask the tab's window to show the visual (it opens when the tab is in front, or when the user goes there). */
	reveal(visualId: string): void;
	/**
	 * The Preview check of the page just opened (preview-check.ts): what the judge model saw on it, `"unchecked"` when
	 * a native judge was there but the page went unjudged, or null (no check, or nothing wrong seen). Never rejects and
	 * answers within a few seconds. Unset (a test) = no check and no hint.
	 */
	check?(visualId: string, version: number): Promise<PreviewCheckOutcome | null>;
}

/** Run one `gui_visualize` call: the text the agent reads, and whether it failed. */
export async function runVisualizeTool(
	context: VisualizeContext,
	args: Record<string, unknown>,
): Promise<{ text: string; isError: boolean }> {
	const parsed = argsSchema.safeParse(args);
	if (!parsed.success) return { text: `Invalid gui_visualize arguments: ${parsed.error.message}`, isError: true };
	const request = parsed.data;
	try {
		if (request.action === "open") {
			const { record, version, added } = await context.store.open(context.tabId, context.cwd, request);
			context.reveal(record.id);
			const versionText = record.kind === "url" ? "" : `, version ${version}${added ? "" : " (unchanged)"}`;
			const problem = (await context.check?.(record.id, version)) ?? null;
			return {
				text:
					`Showing "${record.label}" in the user's Preview panel (visual ${record.id}${versionText}). ` +
					"The user may comment on it; their comments come as a message." +
					(problem ? `\n${previewHint(problem)}` : ""),
				isError: false,
			};
		}
		if (!(await context.store.forTab(context.tabId)).includes(request.visual))
			return { text: `No visual ${request.visual} in this tab`, isError: true };
		if (request.action === "close") {
			await context.store.removeFromTab(context.tabId, request.visual);
			context.pages.close(request.visual);
			return { text: `Closed visual ${request.visual}.`, isError: false };
		}
		if (request.action === "check") {
			const page = context.pages.inspect(request.visual);
			if (!page)
				return {
					text: "The visual is not on screen now (its tab or the Preview panel is closed).",
					isError: false,
				};
			const problems = page.problems.length
				? page.problems
						.map(
							problem =>
								`- ${problem.level}: ${problem.message}${problem.source ? ` (${problem.source}:${problem.line})` : ""}`,
						)
						.join("\n")
				: "No console errors or warnings.";
			return {
				text: `Title: ${page.title || "(none)"}\nAddress: ${page.url}${page.loading ? "\nStill loading." : ""}\n${problems}`,
				isError: false,
			};
		}
		const timeoutMs = (request.timeout_seconds ?? CHOICE_DEFAULT_SECONDS) * 1000;
		const choice = await context.pages.choose(request.visual, timeoutMs);
		if (choice === "none")
			return { text: "The visual is not on screen, so the user cannot choose now.", isError: true };
		if (choice === "agent")
			return { text: "Your browser tool is driving that page; choices count only from the user.", isError: true };
		if (choice === "timeout") return { text: "The user did not choose in time.", isError: false };
		if (choice === "closed") return { text: "The visual was closed before the user chose.", isError: false };
		return { text: `The user chose "${choice.value}"${choice.text ? ` (${choice.text})` : ""}.`, isError: false };
	} catch (error) {
		return { text: error instanceof Error ? error.message : String(error), isError: true };
	}
}
