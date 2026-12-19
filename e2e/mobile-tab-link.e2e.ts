/**
 * A tab link must wait for the live tab list even with a cached strip, and the hash
 * goes once routed, so a reload later opens where the person is, not the linked tab again (web-boot.ts).
 * The built app's real web server behind the fake `tailscale serve`, WebKit as an iPhone 15.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { devices, expect, type Page, test, webkit } from "@playwright/test";
import { type ElectronApplication, _electron as electron } from "playwright";
import { fixtureTailscale } from "./fixture/fake-tailscale-install";
import { phonePaired, ServeProxy, serveSites } from "./fixture/phone-serve";
import { closeBrowser, exitApp, fixtureOmp, launchBrowser, sessionRow } from "./harness";

async function activeTab(page: Page): Promise<string | undefined> {
	return (await page.evaluate(() => window.omp.tabs.list())).find(tab => tab.active)?.tabId;
}

/**
 * Pick a tab the way a person does on a phone: its row in the drawer. Not `tabs.setActive` behind the page's back:
 * the page owns what its window shows, and its own pending switch could put the other tab back.
 */
async function pickTab(page: Page, tabId: string): Promise<void> {
	await page.getByRole("button", { name: "Open menu" }).click();
	const sidebar = page.locator("[data-drawer] .omp-session-sidebar");
	for (const fold of await sidebar.locator('[data-workspace-group] button[aria-expanded="false"]').all())
		await fold.click().catch(() => undefined);
	await (await sessionRow(page, tabId)).locator("button[data-roving-item]").click();
	await expect.poll(() => activeTab(page)).toBe(tabId);
}

/**
 * The page is paired and its host answers (`phonePaired`), then a tap, as a person's, ends the launch moment
 * (sw-update.ts `ResumeGate`), so no update or failed-chunk reload lands on the page while the test works in it.
 */
async function inUse(page: Page): Promise<void> {
	await phonePaired(page);
	await page.locator("[data-composer-input]").first().click();
}

/** The strip the next start paints first (lib/tab-snapshot.ts) holds these tabs with `active` selected. */
async function stripWritten(page: Page, tabs: string[], active: string): Promise<void> {
	// The stored strips as `{active, ids}`, so a miss prints what the page did write.
	const strips = () =>
		page.evaluate(() =>
			Object.keys(localStorage)
				.filter(key => /^omp\.snap\.\d+\.tabs\./.test(key))
				.map(key => {
					const stored = JSON.parse(localStorage.getItem(key) ?? "null") as {
						d?: { activeTabId?: string | null; tabs?: { id: string; ghost?: boolean }[] };
					} | null;
					return { active: stored?.d?.activeTabId ?? null, ids: (stored?.d?.tabs ?? []).map(tab => tab.id) };
				}),
		);
	await expect
		.poll(strips, { message: "the tab strip snapshot", timeout: 30_000 })
		.toContainEqual({ active, ids: expect.arrayContaining(tabs) });
}

test("a link opens its tab on a cold start, and the link is spent once routed", async () => {
	test.setTimeout(180_000);
	const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-session-link-")));
	const project = path.join(root, "project");
	const desktop = path.join(root, "desktop");
	const agent = path.join(root, "agent");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({ language: "en", themeName: "light", firstRunComplete: true, lastProject: project }),
	);
	const tailscale = await fixtureTailscale(root, { backendState: "Running" });
	const env: Record<string, string> = {};
	for (const [key, value] of Object.entries(process.env)) if (value !== undefined) env[key] = value;
	Object.assign(env, {
		PI_CODING_AGENT_DIR: agent,
		PI_CONFIG_DIR: path.relative(os.homedir(), root),
		OMP_PROFILE: "",
		PI_PROFILE: "",
		MOMO_OMP: await fixtureOmp(root),
		MOMO_TEST_SESSION_FILES: "1",
		...tailscale.env,
	});
	Reflect.deleteProperty(env, "ELECTRON_RUN_AS_NODE");
	let app: ElectronApplication | null = null;
	let proxy: ServeProxy | null = null;
	const browser = await launchBrowser(webkit);
	try {
		app = await electron.launch({
			args: [path.resolve(process.env.MOMO_E2E_OUT ?? "out", "renderer/index.html"), `--user-data-dir=${desktop}`],
			env,
		});
		const desk = await app.firstWindow();
		await desk.waitForFunction(() => window.omp?.rpc != null);
		await desk.evaluate(() => window.omp.mobileWeb.command({ action: "enable" }));
		await expect
			.poll(() => desk.evaluate(async () => (await window.omp.mobileWeb.getState()).phase), { timeout: 60_000 })
			.toBe("ready");
		await expect.poll(() => serveSites(tailscale).length, { timeout: 30_000 }).toBeGreaterThan(0);
		const site = serveSites(tailscale).at(-1);
		if (!site) throw new Error("serve publishes no handler");
		proxy = await ServeProxy.start(site, "seuput@example.com", undefined, { plainCookie: true });

		const context = await browser.newContext({ ...devices["iPhone 15"] });
		const phone = await context.newPage();
		await phone.goto(`${proxy.url}/`);
		await inUse(phone);
		const spawn = () =>
			phone.evaluate(async cwd => (await window.omp.tabs.spawn({ cwd, kind: "agent" }))?.tabId ?? null, project);
		// Each holds something the person typed as soon as it exists: an empty tab has no sidebar row and closes once left.
		const spawnTyped = async (title: string) => {
			const id = await spawn();
			if (!id) throw new Error("no tab");
			await expect
				.poll(() => phone.evaluate(async t => (await window.omp.tabs.list()).find(x => x.tabId === t)?.status, id))
				.toBe("ready");
			const result = await phone.evaluate(
				([tab, message]) => window.omp.rpc.commandForTab(tab, { type: "prompt", message }),
				[id, title] as const,
			);
			expect(result.success).toBe(true);
			return id;
		};
		const first = await spawnTyped("First tab");
		const linked = await spawnTyped("Linked tab");
		await expect
			.poll(() =>
				phone.evaluate(
					async ids => (await window.omp.tabs.list()).filter(t => ids.includes(t.tabId) && !t.unstarted).length,
					[first, linked],
				),
			)
			.toBe(2);
		// The session link names the saved session. The live tab id must survive the handoff.
		const linkedSession = () =>
			phone.evaluate(async id => {
				const tab = (await window.omp.tabs.list()).find(entry => entry.tabId === id);
				return (await window.omp.sessions.list("global")).find(row => row.path === tab?.sessionPath)?.id;
			}, linked);
		await expect.poll(linkedSession).toBeTruthy();
		const session = await linkedSession();
		if (!session) throw new Error("Linked session disappeared");
		await pickTab(phone, first);
		await phone.reload();
		await inUse(phone);
		await expect.poll(() => activeTab(phone)).toBe(first);
		// The strip is the next start's first frame (ghosts).
		await stripWritten(phone, [first, linked], first);
		await phone.close();

		// Open the tab link on a new page, the strip still last run's.
		const opened = await context.newPage();
		await opened.goto(`${proxy.url}/#/open?session=${encodeURIComponent(session)}`);
		await expect(opened.locator("[data-composer-input]").first()).toBeEditable({ timeout: 60_000 });
		await expect.poll(() => activeTab(opened), { timeout: 15_000 }).toBe(linked);
		await expect.poll(() => opened.evaluate(() => location.hash)).toBe("");

		// The person goes back to the first tab; a reload keeps them there.
		await inUse(opened);
		await pickTab(opened, first);
		await stripWritten(opened, [first, linked], first);
		await opened.reload();
		await inUse(opened);
		expect(await opened.evaluate(() => location.hash)).toBe("");
		await expect.poll(() => activeTab(opened)).toBe(first);
	} finally {
		await closeBrowser(browser).catch(() => undefined);
		await proxy?.close().catch(() => undefined);
		if (app) await exitApp(app).catch(() => undefined);
		await fs.rm(root, { recursive: true, force: true }).catch(() => undefined);
	}
});
