import { describe, expect, it, vi } from "vitest";
import {
	ASSET_OUTAGE_MS,
	ASSET_RETRY_MS,
	type CacheLike,
	type CacheStorageLike,
	cacheNameFor,
	installShell,
	PRECACHE_LIMITS,
	pruneCaches,
	RUNTIME_LIMITS,
	respondToFetch,
	runtimeCacheNameFor,
	type ShellDeps,
	selectPrecache,
	trimRuntimeCache,
} from "./sw-core";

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
		for (const path of ["/api/session", "/ws", "/blob/abc", "/upload", "/healthz"]) {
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
