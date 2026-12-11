/**
 * The agent's browser relay for a Preview page, the one part of the Preview still in main (B3-50, #439). The shell's
 * logical tab table (`tauri-shell/src/preview/tabs`) owns the tabs and their pages; when the panel lets the agent in
 * (`agentStart`) it asks main to run stock's relay extension on that page (`previewAgent.start`) and tells it when the
 * page is taken back (`previewAgent.stop`). Main adopts the page's contents (`PreviewPages.adopt`: its events and its
 * debugger reach main while the relay holds it), dials the relay through the core (`CoreRelaySocket`) or over a paired
 * host's link (`tunnel`), and tells the table what the agent does (`previewTabs.agent`), where its pointer is
 * (`previewTabs.cursor`), and when a host tab's link dropped so the page is held for the panel to dial again.
 */
import { randomUUID } from "node:crypto";
import type { WebContents } from "electron";
import { PreviewRelayExtension, relayExtensionUrl } from "./agent-relay";
import { CoreRelaySocket, type RelaySocket } from "./relay-socket";

/** The agent's activity reaches the panel at most this often. */
const AGENT_ACTIVITY_MS = 250;
/** A screenshot waits at most this long for the agent's pointer to leave the picture. */
const CURSOR_HIDE_WAIT_MS = 300;

/** What the table names when it lets an agent in (`tauri-shell/src/preview/tabs/table.rs` `agent_begin`). */
export interface AgentStart {
	link: number;
	/** The Preview's owner: an app window's page id, or a paired viewer's window id (below zero). */
	owner: number;
	/** The page the agent drives (its contents id). */
	wc: number;
	partition: string;
	tabId: string;
	url: string;
	token: string;
	pageUrl: string;
	title: string;
	persistentProfile: boolean;
	/** The tab runs on a paired host: its relay is reached over the link, and this computer's addresses are not its. */
	remote: boolean;
}

/** The shell's side: its pages for the relay, and the table's ears. */
export interface PreviewAgentShell {
	/** The page the table made, as main's `WebContents` while the relay holds it. */
	adopt(wc: number, partition: string): WebContents;
	release(page: WebContents): void;
	tell(method: "agent" | "cursor", params: Record<string, unknown>): Promise<unknown>;
}

/** A paired host tab's relay socket over the link; null when there is none to reach. */
export type AgentTunnel = (owner: number, tabId: string) => RelaySocket | null;

interface Link {
	socket: RelaySocket;
	extension: PreviewRelayExtension;
	page: WebContents;
	release: () => void;
}

function mousePoint(params: unknown): { x: number; y: number } | null {
	if (!params || typeof params !== "object") return null;
	const { x, y } = params as { x?: unknown; y?: unknown };
	return typeof x === "number" && typeof y === "number" && Number.isFinite(x) && Number.isFinite(y) ? { x, y } : null;
}

export function createPreviewAgents(shell: PreviewAgentShell, tunnel: AgentTunnel) {
	const links = new Map<number, Link>();
	const tell = (method: "agent" | "cursor", params: Record<string, unknown>) =>
		void shell.tell(method, params).catch(() => {});
	const end = (link: number) => {
		const current = links.get(link);
		if (!current) return;
		links.delete(link);
		current.extension.dispose();
		current.socket.close();
		current.release();
	};

	const start = async (request: AgentStart): Promise<void> => {
		const target = relayExtensionUrl(request.url, request.token);
		if (!target) throw new Error("Invalid browser relay endpoint");
		// A paired host's tab runs its agent there: its relay listens on the host's loopback, so the relay's frames cross
		// the link, and the page the agent drives is still this one. The target above is the host's, not dialed here.
		const socket = request.remote ? tunnel(request.owner, request.tabId) : new CoreRelaySocket(target);
		if (!socket) throw new Error("Agent browsing is not available for this tab");
		const page = shell.adopt(request.wc, request.partition);
		let lastPublished = 0;
		let latest = "";
		let pending: NodeJS.Timeout | undefined;
		const flushActivity = () => {
			pending = undefined;
			lastPublished = Date.now();
			const current = links.get(request.link);
			if (!current) return;
			tell("agent", { link: request.link, agent: { attached: current.extension.attached, lastAction: latest } });
		};
		const extension = new PreviewRelayExtension(
			{
				id: page.id,
				url: () => page.getURL() || request.pageUrl,
				title: () => page.getTitle() || request.title,
				userAgent: () => page.getUserAgent(),
				debugger: page.debugger,
				ensureRenderer: async () => {
					if (!page.getURL() && !request.pageUrl) await page.loadURL("about:blank").catch(() => {});
				},
			},
			message => {
				if (socket.isOpen) socket.send(JSON.stringify(message));
			},
			// "" = the agent let go of the debugger; the mark keeps its last action. Its mouse events move the pointer drawn
			// on the page (Orca's agent cursor); a screenshot waits until that pointer is out of the picture.
			(method, params, sessionId) => {
				if (method === "Input.dispatchMouseEvent" && !sessionId) {
					const point = mousePoint(params);
					if (point) tell("cursor", { wc: page.id, point });
				}
				const hold =
					method === "Page.captureScreenshot" || method === ""
						? Promise.race([
								shell.tell("cursor", { wc: page.id, point: null }).catch(() => {}),
								new Promise(resolve => setTimeout(resolve, CURSOR_HIDE_WAIT_MS)),
							]).then(() => {})
						: undefined;
				if (method) latest = method;
				if (!pending) {
					const wait = AGENT_ACTIVITY_MS - (Date.now() - lastPublished);
					if (wait <= 0) flushActivity();
					else pending = setTimeout(flushActivity, wait);
				}
				return hold;
			},
			// This computer's own addresses are never the host agent's to open (the Preview's rule for a host's tab); a
			// persistent profile's cookies (its sign-ins) are never the agent's to read or change.
			{
				blockLoopback: request.remote,
				persistentProfile: request.persistentProfile,
				localSocket: socket instanceof CoreRelaySocket ? socket.id : undefined,
			},
		);
		const updated = () => extension.pageUpdated();
		for (const name of ["did-navigate", "did-navigate-in-page", "page-title-updated"] as const)
			page.on(name as "did-navigate", updated);
		links.set(request.link, {
			socket,
			extension,
			page,
			release: () => {
				clearTimeout(pending);
				for (const name of ["did-navigate", "did-navigate-in-page", "page-title-updated"] as const)
					page.off(name as "did-navigate", updated);
				shell.release(page);
			},
		});
		socket.onMessage(data => extension.handle(data));
		socket.onClose(lost => {
			if (!links.has(request.link)) return;
			// The link under a host tab's agent dropped: the page stays the agent's until the panel lets it in again.
			const hold = lost && request.remote;
			end(request.link);
			tell("agent", { link: request.link, agent: null, hold });
		});
		try {
			await socket.ready;
		} catch (error) {
			end(request.link);
			throw error;
		}
		// Taken back while the relay was being reached.
		if (!links.has(request.link)) return;
		socket.send(JSON.stringify(extension.hello(`momo-preview-${randomUUID()}`)));
	};

	return {
		start,
		stop: (link: number) => end(link),
	};
}
