/**
 * The mobile web server's client: the core process serves HTTP and WebSocket on `127.0.0.1` (`native/momo/crates/
 * remote/src/web/`, native-rust ledger 8b): the static allowlist, the walls of every request, `/api/pair`,
 * `/api/session`, `/api/push`, `/upload`, `/blob/`, `/hooks/<id>` and the page's socket. The core reads the Mobile web policy and
 * runs approvals directly. Publication changes go to the current listener in order, with the last address sent at
 * restart. A webhook still goes to the schedule service in main. Tests can inject their own Tailscale and desktop.
 */
import type { WebPairingRequest } from "../../shared/mobile-web";
import { WEB_BUILD_META } from "../../shared/web-protocol";
import { CORE_EXITED, type CoreProcess, core } from "../core/process";
import type { WebhookCallIn, WebhookOutcome } from "../schedules";
import type { TailnetPeer } from "../tailscale/whois";
import { loadVapid } from "./vapid-store";
import type { WsRouter } from "./ws-router";

export interface RequestPolicy {
	/** The published name (`<machine>.<tailnet>.ts.net`), or `127.0.0.1` before serve is configured. */
	host: string;
	/** The port in the published address (it differs from the loopback port when serve moved to a free one). */
	publicPort: number;
	/** The page is served over HTTPS (`tailscale serve`): `Secure` cookies, `https://` origin. */
	secure: boolean;
	/**
	 * The secret first path segment of the serve handler's target. Null until serve is published: nothing is
	 * served then, and with it set only a request carrying it is.
	 */
	servePrefix: string | null;
	/**
	 * The secret this host publishes under, known before serve's handler is confirmed (a relaunched host listens a
	 * few seconds before its first serve status). Until `servePrefix` is set, a request carrying it is answered 503
	 * (come back shortly) instead of 404: serve kept forwarding to this address while the app restarted, and a page
	 * whose lazy chunk got 404 in that window gave the chunk up for good though this build has it (e2e
	 * web-no-reload: Settings opened empty after the host's update). A request without it still gets the bare 404.
	 */
	pendingPrefix?: string | null;
}

/** The app reads its live service. Test hosts can inject independent settings and Tailscale. */
export type WebAccess =
	| { nativeAccess: true }
	| {
			nativeAccess?: false;
			allowedUsers: () => readonly string[];
			confirmNewDevices: () => boolean;
			whois: (address: string) => Promise<TailnetPeer | null>;
	  };

export interface WebServerDeps {
	/** Mutable: `configure` changes the published address as Tailscale reports it; the edge reads it per request. */
	policy: RequestPolicy;
	userData: string;
	access: WebAccess;
	onPairingRequest: (request: WebPairingRequest) => void;
	/** A device was just made without asking the desktop: it is told once, with the way to block it. */
	onDeviceConnected: (device: { id: string; name: string; tailscaleLogin: string | null }) => void;
	router: WsRouter;
	/** The folder holding the built renderer's `web.html` and assets; null while there is none. */
	staticRoot: () => string | null;
	now?: (() => number) | undefined;
	/** A device authentication failed three times within a minute; told once. */
	onUnpairedAuth?: (info: { address: string }) => void;
	/** The schedule service that answers `POST /hooks/<id>`; null or absent while there is none (503). */
	hooks?: () => { webhook(call: WebhookCallIn): Promise<WebhookOutcome> } | null;
	/** Where an edge that had to start again after its core ended is noted. */
	log?: (message: string) => void;
}

/** The core's question about one request or socket (`web.ask`). */
interface EdgeAsk {
	call: number;
	host: number;
	kind: "policy" | "confirmNew" | "whois" | "hook";
	address?: string;
	id?: string;
	/** A webhook call: its bearer key (null when it carries a sender's signature), headers and body (base64). */
	bearer?: string | null;
	headers?: Record<string, string>;
	body?: string;
}

const servers = new Map<number, WebServer>();
let routed: CoreProcess | null = null;

/** The core's asks reach the server they name. */
function route(process: CoreProcess): void {
	if (routed === process) return;
	routed = process;
	process.on("web.ask", (data, _bin, generation) => {
		const ask = data as EdgeAsk;
		// The core numbers its asks from 1 at every start: only the core that asked may hear the answer.
		const answer = (result: unknown) =>
			void process.call("web.answer", { call: ask.call, result }, { generation }).catch(() => undefined);
		const server = servers.get(ask.host);
		if (!server || generation !== process.generation) return answer(null);
		server.answerAsk(ask).then(answer, error => {
			console.warn(`[web] ${ask.kind} failed: ${error instanceof Error ? error.message : String(error)}`);
			answer(null);
		});
	});
	process.on("web.pairing.requested", (data, _bin, generation) => {
		const { host, request } = data as { host: number; request: WebPairingRequest };
		if (generation === process.generation) servers.get(host)?.pairingRequested(request);
	});
	process.on("web.deviceConnected", data => {
		const { host, device } = data as {
			host: number;
			device: { id: string; name: string; tailscaleLogin: string | null };
		};
		servers.get(host)?.deviceConnected(device);
	});
	process.on("web.unpairedAuth", data => {
		const { host, address } = data as { host: number; address: string };
		servers.get(host)?.unpairedAuth(address);
	});
	process.on(CORE_EXITED, () => {
		for (const server of servers.values()) server.coreExited();
	});
}

export class WebServer {
	readonly #deps: WebServerDeps;
	readonly #id: number;
	#port: number | null = null;
	#generation = 0;
	#stopping: Promise<unknown> | null = null;
	/** The loopback port asked for at `start`, kept to start again on it after a core that ended. */
	#asked = 0;

	constructor(deps: WebServerDeps) {
		this.#deps = deps;
		this.#id = deps.router.host;
	}

	/** The loopback port while listening, else null. */
	get port(): number | null {
		return this.#port;
	}

	/** Change the address the server answers to (Tailscale reported a name, serve moved to another port). */
	configure(change: Partial<RequestPolicy>): void {
		this.#deps.policy = { ...this.#deps.policy, ...change };
		if (this.#port !== null) this.#publish();
	}

	#publish(): void {
		core().push("web.configure", { host: this.#id, address: this.#deps.policy }, undefined, this.#generation);
	}

	/** Listen on the loopback; `port` 0 picks a free one. Rejects (`EADDRINUSE`) when the port is taken. */
	async start(options: { port?: number } = {}): Promise<{ port: number }> {
		if (this.#port !== null) {
			await loadVapid(this.#deps.userData);
			if (this.#port !== null) return { port: this.#port };
		}
		if (this.#stopping) await this.#stopping;
		const process = core();
		route(process);
		servers.set(this.#id, this);
		this.#asked = options.port ?? 0;
		try {
			const address = this.#deps.policy;
			const { result, generation } = await process.call<{ port: number }>("web.start", {
				host: this.#id,
				userData: this.#deps.userData,
				address,
				nativeAccess: this.#deps.access.nativeAccess === true,
				port: this.#asked,
				staticRoot: this.#deps.staticRoot(),
				archiveNow: this.#deps.now?.(),
				buildMeta: WEB_BUILD_META,
				router: this.#deps.router.config(),
			});
			this.#deps.router.started(generation);
			this.#generation = generation;
			this.#port = result.port;
			// Replay a change that arrived during the bind, including a restart.
			if (address !== this.#deps.policy) this.#publish();
			return result;
		} catch (error) {
			servers.delete(this.#id);
			throw error;
		}
	}

	/** Pending approvals are declined, sockets close (1001, a second's grace) and the port is let go. */
	async stop(): Promise<void> {
		if (this.#port !== null) {
			this.#port = null;
			this.#stopping = core()
				.call("web.stop", { host: this.#id })
				.finally(() => {
					servers.delete(this.#id);
					this.#stopping = null;
				});
		}
		await this.#stopping;
	}

	/** One question of the edge (`web.ask`). */
	async answerAsk(ask: EdgeAsk): Promise<unknown> {
		const { access } = this.#deps;
		switch (ask.kind) {
			case "policy":
				return access.nativeAccess ? null : [...access.allowedUsers()];
			case "confirmNew":
				return access.nativeAccess || this.#stopping ? null : access.confirmNewDevices();
			case "whois":
				return access.nativeAccess ? null : access.whois(ask.address ?? "");
			case "hook": {
				const service = this.#deps.hooks?.();
				if (!service) return "unavailable";
				return service.webhook({
					id: ask.id ?? "",
					bearer: ask.bearer ?? null,
					headers: ask.headers ?? {},
					body: ask.body ?? "",
				});
			}
		}
	}

	pairingRequested(request: WebPairingRequest): void {
		if (!this.#stopping) this.#deps.onPairingRequest(request);
	}

	deviceConnected(device: { id: string; name: string; tailscaleLogin: string | null }): void {
		this.#deps.onDeviceConnected(device);
	}

	unpairedAuth(address: string): void {
		this.#deps.onUnpairedAuth?.({ address });
	}

	/** The core ended with the edge in it: its sockets are gone, and the edge listens again on the same port. */
	coreExited(): void {
		if (this.#port === null) return;
		const port = this.#port;
		this.#port = null;
		this.start({ port: this.#asked === 0 ? port : this.#asked }).catch(error =>
			this.#deps.log?.(`web: the server could not start again after the core ended: ${String(error)}`),
		);
	}
}
