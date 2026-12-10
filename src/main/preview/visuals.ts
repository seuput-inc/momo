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

import type { PreviewProblem, PreviewVisualView } from "../../shared/preview";
import type { HostToolDefinition } from "../../shared/rpc-types";
import definition from "../../shared/visualize-tool.json";
import { core } from "../core/process";
import type { PreviewCheckOutcome, PreviewImage, PreviewVerdict } from "./preview-check";

export const VISUALIZE_TOOL = "gui_visualize";

/** The tool's schema, which the core checks calls against (`crates/base/src/visuals/store/tool.rs`). */
export const VISUALIZE_DEFINITION: HostToolDefinition = definition;

/** A visual's view at one version, the address its page loads and the preview session it loads in (`visual.show`). */
export interface VisualShown {
	view: PreviewVisualView;
	url: string;
	session: "web" | "visual";
}

/** What the core answers an `omp-visual:` request (`visual.file`): the response main passes on, body in `bin`. */
interface VisualResponse {
	status: number;
	headers: Record<string, string>;
}

/**
 * The visuals of this computer and file serving for the scheme: a client of the core's catalog
 * (`crates/base/src/visuals/store.rs`), which keeps the records on disk, which tabs show which, and runs opens one at a
 * time (`visual.tool`'s `open`, for the agent and for a person's "Open in Preview" alike). The window lists the visuals
 * from the core itself (`preview:visuals`, over `<userData>/visuals`), never through main.
 */
export class VisualStore {
	readonly #dir: string;

	constructor(dir: string) {
		this.#dir = dir;
	}

	#call<T>(method: string, params: Record<string, unknown>) {
		return core().call<T>(method, { dir: this.#dir, ...params });
	}

	async #tab<T>(tabId: string, action: { action: "list" } | { action: "add"; id: string }): Promise<T> {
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

	/** The view of `version` (default, or when not kept, the latest) and the address its page loads; null when unknown. */
	async show(id: string, version?: number): Promise<VisualShown | null> {
		return (await this.#call<VisualShown | null>("visual.show", { id, version: version ?? null })).result;
	}

	/**
	 * The response for an `omp-visual:` request as the core makes it (`visual.file`: the visual's snapshot or an asset
	 * of its folder, else 404, both limited to the page's own origin). Without the core there is no page: an empty 404.
	 */
	async serve(url: string): Promise<Response> {
		const served = await this.#call<VisualResponse>("visual.file", { url }).catch(() => null);
		if (!served) return new Response(null, { status: 404 });
		const body = served.bin?.buffer instanceof ArrayBuffer ? served.bin.buffer : null;
		return new Response(body, { status: served.result.status, headers: served.result.headers });
	}

	/** One step of a `gui_visualize` call (`visual.tool`): the agent's text, or what to look at first. */
	async tool(tabId: string, cwd: string, args: Record<string, unknown>, seen?: VisualSeen): Promise<VisualizeStep> {
		return (await this.#call<VisualizeStep>("visual.tool", { tab: tabId, cwd, args, seen })).result;
	}
}

/** The agent's text, all the core answers once main told it what it saw (`tool.rs` `seen`). */
type VisualizeText = { text: string; isError: boolean };

/** What the core answers a `gui_visualize` step: the agent's text and what main does with it, or where to look. */
type VisualizeStep =
	| (VisualizeText & {
			reveal?: string;
			/** The version to run the Preview check on; its hint follows the text. */
			check?: { visual: string; version: number };
			close?: string;
	  })
	| { inspect: string }
	| { choose: string; timeoutMs: number };

/** What main saw where a step asked it to look, or what the Preview check found on the page an `open` showed. */
type VisualSeen =
	| { page: ReturnType<VisualPages["inspect"]> }
	| { choice: VisualChoice }
	| { check: PreviewCheckOutcome };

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

interface VisualizeContext {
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
 * and closes visuals and words every answer; main does what needs a window. A step that asks main to look (`inspect`,
 * `choose`) is answered once more with what main saw, and that answer is the agent's text alone; an open the Preview
 * check found a problem on asks the core once more for that hint, which follows the open's text.
 */
export async function runVisualizeTool(
	context: VisualizeContext,
	args: Record<string, unknown>,
): Promise<{ text: string; isError: boolean }> {
	const { store, pages, tabId, cwd } = context;
	const looked = async (seen: VisualSeen) => (await store.tool(tabId, cwd, args, seen)) as VisualizeText;
	try {
		const step = await store.tool(tabId, cwd, args);
		if ("inspect" in step) return await looked({ page: pages.inspect(step.inspect) });
		if ("choose" in step) return await looked({ choice: await pages.choose(step.choose, step.timeoutMs) });
		if (step.reveal) context.reveal(step.reveal);
		if (step.close) pages.close(step.close);
		const problem = step.check ? ((await context.check?.(step.check.visual, step.check.version)) ?? null) : null;
		// The core words the check's hint too; it goes under the open's text.
		const hint = problem ? `\n${(await looked({ check: problem })).text}` : "";
		return { text: step.text + hint, isError: step.isError };
	} catch (error) {
		return { text: error instanceof Error ? error.message : String(error), isError: true };
	}
}
