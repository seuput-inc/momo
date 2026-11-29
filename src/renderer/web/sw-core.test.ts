import { describe, expect, it, type Mock, vi } from "vitest";
import type { WebPushPayload } from "../../shared/web-push";
import {
	type AppBadgeLike,
	ASSET_OUTAGE_MS,
	ASSET_RETRY_MS,
	type CacheLike,
	type CacheStorageLike,
	type ClientsLike,
	cacheNameFor,
	handleNotificationClick,
	handlePush,
	installShell,
	type NotificationLike,
	type NotificationShowOptions,
	PRECACHE_LIMITS,
	type PushRegistrationLike,
	parsePushPayload,
	pruneCaches,
	RUNTIME_LIMITS,
	respondToFetch,
	runtimeCacheNameFor,
	type ShellDeps,
	selectPrecache,
	trimRuntimeCache,
	type WindowClientLike,
} from "./sw-core";

const PAYLOAD: WebPushPayload = {
	v: 1,
	kind: "completion",
	title: "Done",
	body: "my-repo finished",
	tabId: "t1",
	tag: "t1:completion",
};

function registration(shown: NotificationLike[] = []) {
	const showNotification = vi.fn(async (_title: string, _options: NotificationShowOptions) => undefined);
	const getNotifications = vi.fn(async (filter?: { tag?: string }) =>
		shown.filter(item => filter?.tag === undefined || item.tag === filter.tag),
	);
	return {
		api: { showNotification, getNotifications } satisfies PushRegistrationLike,
		showNotification,
		getNotifications,
	};
}

function notification(tag: string, data?: unknown): NotificationLike & { close: Mock } {
	return { tag, data, close: vi.fn() };
}

describe("parsePushPayload", () => {
	it("accepts the contract shape and drops anything else", () => {
		expect(parsePushPayload(PAYLOAD)).toEqual(PAYLOAD);
		expect(parsePushPayload({ ...PAYLOAD, v: 2 })).toBeNull();
		expect(parsePushPayload({ ...PAYLOAD, kind: "other" })).toBeNull();
		expect(parsePushPayload({ ...PAYLOAD, title: 3 })).toBeNull();
		expect(parsePushPayload({ ...PAYLOAD, tabId: 3 })).toBeNull();
		expect(parsePushPayload(null)).toBeNull();
		expect(parsePushPayload("text")).toBeNull();
		expect(parsePushPayload({ ...PAYLOAD, badge: 3 })).toEqual({ ...PAYLOAD, badge: 3 });
		for (const badge of [-1, 1.5, "3", Number.NaN]) expect(parsePushPayload({ ...PAYLOAD, badge })).toBeNull();
	});
});

describe("handlePush", () => {
	it("shows the notification with tag, silent and the tab to open", async () => {
		const { api, showNotification } = registration();
		expect(await handlePush({ json: () => PAYLOAD }, api)).toBe("shown");
		expect(showNotification).toHaveBeenCalledWith("Done", {
			body: "my-repo finished",
			tag: "t1:completion",
			silent: false,
			renotify: true,
			icon: "/icons/icon-192.png",
			badge: "/icons/badge-96.png",
			data: { tabId: "t1", url: "/#/open?tab=t1" },
		});
	});

	it("shows a silent replacement without alerting again", async () => {
		const { api, showNotification } = registration();
		await handlePush({ json: () => ({ ...PAYLOAD, silent: true }) }, api);
		expect(showNotification.mock.calls[0]?.[1]).toMatchObject({ silent: true, renotify: false });
	});

	it("shows only the title when the host hides content (empty body, no tab)", async () => {
		const { api, showNotification } = registration();
		const hidden = { ...PAYLOAD, body: "", tabId: undefined };
		await handlePush({ json: () => hidden }, api);
		expect(showNotification.mock.calls[0]).toEqual([
			"Done",
			expect.objectContaining({ body: "", data: { url: "/" } }),
		]);
	});

	it("closes the notifications with the tag on `clear` and shows nothing", async () => {
		const mine = notification("t1:ask");
		const other = notification("t2:ask");
		const { api, showNotification } = registration([mine, other]);
		const clear: WebPushPayload = { v: 1, kind: "clear", title: "", body: "", tag: "t1:ask" };
		expect(await handlePush({ json: () => clear }, api)).toBe("cleared");
		expect(mine.close).toHaveBeenCalledTimes(1);
		expect(other.close).not.toHaveBeenCalled();
		expect(showNotification).not.toHaveBeenCalled();
	});

	it("ignores an unknown payload version, unreadable data and an empty push", async () => {
		const { api, showNotification } = registration();
		expect(await handlePush({ json: () => ({ ...PAYLOAD, v: 9 }) }, api)).toBe("ignored");
		expect(
			await handlePush(
				{
					json: () => {
						throw new SyntaxError("bad json");
					},
				},
				api,
			),
		).toBe("ignored");
		expect(await handlePush(null, api)).toBe("ignored");
		expect(showNotification).not.toHaveBeenCalled();
	});

	describe("the app icon's badge", () => {
		function badgeApi() {
			const setAppBadge = vi.fn(async (_count: number) => undefined);
			const clearAppBadge = vi.fn(async () => undefined);
			return { api: { setAppBadge, clearAppBadge } satisfies AppBadgeLike, setAppBadge, clearAppBadge };
		}
		const clear: WebPushPayload = { v: 1, kind: "clear", title: "", body: "", tag: "t1:ask" };

		it("sets the host's count with a shown push", async () => {
			const { api, setAppBadge, clearAppBadge } = badgeApi();
			expect(await handlePush({ json: () => ({ ...PAYLOAD, badge: 3 }) }, registration().api, api)).toBe("shown");
			expect(setAppBadge).toHaveBeenCalledWith(3);
			expect(clearAppBadge).not.toHaveBeenCalled();
		});

		it("clears it when a `clear` says nothing needs the person any more", async () => {
			const { api, setAppBadge, clearAppBadge } = badgeApi();
			expect(await handlePush({ json: () => ({ ...clear, badge: 0 }) }, registration().api, api)).toBe("cleared");
			expect(clearAppBadge).toHaveBeenCalledTimes(1);
			expect(setAppBadge).not.toHaveBeenCalled();
		});

		it("leaves the badge alone when the host sent no count", async () => {
			const { api, setAppBadge, clearAppBadge } = badgeApi();
			await handlePush({ json: () => PAYLOAD }, registration().api, api);
			await handlePush({ json: () => clear }, registration().api, api);
			expect(setAppBadge).not.toHaveBeenCalled();
			expect(clearAppBadge).not.toHaveBeenCalled();
		});

		it("still shows the notification without the Badging API or when the browser refuses the badge", async () => {
			const { api, showNotification } = registration();
			expect(await handlePush({ json: () => ({ ...PAYLOAD, badge: 2 }) }, api, {})).toBe("shown");
			const refusing: AppBadgeLike = { setAppBadge: () => Promise.reject(new DOMException("denied")) };
			expect(await handlePush({ json: () => ({ ...PAYLOAD, badge: 2 }) }, api, refusing)).toBe("shown");
			expect(showNotification).toHaveBeenCalledTimes(2);
		});
	});
});

function client(url: string, focused = false) {
	const focus = vi.fn(async () => undefined);
	const postMessage = vi.fn();
	return { api: { url, focused, focus, postMessage } satisfies WindowClientLike, focus, postMessage };
}

function clients(open: WindowClientLike[]) {
	const openWindow = vi.fn(async () => undefined);
	const matchAll = vi.fn(async () => open);
	return { api: { matchAll, openWindow } satisfies ClientsLike, openWindow, matchAll };
}

describe("handleNotificationClick", () => {
	it("focuses an open page, preferring the focused one, and tells it the tab", async () => {
		const idle = client("https://mac.tail.ts.net:47831/");
		const front = client("https://mac.tail.ts.net:47831/", true);
		const { api, openWindow, matchAll } = clients([idle.api, front.api]);
		const clicked = notification("t1:completion", { tabId: "t1", url: "/#/open?tab=t1" });
		expect(await handleNotificationClick(clicked, api)).toBe("focused");
		expect(clicked.close).toHaveBeenCalled();
		expect(matchAll).toHaveBeenCalledWith({ type: "window", includeUncontrolled: true });
		expect(front.focus).toHaveBeenCalled();
		expect(front.postMessage).toHaveBeenCalledWith({ type: "notification-click", payload: { tabId: "t1" } });
		expect(idle.focus).not.toHaveBeenCalled();
		expect(openWindow).not.toHaveBeenCalled();
	});

	it("only focuses when the notification names no tab (a batch)", async () => {
		const page = client("https://mac.tail.ts.net:47831/");
		const { api } = clients([page.api]);
		await handleNotificationClick(notification("batch", { url: "/" }), api);
		expect(page.focus).toHaveBeenCalled();
		expect(page.postMessage).not.toHaveBeenCalled();
	});

	it("opens the page at the open URL when none is open", async () => {
		const { api, openWindow } = clients([]);
		expect(await handleNotificationClick(notification("t1:ask", { tabId: "t1", url: "/#/open?tab=t1" }), api)).toBe(
			"opened",
		);
		expect(openWindow).toHaveBeenCalledWith("/#/open?tab=t1");
	});

	it("rebuilds the URL from the tab when the notification carries none", async () => {
		const { api, openWindow } = clients([]);
		await handleNotificationClick(notification("t 1", { tabId: "t 1" }), api);
		expect(openWindow).toHaveBeenCalledWith("/#/open?tab=t%201");
	});
});

describe("selectPrecache", () => {
	const entry = (url: string, size: number) => ({ url, size });

	it("keeps priority order, drops duplicates and caps the count", () => {
		const chosen = selectPrecache(
			[entry("/assets/a.js", 1), entry("/assets/b.js", 1), entry("/assets/a.js", 1), entry("/assets/c.js", 1)],
			{ maxBytes: 100, maxCount: 2 },
		);
		expect(chosen.map(item => item.url)).toEqual(["/assets/a.js", "/assets/b.js"]);
	});

	it("skips an entry that would pass the byte cap but still takes smaller ones after it", () => {
		const chosen = selectPrecache(
			[entry("/assets/a.js", 60), entry("/assets/big.js", 50), entry("/assets/s.js", 30)],
			{
				maxBytes: 100,
				maxCount: 10,
			},
		);
		expect(chosen.map(item => item.url)).toEqual(["/assets/a.js", "/assets/s.js"]);
	});

	it("has finite default limits", () => {
		expect(PRECACHE_LIMITS.maxBytes).toBeGreaterThan(0);
		expect(PRECACHE_LIMITS.maxCount).toBeGreaterThan(0);
	});
});

class FakeCache implements CacheLike {
	readonly store = new Map<string, Response>();
	async match(key: string): Promise<Response | undefined> {
		return this.store.get(key)?.clone();
	}
	async put(key: string, response: Response): Promise<void> {
		this.store.delete(key);
		this.store.set(key, response);
	}
	async keys(): Promise<readonly { url: string }[]> {
		return [...this.store.keys()].map(url => ({ url }));
	}
	async delete(key: string): Promise<boolean> {
		return this.store.delete(key);
	}
}

class FakeCaches implements CacheStorageLike {
	readonly named = new Map<string, FakeCache>();
	async open(name: string): Promise<CacheLike> {
		let cache = this.named.get(name);
		if (!cache) {
			cache = new FakeCache();
			this.named.set(name, cache);
		}
		return cache;
	}
	async keys(): Promise<string[]> {
		return [...this.named.keys()];
	}
	async delete(name: string): Promise<boolean> {
		return this.named.delete(name);
	}
}

function shellDeps(overrides: Partial<ShellDeps> = {}) {
	const caches = new FakeCaches();
	const network = vi.fn(async (url: string) => new Response(`net:${url}`, { status: 200 }));
	const deps: ShellDeps = {
		build: "b1",
		precache: [
			{ url: "/assets/web-aaa.js", size: 10 },
			{ url: "/assets/index-bbb.css", size: 10 },
		],
		caches,
		fetch: network,
		origin: "https://mac.tail.ts.net:47831",
		wait: async () => {},
		...overrides,
	};
	return { deps, caches, network };
}

const ORIGIN = "https://mac.tail.ts.net:47831";

const GET = (path: string, mode = "no-cors") => ({
	method: "GET",
	url: `https://mac.tail.ts.net:47831${path}`,
	mode,
});

describe("shell cache", () => {
	it("installs the shell page and the eager assets into this build's cache", async () => {
		const { deps, caches, network } = shellDeps();
		expect(await installShell(deps)).toEqual({ cached: 5 });
		expect([...(caches.named.get(cacheNameFor("b1"))?.store.keys() ?? [])].sort()).toEqual([
			"/",
			"/assets/index-bbb.css",
			"/assets/web-aaa.js",
			"/manifest.webmanifest",
			"/pre-paint.js",
		]);
		expect(network).toHaveBeenCalledWith("/", expect.objectContaining({ cache: "reload" }));
		// The hashed assets the page just loaded come out of the HTTP cache, not a second download.
		expect(network).toHaveBeenCalledWith("/assets/web-aaa.js", expect.objectContaining({ cache: "default" }));
	});

	it("skips a file that fails or answers an error, without failing the install", async () => {
		const { deps, caches } = shellDeps({
			fetch: async (url: string) => {
				if (url === "/assets/web-aaa.js") throw new TypeError("offline");
				if (url === "/") return new Response("login", { status: 401 });
				return new Response("ok");
			},
		});
		expect(await installShell(deps)).toEqual({ cached: 3 });
		expect([...(caches.named.get(cacheNameFor("b1"))?.store.keys() ?? [])].sort()).toEqual([
			"/assets/index-bbb.css",
			"/manifest.webmanifest",
			"/pre-paint.js",
		]);
	});

	it("deletes the shell and asset caches of other builds and nothing else", async () => {
		const { caches } = shellDeps();
		await caches.open("momo-shell-old");
		await caches.open("momo-assets-old");
		await caches.open("momo-shell-b1");
		await caches.open("momo-assets-b1");
		await caches.open("someone-elses");
		expect(await pruneCaches(caches, "b1")).toEqual(["momo-shell-old", "momo-assets-old"]);
		expect(await caches.keys()).toEqual(["momo-shell-b1", "momo-assets-b1", "someone-elses"]);
	});

	it("answers a precached hashed asset from the cache", async () => {
		const { deps, network } = shellDeps();
		await installShell(deps);
		network.mockClear();
		const hit = respondToFetch(GET("/assets/web-aaa.js"), deps);
		expect(await (await hit)?.text()).toBe("net:/assets/web-aaa.js");
		expect(network).not.toHaveBeenCalled();
	});

	// v0.38.1: a page loaded before the host updated asked for a lazy chunk the new build no longer has, and the
	// worker had left lazy chunks to the network ("Importing a module script failed." at Lazy).
	it("keeps every lazy chunk of its build as the page fetches it, and answers it from there after the host updated", async () => {
		const { deps, caches, network } = shellDeps();
		const background: Promise<unknown>[] = [];
		const first = await respondToFetch(GET("/assets/PanelViews-ccc.js"), deps, promise => background.push(promise));
		expect(await first?.text()).toBe(`net:${ORIGIN}/assets/PanelViews-ccc.js`);
		await Promise.all(background);
		expect([...(caches.named.get(runtimeCacheNameFor("b1"))?.store.keys() ?? [])]).toEqual([
			"/assets/PanelViews-ccc.js",
		]);
		// The host now runs a newer build: the old chunk is gone from it.
		network.mockResolvedValue(new Response("not found", { status: 404 }));
		const later = await respondToFetch(GET("/assets/PanelViews-ccc.js"), deps);
		expect(await later?.text()).toBe(`net:${ORIGIN}/assets/PanelViews-ccc.js`);
	});

	it("retries a failed asset fetch once, and never keeps an error or a partial answer", async () => {
		const { deps, caches, network } = shellDeps();
		network.mockRejectedValueOnce(new TypeError("Load failed"));
		const response = await respondToFetch(GET("/assets/lazy-ddd.js"), deps);
		expect(await response?.text()).toBe(`net:${ORIGIN}/assets/lazy-ddd.js`);
		expect(network).toHaveBeenCalledTimes(2);
		network.mockResolvedValue(new Response("gone", { status: 404 }));
		const missing = await respondToFetch(GET("/assets/lazy-eee.js"), deps);
		expect(missing?.status).toBe(404);
		network.mockResolvedValue(new Response("part", { status: 206 }));
		await respondToFetch(GET("/assets/media-fff.js"), deps);
		expect([...(caches.named.get(runtimeCacheNameFor("b1"))?.store.keys() ?? [])]).toEqual(["/assets/lazy-ddd.js"]);
	});

	// The host restarting (an update) or the phone between networks for a few seconds: a page's lazy import that got
	// an error then stayed failed for the page's life (a browser keeps a failed module), Settings opened empty.
	it("keeps retrying a hashed asset through a short outage (no answer or a 5xx), never through a 404", async () => {
		const waits: number[] = [];
		const { deps, network } = shellDeps({
			wait: async ms => {
				waits.push(ms);
			},
		});
		network
			.mockRejectedValueOnce(new TypeError("Load failed"))
			.mockResolvedValueOnce(new Response("down", { status: 502 }))
			.mockResolvedValueOnce(new Response("down", { status: 502 }))
			.mockRejectedValueOnce(new TypeError("Load failed"));
		const response = await respondToFetch(GET("/assets/SettingsPage-iii.js"), deps);
		expect(await response?.text()).toBe(`net:${ORIGIN}/assets/SettingsPage-iii.js`);
		expect(network).toHaveBeenCalledTimes(5);
		expect(waits.reduce((sum, ms) => sum + ms, 0)).toBeLessThanOrEqual(ASSET_OUTAGE_MS);

		network.mockClear();
		waits.length = 0;
		network.mockResolvedValue(new Response("gone", { status: 404 }));
		expect((await respondToFetch(GET("/assets/gone-jjj.js"), deps))?.status).toBe(404);
		expect(network).toHaveBeenCalledTimes(2);

		// It gives up once the outage outlasts its budget.
		network.mockClear();
		waits.length = 0;
		network.mockResolvedValue(new Response("down", { status: 503 }));
		expect((await respondToFetch(GET("/assets/never-kkk.js"), deps))?.status).toBe(503);
		expect(waits.reduce((sum, ms) => sum + ms, 0)).toBeGreaterThanOrEqual(ASSET_OUTAGE_MS - ASSET_RETRY_MS);
		expect(waits.reduce((sum, ms) => sum + ms, 0)).toBeLessThanOrEqual(ASSET_OUTAGE_MS);
	});

	it("falls back to another build's copy of the same hashed file, and rejects only when nothing has it", async () => {
		const { deps, caches, network } = shellDeps();
		await (await caches.open(runtimeCacheNameFor("older"))).put("/assets/shared-ggg.js", new Response("kept"));
		network.mockRejectedValue(new TypeError("Load failed"));
		expect(await (await respondToFetch(GET("/assets/shared-ggg.js"), deps))?.text()).toBe("kept");
		await expect(respondToFetch(GET("/assets/none-hhh.js"), deps)).rejects.toThrow("Load failed");
	});

	it("keeps the kept assets within their limits, oldest out first", async () => {
		const cache = new FakeCache();
		const sized = (bytes: number) => new Response("x", { headers: { "content-length": String(bytes) } });
		await cache.put("/assets/a.js", sized(60));
		await cache.put("/assets/b.js", sized(30));
		await cache.put("/assets/c.js", sized(30));
		expect(await trimRuntimeCache(cache, { maxBytes: 100, maxCount: 10 })).toBe(1);
		expect([...cache.store.keys()]).toEqual(["/assets/b.js", "/assets/c.js"]);
		expect(await trimRuntimeCache(cache, { maxBytes: 1000, maxCount: 1 })).toBe(1);
		expect([...cache.store.keys()]).toEqual(["/assets/c.js"]);
		expect(RUNTIME_LIMITS.maxBytes).toBeGreaterThan(PRECACHE_LIMITS.maxBytes);
	});

	it("serves a precached asset from the network when the cache lost it", async () => {
		const { deps, network } = shellDeps();
		const response = await respondToFetch(GET("/assets/web-aaa.js"), deps);
		expect(await response?.text()).toBe("net:https://mac.tail.ts.net:47831/assets/web-aaa.js");
		expect(network).toHaveBeenCalledTimes(1);
	});

	it("loads an uncached shell from the network and stores it, then serves it at once and refreshes it behind", async () => {
		const { deps, caches, network } = shellDeps();
		const first = await respondToFetch(GET("/", "navigate"), deps);
		expect(await first?.text()).toBe("net:https://mac.tail.ts.net:47831/");
		const stored = () => caches.named.get(cacheNameFor("b1"))?.store.get("/")?.clone().text();
		expect(await stored()).toBe("net:https://mac.tail.ts.net:47831/");
		network.mockResolvedValue(new Response("newer shell"));
		const background: Promise<unknown>[] = [];
		const cached = await respondToFetch(GET("/", "navigate"), deps, promise => background.push(promise));
		expect(await cached?.text()).toBe("net:https://mac.tail.ts.net:47831/");
		await Promise.all(background);
		expect(await stored()).toBe("newer shell");
		// Offline, the copy still answers and the failed refresh is swallowed.
		network.mockRejectedValue(new TypeError("offline"));
		const offline = await respondToFetch(GET("/", "navigate"), deps, promise => background.push(promise));
		expect(await offline?.text()).toBe("newer shell");
		await Promise.all(background);
	});

	it("rejects an offline shell load when nothing is cached", async () => {
		const { deps, network } = shellDeps();
		network.mockRejectedValue(new TypeError("offline"));
		await expect(respondToFetch(GET("/", "navigate"), deps)).rejects.toThrow("offline");
	});

	it("keeps the head's un-hashed files with the shell and answers them from there while the host is out of reach", async () => {
		const { deps, caches, network } = shellDeps();
		await installShell(deps);
		const store = caches.named.get(cacheNameFor("b1"))?.store;
		expect([...(store?.keys() ?? [])]).toEqual(expect.arrayContaining(["/pre-paint.js", "/manifest.webmanifest"]));
		expect(network).toHaveBeenCalledWith("/pre-paint.js", expect.objectContaining({ cache: "reload" }));
		network.mockRejectedValue(new TypeError("refused"));
		const background: Promise<unknown>[] = [];
		for (const path of ["/pre-paint.js", "/manifest.webmanifest"]) {
			const response = await respondToFetch(GET(path), deps, promise => background.push(promise));
			expect(await response?.text()).toBe(`net:${path}`);
		}
		await Promise.all(background);
	});

	it("never touches the API, the socket, blobs, uploads, other methods, other origins or other pages", () => {
		const { deps } = shellDeps();
		for (const path of ["/api/push", "/api/session", "/ws", "/blob/abc", "/upload", "/healthz"]) {
			expect(respondToFetch(GET(path, "navigate"), deps)).toBeNull();
			expect(respondToFetch(GET(path), deps)).toBeNull();
		}
		expect(respondToFetch({ ...GET("/", "navigate"), method: "POST" }, deps)).toBeNull();
		expect(respondToFetch({ method: "GET", url: "https://elsewhere.example/", mode: "navigate" }, deps)).toBeNull();
		expect(respondToFetch(GET("/pair", "navigate"), deps)).toBeNull();
		expect(respondToFetch(GET("/icons/icon-192.png"), deps)).toBeNull();
		expect(respondToFetch({ method: "GET", url: "not a url", mode: "navigate" }, deps)).toBeNull();
	});
});
