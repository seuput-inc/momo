/**
 * The plugin editor's frame in real browsers (Playwright's Chromium and WebKit: WebView2's and WKWebView's engines,
 * and the paired page's), under the policies the shipped servers send. An `about:srcdoc` frame inherits the page's
 * `script-src 'self'`, which met with the frame's own policy let no script run at all; the frame is therefore its own
 * file, `PLUGIN_FRAME_URL`, answered with the frame's policy as a header. Checked here, on both engines:
 *
 * - the plugin's inline script runs in the opaque origin, gets `init` and hands `ready` and `edit` back;
 * - `fetch`, an outside picture and `window.parent.document` stay blocked, and no probe reaches a server;
 * - the page itself still refuses an inline script (`script-src 'self'` is untouched).
 *
 * The paired page runs against the real web edge (the core's, through a stand-in for `tailscale serve` that adds the
 * secret prefix and the identity headers). The desktop page is answered as `tauri-shell/src/assets.rs` answers it on
 * Windows (`http://app.localhost`): its policy and the frame's are read from that file, and the page's `<meta>` loses
 * the directives `without_meta_network_sources` strips. The parent's script plays `PluginEditorFrame`'s part (first
 * load: `page`; second: `init`; then `init` at each `ready`). A browser that is not installed
 * (`bunx playwright install chromium webkit`) skips its cases.
 */
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { type Browser, type BrowserContext, chromium, webkit } from "playwright-core";
import { afterAll, afterEach, beforeEach, describe, expect, it } from "vitest";
import { PLUGIN_FRAME_SANDBOX, PLUGIN_FRAME_URL, pluginFrameDocument } from "../../shared/plugin-ui";
import type { ClientWindow } from "./client-window";
import { WebHost } from "./web-host";

const HERE = dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const REPO = resolve(HERE, "../../..");
const LOADER = join(REPO, "src/renderer/public/plugin-frame.html");
const ASSETS_RS = readFileSync(join(REPO, "native/momo/crates/tauri-shell/src/assets.rs"), "utf8");
// See web-edge-p256.test.ts: the browsers' registry goes to the temp folder, and the host check is the installer's.
const REGISTRY = mkdtempSync(join(tmpdir(), "pw-registry-"));
process.env.PWTEST_SERVER_REGISTRY = REGISTRY;
process.env.PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS = "1";
afterAll(() => rmSync(REGISTRY, { recursive: true, force: true }));

/** The secret first path segment of serve's target, and the identity headers serve adds. */
const SECRET = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ";
const IDENTITY: Record<string, string> = { "tailscale-user-login": "me@example.com", "x-forwarded-for": "100.64.0.9" };

/** The plugin's page: an editor that answers `init` with an edit, and tries every way out it should not have. */
const PLUGIN_PAGE = `<p>plugin</p><script>
var send = function (m) { m.tag = "momo-plugin-ui"; m.v = 1; parent.postMessage(m, "*"); };
var probe = function (name, value) { send({ type: "probe", name: name, value: value }); };
addEventListener("message", function (e) {
	if (e.data && e.data.type === "init") send({ type: "edit", text: e.data.text + " edited" });
});
send({ type: "ready" });
probe("origin", String(window.origin));
fetch("__PROBE__/probe-fetch").then(function () { probe("fetch", "ran"); }, function () { probe("fetch", "blocked"); });
var img = new Image();
img.onload = function () { probe("img", "loaded"); };
img.onerror = function () { probe("img", "blocked"); };
img.src = "__PROBE__/probe-img.png";
try { probe("parentDocument", typeof window.parent.document.title); } catch (e) { probe("parentDocument", "blocked"); }
</script>`;

/** The parent's script: `PluginEditorFrame`'s part, and an inline script the page's policy must refuse. */
function harness(): string {
	return `(() => {
	const result = { messages: [], loads: 0, violations: [], inline: false };
	window.__result = result;
	document.addEventListener("securitypolicyviolation", e => result.violations.push(e.violatedDirective));
	const inline = document.createElement("script");
	inline.textContent = "window.__result.inline = true";
	document.head.appendChild(inline);
	const html = ${JSON.stringify(pluginFrameDocument(PLUGIN_PAGE))}.replaceAll("__PROBE__", location.origin);
	const frame = document.createElement("iframe");
	frame.setAttribute("sandbox", ${JSON.stringify(PLUGIN_FRAME_SANDBOX)});
	frame.src = ${JSON.stringify(PLUGIN_FRAME_URL)};
	const init = () => frame.contentWindow.postMessage({ tag: "momo-plugin-ui", v: 1, type: "init", name: "a.csvx", text: "hello", readOnly: false, theme: "dark" }, "*");
	frame.addEventListener("load", () => {
		result.loads += 1;
		if (result.loads === 1) frame.contentWindow.postMessage({ tag: "momo-plugin-ui", v: 1, type: "page", html }, "*");
		else if (result.loads === 2) init();
	});
	window.addEventListener("message", e => {
		if (e.source !== frame.contentWindow) return;
		result.messages.push(e.data);
		if (e.data && e.data.type === "ready") init();
	});
	// The script runs in the page's <head>: the frame goes into the body once there is one.
	document.addEventListener("DOMContentLoaded", () => document.body.appendChild(frame));
})();`;
}

/** The page: the shipped page's own `<meta>` policy, then the harness from `/assets/`. */
function page(meta: string): string {
	return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${meta}"><title>Momo</title><script src="/assets/harness.js"></script></head><body></body></html>`;
}

function metaPolicy(file: string): string {
	const html = readFileSync(join(REPO, "src/renderer", file), "utf8");
	const content = /http-equiv="Content-Security-Policy"\s+content="([^"]+)"/.exec(html)?.[1];
	if (!content) throw new Error(`${file} declares no Content-Security-Policy`);
	return content;
}

interface Outcome {
	messages: { type?: string; name?: string; value?: string; text?: string }[];
	loads: number;
	violations: string[];
	inline: boolean;
}

/** Opens `url` and waits until the frame answered and every probe reported. */
async function run(context: BrowserContext, url: string): Promise<Outcome> {
	const tab = await context.newPage();
	await tab.goto(url);
	await tab.waitForFunction(
		() => {
			const result = (window as unknown as { __result?: Outcome }).__result;
			const probes = new Set(result?.messages.filter(m => m.type === "probe").map(m => m.name));
			return (
				result !== undefined &&
				result.loads >= 2 &&
				result.messages.some(m => m.type === "edit") &&
				["origin", "fetch", "img", "parentDocument"].every(name => probes.has(name))
			);
		},
		null,
		{ timeout: 20_000 },
	);
	return tab.evaluate(() => (window as unknown as { __result: Outcome }).__result);
}

function expectContained(outcome: Outcome, probes: string[]): void {
	const probe = (name: string) => outcome.messages.find(m => m.type === "probe" && m.name === name)?.value;
	// (a) the plugin's inline script ran in the opaque origin, took `init` and handed `ready` and `edit` back.
	expect(outcome.messages.some(m => m.type === "ready")).toBe(true);
	expect(outcome.messages.find(m => m.type === "edit")?.text).toBe("hello edited");
	expect(probe("origin")).toBe("null");
	// (b) no network, no picture from outside, no reach into the page.
	expect(probe("fetch")).toBe("blocked");
	expect(probe("img")).toBe("blocked");
	expect(probe("parentDocument")).toBe("blocked");
	expect(probes.filter(path => path.includes("/probe-"))).toEqual([]);
	// The page written in place is the frame's second load; nothing navigated after it.
	expect(outcome.loads).toBe(2);
	// (c) the page itself still runs no inline script.
	expect(outcome.inline).toBe(false);
	expect(outcome.violations).toContain("script-src-elem");
}

async function launch(name: "chromium" | "webkit"): Promise<Browser | null> {
	try {
		return await (name === "chromium" ? chromium : webkit).launch();
	} catch {
		return null;
	}
}

describe("the desktop page (tauri-shell assets.rs, Windows origin)", () => {
	const field = (pattern: RegExp): string => {
		const found = pattern.exec(ASSETS_RS)?.[1];
		if (!found) throw new Error(`${pattern} not found in assets.rs`);
		return found;
	};
	const policy = field(/Ok\(format!\(\s*"(default-src [^"]+)"/)
		.replaceAll("{registered_media}", "http://momo-media.localhost")
		.replaceAll("{media_origin}", "")
		.replaceAll("{frame}", "http://app.localhost")
		.replaceAll("{PLUGIN_FRAME_FILE}", field(/const PLUGIN_FRAME_FILE: &str = "([^"]+)";/));
	const framePolicy = field(/const PLUGIN_FRAME_POLICY: &str = "([^"]+)";/);
	// `without_meta_network_sources`: the header speaks alone for these.
	const meta = metaPolicy("index.html")
		.split(";")
		.map(directive => directive.trim())
		.filter(
			directive => !["default-src", "connect-src", "img-src", "media-src"].includes(directive.split(/\s+/)[0] ?? ""),
		)
		.join("; ");

	it("frames only the plugin frame file, whose policy is its own", () => {
		expect(policy).toContain("frame-src http://app.localhost/plugin-frame.html;");
		expect(policy).not.toContain("frame-src 'none'");
		expect(`/${field(/const PLUGIN_FRAME_FILE: &str = "([^"]+)";/)}`).toBe(PLUGIN_FRAME_URL);
		expect(meta).toContain("script-src 'self'");
		expect(framePolicy).toMatch(/; sandbox allow-scripts$/);
	});

	for (const name of ["chromium", "webkit"] as const) {
		it(`${name}: the plugin's script runs, contained, and the page's policy holds`, {
			timeout: 60_000,
		}, async ctx => {
			const browser = await launch(name);
			if (!browser) return ctx.skip();
			const requests: string[] = [];
			try {
				const context = await browser.newContext();
				await context.route("http://app.localhost/**", route => {
					const path = new URL(route.request().url()).pathname;
					requests.push(path);
					if (path === "/")
						return route.fulfill({
							status: 200,
							headers: {
								"content-type": "text/html",
								"cache-control": "no-cache",
								"content-security-policy": policy,
							},
							body: page(meta),
						});
					if (path === "/assets/harness.js")
						return route.fulfill({ status: 200, contentType: "text/javascript", body: harness() });
					if (path === PLUGIN_FRAME_URL)
						return route.fulfill({
							status: 200,
							headers: {
								"content-type": "text/html",
								"cache-control": "no-store",
								"x-content-type-options": "nosniff",
								"content-security-policy": framePolicy,
							},
							body: readFileSync(LOADER, "utf8"),
						});
					return route.fulfill({ status: 200, contentType: "image/png", body: "x" });
				});
				expectContained(await run(context, "http://app.localhost/"), requests);
			} finally {
				await browser.close();
			}
		});
	}
});

describe("the paired page (the core's web edge)", () => {
	let staticRoot: string;
	let userData: string;
	let host: WebHost;
	let serve: http.Server;
	let origin: string;
	const requests: string[] = [];

	beforeEach(async () => {
		userData = mkdtempSync(join(tmpdir(), "plugin-frame-web-"));
		staticRoot = mkdtempSync(join(tmpdir(), "plugin-frame-static-"));
		mkdirSync(join(staticRoot, "assets"));
		writeFileSync(join(staticRoot, "web.html"), page(metaPolicy("web.html")));
		writeFileSync(join(staticRoot, "assets", "harness.js"), harness());
		copyFileSync(LOADER, join(staticRoot, "plugin-frame.html"));
		const desktop: ClientWindow = {
			webContents: { id: 1, send: () => undefined },
			isDestroyed: () => false,
			once: () => undefined,
			removeListener: () => undefined,
		};
		host = new WebHost({
			ipc: { handle: () => undefined, invoke: async () => undefined, send: () => undefined },
			userData,
			staticRoot: () => staticRoot,
			desktopWindows: () => [desktop],
			tabs: { activeTab: () => null, cwd: () => null, facts: () => null, resnapshot: () => {} },
			openMedia: async () => new Response(null, { status: 404 }),
			shell: { openPath: async () => {}, reveal: () => {}, openPageExternal: async () => {} },
			allowedUsers: () => [IDENTITY["tailscale-user-login"] ?? ""],
			confirmNewDevices: () => false,
			whois: async () => null,
			onUnpairedAuth: () => undefined,
			language: () => "en",
		});
		const { port } = await host.start({ port: 0 });
		// `tailscale serve`'s part: the browser's path under the secret prefix, with the identity headers.
		serve = http.createServer((req, res) => {
			requests.push(req.url ?? "");
			const forward = http.request(
				{
					host: "127.0.0.1",
					port,
					path: `/${SECRET}${req.url ?? "/"}`,
					method: req.method,
					headers: { ...req.headers, ...IDENTITY },
				},
				answer => {
					res.writeHead(answer.statusCode ?? 502, answer.headers);
					answer.pipe(res);
				},
			);
			forward.on("error", () => res.destroy());
			req.pipe(forward);
		});
		const { promise, resolve: listening } = Promise.withResolvers<void>();
		serve.listen(0, "127.0.0.1", () => listening());
		await promise;
		const address = serve.address();
		if (!address || typeof address === "string") throw new Error("no serve address");
		host.server.configure({ host: "127.0.0.1", publicPort: address.port, secure: false, servePrefix: SECRET });
		origin = `http://127.0.0.1:${address.port}`;
		requests.length = 0;
	});

	afterEach(async () => {
		const { promise, resolve: closed } = Promise.withResolvers<void>();
		serve.closeAllConnections();
		serve.close(() => closed());
		await promise;
		await host.stop();
		host.disposeIpc();
		rmSync(userData, { recursive: true, force: true });
		rmSync(staticRoot, { recursive: true, force: true });
	});

	it("frames only the plugin frame file, which answers with the frame's policy and may be framed by the page alone", async () => {
		const pageAnswer = await fetch(`${origin}/`);
		const pagePolicy = pageAnswer.headers.get("content-security-policy") ?? "";
		expect(pagePolicy).toContain(`frame-src ${origin}${PLUGIN_FRAME_URL};`);
		expect(pagePolicy).toContain("script-src 'self';");
		expect(pageAnswer.headers.get("x-frame-options")).toBe("DENY");
		const frame = await fetch(`${origin}${PLUGIN_FRAME_URL}`);
		expect(frame.status).toBe(200);
		expect(frame.headers.get("content-security-policy")).toMatch(
			/^default-src 'none'; script-src 'unsafe-inline';.*; sandbox allow-scripts; frame-ancestors 'self'$/,
		);
		expect(frame.headers.get("x-frame-options")).toBeNull();
		expect(frame.headers.get("cache-control")).toBe("no-store");
		expect(frame.headers.get("x-content-type-options")).toBe("nosniff");
		expect(await frame.text()).toBe(readFileSync(LOADER, "utf8"));
	});

	for (const name of ["chromium", "webkit"] as const) {
		it(`${name}: the plugin's script runs, contained, and the page's policy holds`, {
			timeout: 60_000,
		}, async ctx => {
			const browser = await launch(name);
			if (!browser) return ctx.skip();
			try {
				expectContained(await run(await browser.newContext(), `${origin}/`), requests);
			} finally {
				await browser.close();
			}
		});
	}
});
