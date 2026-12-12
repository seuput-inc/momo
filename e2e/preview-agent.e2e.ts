import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect } from "@playwright/test";
import { _electron as electron } from "playwright";
import * as native from "./fixture/native-driver";
import { exitApp, fixtureOmp, openPanelView, variants } from "./harness";
import { connectRelay, fixtureSite, type PuppeteerBrowser, stockRelayInstalled, test } from "./preview-agent-fixture";

// Agent browsing in the Preview panel, end to end on stock's own pieces: the
// fake omp forwards the relay requests to the isolated installed omp; the
// app's preview joins it as the relay extension,
// and stock's puppeteer-core connects through it the way the browser tool's
// relay mode does. The user watches the banner, then takes over.
// MOMO_PREVIEW_AGENT_CAPTURES=<dir> keeps the panel captures.

const captures = process.env.MOMO_PREVIEW_AGENT_CAPTURES;

for (const [language, theme] of variants([
	["en", "light"],
	["ko", "dark"],
] as const)) {
	test(`the agent drives the visible preview through stock's relay and the user takes over (${language}-${theme})`, async ({
		relayEnv,
	}) => {
		test.skip(!stockRelayInstalled(), "needs the installed omp and its puppeteer-core");
		test.setTimeout(120_000);
		const fixture = await fixtureSite("127.0.0.1");
		const site = fixture.url;
		const profile = await fs.mkdtemp(path.join(os.tmpdir(), "omp-preview-agent-"));
		const desktop = path.join(profile, "desktop");
		const project = path.join(profile, "project");
		const agent = path.join(profile, "agent");
		const relayFile = path.join(profile, "relay.json");
		await Promise.all([fs.mkdir(desktop), fs.mkdir(project), fs.mkdir(agent)]);
		await fs.writeFile(
			path.join(desktop, "prefs.json"),
			JSON.stringify({ language, themeName: theme, firstRunComplete: true }),
		);
		const env = {
			...process.env,
			MOMO_HEADLESS: "1",
			PI_CODING_AGENT_DIR: agent,
			MOMO_OMP: await fixtureOmp(profile),
			...(await relayEnv(relayFile)),
		};
		Reflect.deleteProperty(env, "ELECTRON_RUN_AS_NODE");
		const app = await electron.launch({
			args: [
				path.resolve(process.env.MOMO_E2E_OUT ?? "out", "renderer/index.html"),
				project,
				`--user-data-dir=${desktop}`,
			],
			env,
		});
		let browser: PuppeteerBrowser | null = null;
		try {
			const page = await app.firstWindow();
			await page.waitForFunction(() => window.omp?.rpc != null);
			await expect
				.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
				.toBe("ready");
			const aside = await openPanelView(page, "preview");
			const allow = aside.getByRole("button", {
				name: language === "ko" ? "에이전트가 이 페이지를 쓰게 하기" : "Let the agent use this page",
				exact: true,
			});
			await allow.click();
			const banner = aside.locator("[data-preview-agent]");
			await expect(banner).toHaveAttribute("data-preview-agent", "waiting");
			if (captures) {
				await fs.mkdir(captures, { recursive: true });
				await aside.screenshot({
					animations: "disabled",
					path: path.join(captures, `agent-${language}-${theme}-waiting.png`),
				});
			}

			browser = await connectRelay(relayFile);
			const pages = await browser.pages();
			expect(pages).toHaveLength(1);
			const driven = pages[0];
			await driven.goto(site);
			await expect(page.locator("[data-preview-status]")).toHaveText("Agent fixture");
			await expect(banner).toHaveAttribute("data-preview-agent", "attached");
			expect(await driven.evaluate(() => document.querySelector("h1")?.textContent)).toBe("Agent fixture");
			await Promise.all([driven.waitForNavigation(), driven.click("#next")]);
			await expect(page.locator("[data-preview-status]")).toHaveText("Second page");
			await expect(
				page.getByRole("combobox", { name: language === "ko" ? "미리보기 URL" : "Preview URL" }),
			).toHaveValue(`${site}next`);
			// Stock's tab.back()/tab.forward() (puppeteer goBack/goForward) read Page.getNavigationHistory and jump to an
			// entry; the relay checks that entry's URL and lets it through.
			await driven.goBack();
			await expect(page.locator("[data-preview-status]")).toHaveText("Agent fixture");
			expect(driven.url()).toBe(site);
			await driven.goForward();
			await expect(page.locator("[data-preview-status]")).toHaveText("Second page");
			// The preview stays on the web: a file URL is refused before the page sees it.
			await expect(driven.goto("file:///etc/hosts")).rejects.toThrow(/http\(s\)/);
			// Electron's per-page debugger would answer these for the whole app (the app window included);
			// the preview refuses them before the page's debugger sees them.
			const session = await driven.createCDPSession();
			for (const [method, params] of [
				["Target.getTargets", {}],
				["Target.attachToTarget", { targetId: "app-window", flatten: true }],
				["Target.attachToBrowserTarget", {}],
				["DOM.setFileInputFiles", { files: ["/etc/hosts"] }],
				["Tracing.start", {}],
				["Input.dispatchDragEvent", { type: "drop", x: 1, y: 1, data: { items: [], files: ["/etc/hosts"] } }],
			] as const) {
				await expect(session.send(method, params), method).rejects.toThrow(/does not allow/);
			}
			await expect(
				session.send("Network.loadNetworkResource", {
					frameId: "main",
					url: "file:///etc/hosts",
					options: { disableCache: true, includeCredentials: false },
				}),
			).rejects.toThrow(/http\(s\) resources/);
			await expect(session.send("Runtime.evaluate", { expression: "1 + 1" })).resolves.toMatchObject({
				result: { value: 2 },
			});
			const security = await native
				.preview(app, p => p.title === "Second page")
				.then(p => p.evaluate("({node:typeof require,ipc:typeof window.omp})"));
			expect(security).toEqual({ node: "undefined", ipc: "undefined" });
			await expect(banner).toContainText(/Page\.|Runtime\.|Input\.|DOM\./);
			if (captures) {
				await aside.screenshot({
					animations: "disabled",
					path: path.join(captures, `agent-${language}-${theme}-driving.png`),
				});
				// Below 1000 px the side panel is a sheet and closing it ends the agent's hold; the narrowest docked width.
				await page.setViewportSize({ width: 1000, height: 900 });
				await page.screenshot({
					animations: "disabled",
					path: path.join(captures, `agent-${language}-${theme}-1000.png`),
				});
			}
			// What the agent sets on the page (here a viewport override) lasts only while it holds the page.
			const innerWidth = () =>
				native.preview(app, p => p.title === "Second page").then(p => p.evaluate("innerWidth"));
			await session.send("Emulation.setDeviceMetricsOverride", {
				width: 271,
				height: 500,
				deviceScaleFactor: 1,
				mobile: false,
			});
			expect(await innerWidth()).toBe(271);

			await banner
				.getByRole("button", { name: language === "ko" ? "직접 조작하기" : "Take over", exact: true })
				.click();
			await expect(banner).toHaveCount(0);
			const live = browser;
			await expect.poll(() => live.connected, { timeout: 10_000 }).toBe(false);
			await expect(allow).toBeVisible();
			await expect(page.locator("[data-preview-status]")).toHaveText("Second page");
			await expect.poll(innerWidth).not.toBe(271);
		} finally {
			await browser?.disconnect().catch(() => {});
			await exitApp(app);
			await fixture.close();
			await fs.rm(profile, { recursive: true, force: true });
		}
	});
}
