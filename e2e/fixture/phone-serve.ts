/**
 * A real phone page against the built app: `tailscale serve`'s part played by a loopback proxy. Serve hands a
 * tailnet request on to Momo's handler (`http://127.0.0.1:<port>/<secret>/`) with the caller's
 * `Tailscale-User-Login` and address, and the page's origin is the published `https://<site>`. The proxy does the
 * same for a browser on `http://localhost:<proxy>`: it prefixes the secret path, sets `Host`/`Origin` to the
 * site, adds the login and address, and passes WebSocket upgrades through. Its target follows the app across a
 * relaunch (`retarget`), as serve keeps the same address while the handler behind it changes.
 */
import * as http from "node:http";
import * as net from "node:net";
import { setTimeout as delay } from "node:timers/promises";
import { expect, type Page, test } from "@playwright/test";
import type { FixtureTailscale } from "./fake-tailscale-install";

/**
 * The phone's page is paired and its host answers. Not a visible title bar: a new device's first `/` renders the app
 * before `/api/session` refuses it and the page moves to `/pair` and back, so a reload, a spawn or a file pick made
 * on it meets a navigation ("Frame load interrupted", "Execution context was destroyed").
 */
export async function phonePaired(page: Page): Promise<void> {
	await expect
		.poll(
			() =>
				Promise.race([
					page
						.evaluate(async () => location.pathname === "/" && Array.isArray(await window.omp.tabs.list()))
						.catch(() => false),
					// WebKit on macOS can leave a call unanswered when the page moves on under it: ask again.
					delay(5000, false),
				]),
			{ timeout: 60_000, message: "the phone's page is paired" },
		)
		.toBe(true);
}

/** On the web, opening a session in a new window selects it on this page via the same store as the drawer. */
export async function viewPhoneSession(page: Page, cwd: string, sessionPath: string | null | undefined): Promise<void> {
	if (!sessionPath) throw new Error("Expected a saved desktop session");
	expect(await page.evaluate(args => window.omp.sessions.openInNewWindow(args), { cwd, sessionPath })).toBe(true);
	await expect
		.poll(() => page.evaluate(async () => (await window.omp.tabs.list()).find(tab => tab.active)?.sessionPath))
		.toBe(sessionPath);
	await expect(page.locator("[data-composer-input]").first()).toBeEditable({ timeout: 60_000 });
}

/**
 * Every main-frame load of the phone's page from now on (status, type, path) and each navigation, for an
 * attachment when a step meets one it did not expect. Seen on hosted runners only, in WebKit: a page that passed
 * `phonePaired` navigated once more under the next step ("Frame load interrupted", "Execution context was
 * destroyed"); the page's own reload reason (`omp.web.reload-reasons`) is added when the attachment is made.
 */
export function recordPhoneLoads(page: Page): { attach: (name: string) => Promise<void> } {
	const loads: string[] = [];
	const started = Date.now();
	page.on("response", response => {
		if (response.request().isNavigationRequest() && response.frame() === page.mainFrame())
			loads.push(
				`+${Date.now() - started}ms ${response.status()} ${response.headers()["content-type"] ?? "-"} ${new URL(response.url()).pathname}`,
			);
	});
	page.on("framenavigated", frame => {
		if (frame === page.mainFrame())
			loads.push(`+${Date.now() - started}ms navigated ${new URL(frame.url()).pathname}`);
	});
	// The worker's own steps as each page saw them (a reload for "update" right after pairing is not explained yet),
	// kept in sessionStorage so the lines of a page that reloaded survive into the next one.
	void page.addInitScript(() => {
		const container = navigator.serviceWorker;
		if (!container) return;
		let registration: ServiceWorkerRegistration | undefined;
		const note = (line: string) => {
			const lines: unknown = JSON.parse(sessionStorage.getItem("omp.test.sw-log") ?? "[]");
			const kept = Array.isArray(lines) ? lines : [];
			kept.push(
				`${Date.now()} ${location.pathname} ${line} controller=${container.controller?.state ?? "none"} waiting=${registration?.waiting?.state ?? "none"} active=${registration?.active?.state ?? "none"} sameAsWaiting=${registration?.waiting != null && registration.waiting === container.controller}`,
			);
			sessionStorage.setItem("omp.test.sw-log", JSON.stringify(kept.slice(-60)));
		};
		note("page start");
		container.addEventListener("controllerchange", () => note("controllerchange"));
		const register = container.register.bind(container);
		container.register = async (...args: Parameters<typeof register>) => {
			note(`register ${new URL(String(args[0]), location.href).pathname} scope=${args[1]?.scope}`);
			const registered = await register(...args).catch((error: unknown) => {
				note(`register rejected: ${String(error)}`);
				throw error;
			});
			registration = registered;
			note(`registered installing=${registered.installing?.state ?? "none"}`);
			const installing = registered.installing;
			installing?.addEventListener("statechange", () => note(`statechange ${installing.state}`));
			registered.addEventListener("updatefound", () => {
				const worker = registered.installing;
				note("updatefound");
				if (worker && worker !== installing)
					worker.addEventListener("statechange", () => note(`statechange ${worker.state}`));
			});
			return registered;
		};
	});
	return {
		attach: async name => {
			const read = (key: string) =>
				page
					.evaluate(item => localStorage.getItem(item) ?? sessionStorage.getItem(item), key)
					.catch(error => `unreadable: ${String(error)}`);
			const reasons = await read("omp.web.reload-reasons");
			const workerLog = await read("omp.test.sw-log");
			await test
				.info()
				.attach(name, { body: [...loads, `reload reasons: ${reasons}`, `worker: ${workerLog}`].join("\n") });
		},
	};
}

/** One of Momo's published serve handlers: its address, the loopback port it proxies to and the secret path. */
export interface ServeSite {
	site: string;
	port: string;
	prefix: string;
}

/**
 * Momo's handlers in the fake serve config (the user's own `:443` one is left out). A relaunch whose loopback
 * port differs from the last run's publishes on the next free address and leaves the old handler.
 */
export function serveSites(tailscale: FixtureTailscale): ServeSite[] {
	return Object.entries(tailscale.scenario().serve.Web ?? {}).flatMap(([site, web]) => {
		const target = web.Handlers["/"]?.Proxy;
		if (!target || site.endsWith(":443")) return [];
		const { port, pathname } = new URL(target);
		return [{ site, port, prefix: pathname.replace(/\/$/, "") }];
	});
}

/** The device cookie serve's HTTPS origin gets, and the name a `plainCookie` proxy gives it on `http://localhost`. */
const DEVICE_COOKIE = "__Host-momo";
const PLAIN_COOKIE = "momo-e2e";

/** A phone's network (e2e/web-perf.e2e.ts): every byte between the page and the app crosses it. */
export interface LinkProfile {
	/** Round trip; half of it is added each way, and one more to a new connection's first request (its handshake). */
	rttMs: number;
	downKbps: number;
	upKbps: number;
}

/** Bytes the page received and sent through the proxy, as they crossed the wire (compressed if the app compressed). */
export interface WireBytes {
	httpDown: number;
	httpRequests: number;
	wsDown: number;
	wsUp: number;
	wsFramesDown: number;
}

export interface ServeProxyOptions {
	/**
	 * WebKit drops a `Secure` cookie on `http://localhost`, so the page never stays paired: the proxy hands the
	 * page the device cookie under a plain name without `Secure` and gives the app its real name back.
	 */
	plainCookie?: boolean;
	/**
	 * Playwright's WebKit on Windows gives a `<video>`'s address to the system's media stack, which asks for it without
	 * the page's cookies: the host rightly answers 401 (run 51797437685) and nothing plays. An iPhone's WebKit, and
	 * Playwright's on macOS, send them. A `/blob/` read that comes with no cookie gets the page's here, and the log says so.
	 */
	mediaWithoutCookies?: boolean;
	/** Shape the traffic like this link (unset: loopback speed). `setLink` changes it later. */
	link?: LinkProfile;
}

/**
 * One direction of a shaped link: what is sent leaves in order, each chunk after the ones before it are through
 * (the bandwidth), and arrives half a round trip later. One timer drains the queue, so order is never lost.
 */
class LinkPipe {
	#free = 0;
	#queue: { at: number; deliver: () => void }[] = [];
	#timer: NodeJS.Timeout | undefined;

	send(link: LinkProfile, kbps: number, bytes: number, deliver: () => void, extraMs = 0): void {
		const now = performance.now();
		const start = Math.max(now, this.#free);
		this.#free = start + (bytes * 8) / kbps;
		const at = Math.max(this.#queue.at(-1)?.at ?? 0, this.#free + link.rttMs / 2 + extraMs);
		this.#queue.push({ at, deliver });
		this.#arm();
	}

	#arm(): void {
		const next = this.#queue[0];
		if (this.#timer || !next) return;
		this.#timer = setTimeout(
			() => {
				this.#timer = undefined;
				const now = performance.now();
				while (this.#queue[0] && this.#queue[0].at <= now + 0.5) this.#queue.shift()?.deliver();
				this.#arm();
			},
			Math.max(0, next.at - performance.now()),
		);
	}
}

export class ServeProxy {
	readonly #server: http.Server;
	readonly #login: string;
	readonly #address: string;
	readonly #plainCookie: boolean;
	readonly #mediaWithoutCookies: boolean;
	/** The cookies the page last sent, for its media stack's reads (`mediaWithoutCookies`). */
	#pageCookie: string | undefined;
	readonly #sockets = new Set<net.Socket>();
	readonly #down = new LinkPipe();
	readonly #up = new LinkPipe();
	/** Client connections that have sent a request already (a new one pays its handshake once). */
	readonly #warm = new WeakSet<net.Socket>();
	/** Requests held by `hold` until released: the path and when it may go. */
	readonly #holds = new Set<{ path: string; until: Promise<void> }>();
	/** The link is down (`outage`): new requests fail at once (`refuse`) or are never answered (`blackhole`). */
	#outage: "refuse" | "blackhole" | null = null;
	/** Connections a black hole swallowed: never answered, closed only with the proxy. */
	readonly #swallowed = new Set<net.Socket>();
	/** WebSockets that went silent both ways (`stallSockets`): the page still thinks them open. */
	readonly #stalled = new WeakSet<net.Socket>();
	#link: LinkProfile | undefined;
	#target: ServeSite;
	readonly bytes: WireBytes = { httpDown: 0, httpRequests: 0, wsDown: 0, wsUp: 0, wsFramesDown: 0 };
	readonly #started = Date.now();
	readonly #requests: string[] = [];

	/**
	 * Each request as this proxy saw it, oldest first (newest 200): when it came, whether the host answered and how,
	 * or whether it is still open. For a page whose navigation never completed (nightly 39510409009: WebKit's
	 * `/pair` had no response for 234 s), this says whether the request reached the proxy and the host.
	 */
	requestLog(): string {
		return this.#requests.join("\n");
	}

	/** The clock the log's `+Nms` marks are on, for placing a moment of the test among them. */
	elapsedMs(): number {
		return Date.now() - this.#started;
	}

	#note(line: string): void {
		this.#requests.push(`+${Date.now() - this.#started}ms ${line}`);
		if (this.#requests.length > 200) this.#requests.shift();
	}

	private constructor(
		server: http.Server,
		target: ServeSite,
		login: string,
		address: string,
		options: ServeProxyOptions,
	) {
		this.#server = server;
		this.#target = target;
		this.#login = login;
		this.#address = address;
		this.#plainCookie = options.plainCookie === true;
		this.#mediaWithoutCookies = options.mediaWithoutCookies === true;
		this.#link = options.link;
	}

	static async start(
		target: ServeSite,
		login: string,
		address = "100.64.0.9",
		options: ServeProxyOptions = {},
	): Promise<ServeProxy> {
		const server = http.createServer();
		const proxy = new ServeProxy(server, target, login, address, options);
		server.on("request", (req, res) => proxy.#forward(req, res));
		server.on("upgrade", (req, socket, head) => proxy.#upgrade(req, socket as net.Socket, head));
		await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
		return proxy;
	}

	/** The page's address. `localhost` is a secure context, so WebCrypto, `Secure` cookies and the worker work. */
	get url(): string {
		const address = this.#server.address();
		if (!address || typeof address === "string") throw new Error("proxy not listening");
		return `http://localhost:${address.port}`;
	}

	retarget(target: ServeSite): void {
		this.#target = target;
	}

	setLink(link: LinkProfile | undefined): void {
		this.#link = link;
	}

	/** Up the link to the app: `deliver` runs once the bytes would have arrived. */
	#sendUp(socket: net.Socket, bytes: number, deliver: () => void): void {
		const link = this.#link;
		if (!link) return deliver();
		const handshake = this.#warm.has(socket) ? 0 : link.rttMs;
		this.#warm.add(socket);
		this.#up.send(link, link.upKbps, bytes, deliver, handshake);
	}

	/** Down the link to the page. */
	#sendDown(bytes: number, deliver: () => void): void {
		const link = this.#link;
		if (!link) return deliver();
		this.#down.send(link, link.downKbps, bytes, deliver);
	}

	/** Cut every WebSocket the page has open (a network blip): the page reconnects on its own. */
	dropSockets(): void {
		for (const socket of this.#sockets) socket.destroy();
	}

	/**
	 * Every open WebSocket goes silent both ways and stays open: the page still believes it, as a phone's link that
	 * died while it slept or that moved to another network does.
	 */
	stallSockets(): void {
		for (const socket of this.#sockets) this.#stalled.add(socket);
	}

	/**
	 * Take the phone's link down until `restore`. `refuse`: every WebSocket ends and a new request or socket fails at
	 * once (no network, and the browser knows). `blackhole`: every WebSocket goes silent (`stallSockets`) and a new
	 * request or socket is never answered, not even after `restore`, as a connection opened on a dead route is not
	 * (a phone that changed networks under Tailscale).
	 */
	outage(mode: "refuse" | "blackhole"): { restore(): void } {
		if (mode === "refuse") this.dropSockets();
		else this.stallSockets();
		this.#outage = mode;
		this.#note(`link down (${mode})`);
		return {
			restore: () => {
				this.#outage = null;
				this.#note("link up");
			},
		};
	}

	/** True when the link is down and `socket`'s request must not reach the host. */
	#lost(socket: net.Socket, what: string): boolean {
		if (this.#outage === null) return false;
		this.#note(`${this.#outage === "refuse" ? "refused" : "swallowed"} ${what}`);
		if (this.#outage === "refuse") socket.destroy();
		else this.#swallowed.add(socket);
		return true;
	}

	/**
	 * Hold every request whose path is `path` here, with its body unread, until `release` (a test's way to see the
	 * page while an upload is on its way). Never hold it in the browser with `page.route`: WebKit's interception can
	 * continue a multipart request with the inspector's copy of the body, which leaves a picked file's bytes out
	 * (the host got `report.pdf` empty, 1 in about 30 under load).
	 */
	hold(path: string): { release(): void } {
		const { promise, resolve } = Promise.withResolvers<void>();
		const held = { path, until: promise };
		this.#holds.add(held);
		return {
			release: () => {
				this.#holds.delete(held);
				resolve();
			},
		};
	}

	#headers(req: http.IncomingMessage): http.OutgoingHttpHeaders {
		const headers: http.OutgoingHttpHeaders = { ...req.headers };
		headers.host = this.#target.site;
		if (headers.origin) headers.origin = `https://${this.#target.site}`;
		Reflect.deleteProperty(headers, "referer");
		headers["tailscale-user-login"] = this.#login;
		headers["x-forwarded-for"] = this.#address;
		if (this.#plainCookie && typeof headers.cookie === "string") {
			headers.cookie = headers.cookie.replaceAll(`${PLAIN_COOKIE}=`, `${DEVICE_COOKIE}=`);
		}
		if (this.#mediaWithoutCookies) {
			if (typeof headers.cookie === "string") this.#pageCookie = headers.cookie;
			else if (this.#pageCookie && req.method === "GET" && req.url?.startsWith("/blob/")) {
				headers.cookie = this.#pageCookie;
				this.#note(
					`no cookie on ${req.url} (${req.headers["user-agent"] ?? "no user agent"}): the page's was added`,
				);
			}
		}
		return headers;
	}

	#forward(req: http.IncomingMessage, res: http.ServerResponse): void {
		const pathOnly = (req.url ?? "/").split("?")[0];
		const held = [...this.#holds].filter(hold => hold.path === pathOnly).map(hold => hold.until);
		if (held.length > 0) {
			void Promise.all(held).then(() => this.#forward(req, res));
			return;
		}
		const asked = `${req.method} ${pathOnly}`;
		if (this.#lost(req.socket, asked)) return;
		this.bytes.httpRequests++;
		this.#note(`asked ${asked}`);
		res.on("close", () => {
			if (!res.writableFinished) this.#note(`closed by the page before the answer ended: ${asked}`);
		});
		this.#sendUp(req.socket, 0, () => {
			const upstream = http.request(
				{
					host: "127.0.0.1",
					port: this.#target.port,
					path: `${this.#target.prefix}${req.url ?? "/"}`,
					method: req.method,
					headers: this.#headers(req),
				},
				answer => {
					const type = answer.headers["content-type"] ?? "-";
					const encoding = answer.headers["content-encoding"] ?? "identity";
					this.#note(`host answered ${answer.statusCode} ${asked} (${type}, ${encoding})`);
					// The device cookie is `__Host-` and `Secure`; Chromium keeps it on `http://localhost`, WebKit does not.
					const cookies = answer.headers["set-cookie"];
					if (this.#plainCookie && cookies) {
						answer.headers["set-cookie"] = cookies.map(cookie =>
							cookie.replace(`${DEVICE_COOKIE}=`, `${PLAIN_COOKIE}=`).replace(/;\s*Secure/i, ""),
						);
					}
					if (!this.#link) {
						answer.on("data", (chunk: Buffer) => {
							this.bytes.httpDown += chunk.length;
						});
						res.writeHead(answer.statusCode ?? 502, answer.headers);
						answer.pipe(res);
						return;
					}
					this.#sendDown(0, () => res.writeHead(answer.statusCode ?? 502, answer.headers));
					answer.on("data", (chunk: Buffer) => {
						this.bytes.httpDown += chunk.length;
						this.#sendDown(chunk.length, () => res.write(chunk));
					});
					answer.on("end", () => this.#sendDown(0, () => res.end()));
				},
			);
			upstream.on("error", error => {
				this.#note(`host unreachable (${error.message}) ${asked}`);
				if (!res.headersSent) res.writeHead(502);
				res.end();
			});
			req.pipe(upstream);
		});
	}

	#upgrade(req: http.IncomingMessage, socket: net.Socket, head: Buffer): void {
		if (this.#lost(socket, "websocket")) return;
		this.#sockets.add(socket);
		let upstream: net.Socket | null = null;
		const end = () => {
			this.#sockets.delete(socket);
			socket.destroy();
			upstream?.destroy();
		};
		socket.on("error", end);
		socket.on("close", end);
		this.#sendUp(socket, 0, () => {
			if (socket.destroyed) return;
			const target = net.connect(Number(this.#target.port), "127.0.0.1", () => {
				const headers = this.#headers(req);
				const lines = [`${req.method} ${this.#target.prefix}${req.url ?? "/"} HTTP/1.1`];
				for (const [name, value] of Object.entries(headers)) {
					if (value === undefined) continue;
					for (const one of Array.isArray(value) ? value : [value]) lines.push(`${name}: ${one}`);
				}
				target.write(`${lines.join("\r\n")}\r\n\r\n`);
				if (head.length > 0) target.write(head);
				target.on("data", (chunk: Buffer) => {
					if (this.#stalled.has(socket)) return;
					this.bytes.wsDown += chunk.length;
					this.bytes.wsFramesDown++;
					this.#sendDown(chunk.length, () => {
						if (!socket.destroyed) socket.write(chunk);
					});
				});
				socket.on("data", (chunk: Buffer) => {
					if (this.#stalled.has(socket)) return;
					this.bytes.wsUp += chunk.length;
					this.#sendUp(socket, chunk.length, () => {
						if (!target.destroyed) target.write(chunk);
					});
				});
			});
			upstream = target;
			target.on("error", end);
			target.on("close", end);
		});
	}

	async close(): Promise<void> {
		for (const socket of this.#sockets) socket.destroy();
		for (const socket of this.#swallowed) socket.destroy();
		this.#server.closeAllConnections();
		await new Promise<void>(resolve => this.#server.close(() => resolve()));
	}
}
