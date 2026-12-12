/**
 * C135/C141/C143: the agent's `gui_visualize` host tool. It shows a page, an SVG or an image from the tab's folder,
 * inline HTML it wrote, or a web address in the user's Preview panel as a tab of its own, keeps a version per change
 * (`<userData>/visuals/<id>/v<N>.<ext>`) and every visual across launches ("All visuals", `history.json`), reports the
 * shown page's title and console problems, and waits for the user to click one of the page's `data-choice` elements
 * with a real click (the shell's tab table gates it).
 *
 * The call is the core's (`preview.visualize`, `crates/core/src/ipc/preview.rs`, B3-53 #444): it checks the
 * arguments, keeps the catalog (`crates/base/src/visuals/store.rs`), asks the shell's tab table about the pages that
 * show a visual (`tauri-shell/src/preview/tabs`), tells the tab's window to reveal it and runs the Preview check. Main
 * hands the call over from the tab's omp (`ipc.ts`) and answers only the check's judge, which is the tab's omp
 * (`preview-check.ts`).
 *
 * Files load through `omp-visual://v<N>-<id>/<path>` on the window's visual session only: the shell asks the core's
 * `visual.file` itself (`sessions/protocol_visual.rs`), main never sees the request.
 */

import type { HostToolDefinition } from "../../shared/rpc-types";
import definition from "../../shared/visualize-tool.json";
import { CorePort } from "../core/ports";
import { core } from "../core/process";
import type { RpcClient } from "../rpc-client";
import { tabJudge } from "./preview-check";

export const VISUALIZE_TOOL = "gui_visualize";

/** The tool's schema, which the core checks calls against (`crates/base/src/visuals/store/tool.rs`). */
export const VISUALIZE_DEFINITION: HostToolDefinition = definition;

interface VisualizeContext {
	/** `<userData>/visuals`: the catalog's folder. */
	dir: string;
	tabId: string;
	/** The tab's window's page id: it reveals the visual (when the tab is in front, or when the user goes there). */
	win: number;
	cwd: string;
	/** The tab's omp, the Preview check's judge, while the judgeAssist pref is on; unset: no check. */
	judge?: { enabled: () => boolean; rpc: Pick<RpcClient, "command"> };
}

/** Run one `gui_visualize` call in the core: the text the agent reads, and whether it failed. */
export async function runVisualizeTool(
	context: VisualizeContext,
	args: Record<string, unknown>,
): Promise<{ text: string; isError: boolean }> {
	const port = context.judge ? new CorePort(tabJudge(context.judge.enabled, context.judge.rpc)) : null;
	try {
		const { result } = await core().call<{ text: string; isError: boolean }>(
			"preview.visualize",
			{
				dir: context.dir,
				tab: context.tabId,
				win: context.win,
				cwd: context.cwd,
				args,
				...(port ? { judge: port.id } : {}),
			},
			// A choice waits as long as the agent asked; the core bounds every step.
			{ timeoutMs: Number.POSITIVE_INFINITY },
		);
		return result;
	} catch (error) {
		return { text: error instanceof Error ? error.message : String(error), isError: true };
	} finally {
		port?.close();
	}
}
