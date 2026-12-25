import * as http from "node:http";
import type { AddressInfo } from "node:net";
import { expect, it, onTestFinished } from "vitest";
import { ServeProxy, type ServeProxyOptions } from "./fixture/phone-serve";

/** The proxy in front of a host that answers with the cookie each request reached it with. */
async function proxied(options: ServeProxyOptions): Promise<ServeProxy> {
	const host = http.createServer((request, response) => response.end(request.headers.cookie ?? "none"));
	const listening = Promise.withResolvers<void>();
	host.listen(0, "127.0.0.1", listening.resolve);
	await listening.promise;
	const { port } = host.address() as AddressInfo;
	const proxy = await ServeProxy.start(
		{ site: "phone.example", port: String(port), prefix: "" },
		"a@example.com",
		undefined,
		options,
	);
	onTestFinished(async () => {
		await proxy.close();
		host.closeAllConnections();
		host.close();
	});
	return proxy;
}

const ask = async (proxy: ServeProxy, path: string, cookie?: string) =>
	(await fetch(`${proxy.url}${path}`, { headers: cookie ? { cookie } : {} })).text();

it("gives a media read that came with no cookie the page's, and no other request", async () => {
	const proxy = await proxied({ plainCookie: true, mediaWithoutCookies: true });
	// Nothing to give before the page itself sent one.
	expect(await ask(proxy, "/blob/clip")).toBe("none");
	expect(await ask(proxy, "/", "momo-e2e=device")).toBe("__Host-momo=device");
	expect(await ask(proxy, "/blob/clip")).toBe("__Host-momo=device");
	expect(await ask(proxy, "/api/session")).toBe("none");
	expect(proxy.requestLog()).toContain("no cookie on /blob/clip");
});

it("leaves a media read without a cookie alone where the engine sends its own", async () => {
	const proxy = await proxied({ plainCookie: true });
	await ask(proxy, "/", "momo-e2e=device");
	expect(await ask(proxy, "/blob/clip")).toBe("none");
});
