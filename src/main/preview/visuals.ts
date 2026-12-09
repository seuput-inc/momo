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

import type { PreviewProblem, PreviewVisualRecord, PreviewVisualView } from "../../shared/preview";
import type { HostToolDefinition } from "../../shared/rpc-types";
import definition from "../../shared/visualize-tool.json";
import { core } from "../core/process";
import { type PreviewCheckOutcome, type PreviewImage, type PreviewVerdict, previewHint } from "./preview-check";

export const VISUALIZE_TOOL = "gui_visualize";

/** The tool's schema, which the core checks calls against (`crates/base/src/visuals/store/tool.rs`). */
export const VISUALIZE_DEFINITION: HostToolDefinition = definition;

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

/** A visual's view at one version, the address its page loads and the preview session it loads in (`visual.show`). */
export interface VisualShown {
	view: PreviewVisualView;
	url: string;
	session: "web" | "visual";
}

interface VisualFile {
	file: string;
	type: string;
}

/** What the core answers an `omp-visual:` request (`visual.file`): the response main passes on, body in `bin`. */
interface VisualResponse {
	status: number;
	headers: Record<string, string>;
	file: string | null;
	type: string | null;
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

	/** The file an `omp-visual:` request reads, or null (unknown visual, outside its folder, missing). */
	async resolve(url: string): Promise<VisualFile | null> {
		const { file, type } = (await this.#call<VisualResponse>("visual.file", { url, bytes: false })).result;
		return file && type ? { file, type } : null;
	}

	/**
	 * The response for an `omp-visual:` request as the core makes it (`visual.file`: the file `resolve` allows or 404,
	 * both limited to the page's own origin). Without the core there is no page: an empty 404.
	 */
	async serve(url: string): Promise<Response> {
		const served = await this.#call<VisualResponse>("visual.file", { url, bytes: true }).catch(() => null);
		if (!served) return new Response(null, { status: 404 });
		const body = served.bin?.buffer instanceof ArrayBuffer ? served.bin.buffer : null;
		return new Response(body, { status: served.result.status, headers: served.result.headers });
	}

	/**
	 * `open`: a new visual or a new version of the tab's matching one. The core tells `target` (a file or an http(s)
	 * address) from `html` (sent as the bytes), refuses both or neither and holds the limits; it runs opens in the order
	 * they come.
	 */
	async open(tabId: string, cwd: string, input: OpenInput): Promise<OpenResult> {
		const { target, html, label, visual } = input;
		const params = { cwd, label, visual, tab: tabId, target };
		return (await this.#call<OpenResult>("visual.open", params, html === undefined ? undefined : Buffer.from(html)))
			.result;
	}

	/** One step of a `gui_visualize` call (`visual.tool`): the agent's text, or what to look at first. */
	async tool(tabId: string, cwd: string, args: Record<string, unknown>, seen?: VisualSeen): Promise<VisualizeStep> {
		return (await this.#call<VisualizeStep>("visual.tool", { tab: tabId, cwd, args, seen })).result;
	}
}

/** What the core answers a `gui_visualize` step: the agent's text and what main does with it, or where to look. */
type VisualizeStep =
	| {
			text: string;
			isError: boolean;
			reveal?: string;
			/** The version to run the Preview check on; its hint follows the text. */
			check?: { visual: string; version: number };
			close?: string;
	  }
	| { inspect: string }
	| { choose: string; timeoutMs: number };

/** What main saw where a step asked it to look. */
type VisualSeen = { page: ReturnType<VisualPages["inspect"]> } | { choice: VisualChoice };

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

/**
 * Run one `gui_visualize` call: the text the agent reads, and whether it failed. The core checks the arguments, opens
 * and closes visuals and words every answer; main does what needs a window and tells the core what it saw.
 */
export async function runVisualizeTool(
	context: VisualizeContext,
	args: Record<string, unknown>,
): Promise<{ text: string; isError: boolean }> {
	const step = (seen?: VisualSeen) => context.store.tool(context.tabId, context.cwd, args, seen);
	try {
		let answer = await step();
		if ("inspect" in answer) answer = await step({ page: context.pages.inspect(answer.inspect) });
		else if ("choose" in answer)
			answer = await step({ choice: await context.pages.choose(answer.choose, answer.timeoutMs) });
		if (!("text" in answer)) throw new Error("gui_visualize: the core asked to look twice");
		if (answer.reveal) context.reveal(answer.reveal);
		if (answer.close) context.pages.close(answer.close);
		const problem = answer.check
			? ((await context.check?.(answer.check.visual, answer.check.version)) ?? null)
			: null;
		return { text: problem ? `${answer.text}\n${previewHint(problem)}` : answer.text, isError: answer.isError };
	} catch (error) {
		return { text: error instanceof Error ? error.message : String(error), isError: true };
	}
}
