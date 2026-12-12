/**
 * Main's part of the Preview now that its logical tab table (`tauri-shell/src/preview/tabs`, B3-50 #439) and the agent's
 * relay extension (`tabs/agent.rs`, B3-53 #444) are the shell's: a paired host tab's relay socket over the link (the
 * paired link is main's), a paired tab's port stand-ins for its loopback rule, and a viewer's state when no core
 * delivers it (the stream e2e fixture).
 */
import { tunnelledLoopback } from "../remote/port-tunnels";
import { type PreviewTabsHost, previewTabsHost } from "../shell-host/shell-calls";
import type { RelaySocket } from "./relay-socket";

/** A paired host tab's relay socket over the link for the owner's tab; null when there is none to reach. */
export type AgentTunnel = (owner: number, tabId: string) => RelaySocket | null;

export interface PreviewTabsDeps {
	/** A paired host tab's relay socket over the link (`RemoteDevices.previewRelay`) for the owner's tab. */
	tunnel: AgentTunnel;
	/** Without a core (the stream fixture): a viewer's `preview:state`. */
	viewerState?(win: number, state: unknown): void;
}

/** What the shell names when its agent reaches a host tab's relay (`tabs/agent.rs` `previewAgent.link`). */
interface AgentLink {
	link: number;
	owner: number;
	tabId: string;
}

/** Serves the shell's asks of main for the Preview. */
export function servePreviewTabs(deps: PreviewTabsDeps, host: PreviewTabsHost | null = previewTabsHost()): void {
	if (!host) return;
	const sockets = new Map<number, RelaySocket>();
	const tell = (params: Record<string, unknown>) => void host.call("agentLink", params).catch(() => {});
	host.serve({
		agentLink: async request => {
			const { link, owner, tabId } = request as AgentLink;
			const socket = deps.tunnel(owner, tabId);
			if (!socket) throw new Error("Agent browsing is not available for this tab");
			sockets.set(link, socket);
			socket.onMessage(data => tell({ link, kind: "message", data }));
			socket.onClose(lost => {
				if (sockets.get(link) !== socket) return;
				sockets.delete(link);
				tell({ link, kind: "close", lost });
			});
			await socket.ready;
		},
		agentSend: (link, data) => {
			const socket = sockets.get(link);
			if (socket?.isOpen) socket.send(data);
		},
		agentClose: link => {
			const socket = sockets.get(link);
			sockets.delete(link);
			socket?.close();
		},
		tunnelled: url => tunnelledLoopback(url),
		...(deps.viewerState ? { viewerState: deps.viewerState } : {}),
	});
}
