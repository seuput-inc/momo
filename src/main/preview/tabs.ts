/**
 * Main's part of the Preview now that its logical tab table is the shell's (`tauri-shell/src/preview/tabs`, B3-50
 * #439): the agent's relay (`agent-host.ts`), a paired tab's port stand-ins for its loopback rule, a viewer's state
 * when no core delivers it (the stream e2e fixture), and `gui_visualize`'s view of the pages that show visuals.
 */
import { tunnelledLoopback } from "../remote/port-tunnels";
import { type PreviewTabsHost, previewTabsHost } from "../shell-host/shell-calls";
import { type AgentStart, type AgentTunnel, createPreviewAgents } from "./agent-host";
import type { PreviewImage, PreviewVerdict } from "./preview-check";
import type { VisualChoice, VisualPage, VisualPages } from "./visuals";

export interface PreviewTabsDeps {
	/** A paired host tab's relay socket over the link (`RemoteDevices.previewRelay`) for the owner's tab. */
	tunnel: AgentTunnel;
	/** Without a core (the stream fixture): a viewer's `preview:state`. */
	viewerState?(win: number, state: unknown): void;
}

/** Serves the shell's asks of main and answers `gui_visualize`'s `VisualPages` from the shell's table. */
export function servePreviewTabs(deps: PreviewTabsDeps, host: PreviewTabsHost | null = previewTabsHost()): VisualPages {
	if (host) {
		const agents = createPreviewAgents(
			{
				adopt: (wc, partition) => host.adopt(wc, partition),
				release: page => host.release(page),
				tell: (method, params) => host.call(method, params),
			},
			deps.tunnel,
		);
		host.serve({
			agentStart: request => agents.start(request as AgentStart),
			agentStop: link => agents.stop(link),
			tunnelled: url => tunnelledLoopback(url),
			...(deps.viewerState ? { viewerState: deps.viewerState } : {}),
		});
	}
	return visualPages(host);
}

/** `gui_visualize`'s pages, as the shell's table sees them (`previewTabs.visual`). */
export function visualPages(host: PreviewTabsHost | null): VisualPages {
	const visual = <T>(op: string, params: Record<string, unknown>, fallback: T): Promise<T> =>
		host ? host.call<T>("visual", { op, ...params }) : Promise.resolve(fallback);
	return {
		close(visualId) {
			void visual("close", { visual: visualId }, null).catch(() => {});
		},
		inspect: visualId => visual<VisualPage | null>("inspect", { visual: visualId }, null).catch(() => null),
		choose: (visualId, timeoutMs) =>
			visual<VisualChoice>("choose", { visual: visualId, timeoutMs }, "none").catch(() => "closed" as const),
		capture: (visualId, version, budgetMs, appearMs) =>
			visual<PreviewImage | null>("capture", { visual: visualId, version, budgetMs, appearMs }, null).catch(
				() => null,
			),
		flag(visualId, version, problem: PreviewVerdict) {
			void visual("flag", { visual: visualId, version, problem }, null).catch(() => {});
		},
	};
}
