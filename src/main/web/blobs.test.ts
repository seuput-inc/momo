/**
 * `/blob/<token>`: Range answers, per-device tokens, expiry, and never rendering active content inline, run against the
 * real core process (the store lives in `crates/remote/src/web/blobs.rs`).
 *
 * Differences from the TypeScript suite, each forced by the move: the web server that serves `/blob/` is the core's,
 * so a node server here relays each request to the core method `web.blobs.serve` (the whole answer: status, headers,
 * body) and `fetch` reads what it wrote; `parseRange`'s cases are Rust tests (`blobs.rs`) since it is no TypeScript
 * export any more; `store.size` is the async `store.count()`, and `mediaUrl`, `release` are async.
 */

import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { core } from "../core/process";
import { BLOB_IDLE_TTL_MS, BlobStore } from "./blobs";

let dir: string;
let server: Server;
let store: BlobStore;
let clock: { now: number };
let userData: string;
let baseUrl: string;
const bytes = Buffer.from("0123456789");

beforeEach(async () => {
	dir = mkdtempSync(join(tmpdir(), "web-blobs-"));
	userData = join(dir, "user-data");
	clock = { now: 1_000_000 };
	store = new BlobStore({ userData, now: () => clock.now });
	server = createServer((req, res) => {
		const device = req.headers["x-device"];
		core()
			.call<{ status: number; headers: [string, string][] }>("web.blobs.serve", {
				userData,
				deviceId: typeof device === "string" ? device : "none",
				target: req.url ?? "",
				method: req.method,
				range: req.headers.range,
				now: clock.now,
			})
			.then(({ result, bin }) => {
				res.writeHead(result.status, Object.fromEntries(result.headers));
				res.end(bin ? Buffer.from(bin) : undefined);
			})
			.catch(error => {
				res.writeHead(500);
				res.end(String(error));
			});
	});
	await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
	baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});
afterEach(async () => {
	await new Promise<void>(resolve => {
		server.close(() => resolve());
		server.closeAllConnections();
	});
	rmSync(dir, { recursive: true, force: true });
});

const get = (url: string, headers: Record<string, string> = {}) =>
	fetch(`${baseUrl}${url}`, { headers: { "x-device": "dev1", ...headers } });

describe("BlobStore", () => {
	it("serves a file whole and by range, with the headers a browser needs", async () => {
		const file = join(dir, "clip.bin");
		writeFileSync(file, bytes);
		const url = store.addFile("dev1", { abs: file, mime: "application/octet-stream", name: "clip.bin" });
		const whole = await get(url);
		expect(whole.status).toBe(200);
		expect(Buffer.from(await whole.arrayBuffer())).toEqual(bytes);
		expect(whole.headers.get("accept-ranges")).toBe("bytes");
		expect(whole.headers.get("x-content-type-options")).toBe("nosniff");
		expect(whole.headers.get("cache-control")).toBe("private, no-store");
		const part = await get(url, { range: "bytes=2-5" });
		expect(part.status).toBe(206);
		expect(part.headers.get("content-range")).toBe("bytes 2-5/10");
		expect(await part.text()).toBe("2345");
		const tail = await get(url, { range: "bytes=-3" });
		expect(await tail.text()).toBe("789");
		const bad = await get(url, { range: "bytes=99-" });
		expect(bad.status).toBe(416);
		expect(bad.headers.get("content-range")).toBe("bytes */10");
	});

	it("serves bytes it holds, also by range", async () => {
		const url = store.addBytes("dev1", new Uint8Array(bytes), "image/png", "a.png");
		expect(await (await get(url)).text()).toBe("0123456789");
		const part = await get(url, { range: "bytes=1-2" });
		expect(part.status).toBe(206);
		expect(await part.text()).toBe("12");
	});

	it("passes a media stream's answer through, range included", async () => {
		const url = store.addMedia("dev1", {
			url: "momo-media://stream/t",
			mime: "video/webm",
			open: async range =>
				new Response(range ? "234" : "0123456789", {
					status: range ? 206 : 200,
					headers: { "content-type": "video/webm", ...(range ? { "content-range": "bytes 2-4/10" } : {}) },
				}),
		});
		const part = await get(url, { range: "bytes=2-4" });
		expect(part.status).toBe(206);
		expect(part.headers.get("content-range")).toBe("bytes 2-4/10");
		expect(await part.text()).toBe("234");
		expect(await (await get(url)).text()).toBe("0123456789");
		expect(await store.mediaUrl("dev1", url)).toBe("momo-media://stream/t");
		expect(await store.mediaUrl("dev2", url)).toBeNull();
	});

	it("answers 404 for another device's token, an unknown token and a released one", async () => {
		const url = store.addBytes("dev1", new Uint8Array(bytes), "text/plain");
		expect((await get(url, { "x-device": "dev2" })).status).toBe(404);
		expect((await get("/blob/nope")).status).toBe(404);
		expect((await get("/blob/../etc")).status).toBe(404);
		expect(await store.release("dev2", url)).toBe(false);
		expect(await store.release("dev1", url)).toBe(true);
		expect((await get(url)).status).toBe(404);
	});

	it("expires a token that sat idle for 30 minutes, and a request keeps it alive", async () => {
		const url = store.addBytes("dev1", new Uint8Array(bytes), "text/plain");
		clock.now += BLOB_IDLE_TTL_MS - 1000;
		expect((await get(url)).status).toBe(200);
		clock.now += BLOB_IDLE_TTL_MS - 1000;
		expect((await get(url)).status).toBe(200);
		clock.now += BLOB_IDLE_TTL_MS + 1;
		expect((await get(url)).status).toBe(404);
	});

	it("serves active content only as a download, and a download on request", async () => {
		for (const mime of ["text/html", "image/svg+xml", "application/xhtml+xml", "text/javascript"]) {
			const response = await get(store.addBytes("dev1", new Uint8Array(bytes), mime, "page.html"));
			expect(response.headers.get("content-disposition"), mime).toMatch(/^attachment;/);
			expect(response.headers.get("content-security-policy"), mime).toContain("sandbox");
		}
		const image = store.addBytes("dev1", new Uint8Array(bytes), "image/png", "ü.png");
		expect((await get(image)).headers.get("content-disposition")).toMatch(/^inline;/);
		const forced = await get(`${image}?dl=1`);
		expect(forced.headers.get("content-disposition")).toMatch(
			/^attachment; filename="_\.png"; filename\*=UTF-8''%C3%BC\.png/,
		);
		const marked = store.addFile("dev1", {
			abs: join(dir, "none"),
			mime: "image/png",
			name: "x.png",
			download: true,
		});
		expect((await get(marked)).status).toBe(404);
	});

	it("forgets a device's blobs and caps how many it keeps", async () => {
		for (let i = 0; i < 70; i++) store.addBytes("dev1", new Uint8Array(1), "text/plain");
		expect(await store.count()).toBe(64);
		store.addBytes("dev2", new Uint8Array(1), "text/plain");
		store.releaseDevice("dev1");
		expect(await store.count()).toBe(1);
	});
});
