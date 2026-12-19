import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";
import { chromium, expect, test } from "@playwright/test";
import { _electron as electron } from "playwright";
import type { RpcSessionState } from "../src/shared/rpc-types";
import { runtimeSelection } from "./fixture/shell-launch";
import { exitApp, openDestination, watchExternalOpens } from "./harness";

test("system omp persists settings and sessions and serves every stats route", async () => {
	test.setTimeout(180_000);
	const profile = await fs.mkdtemp(path.join(os.tmpdir(), "momo-real-core-"));
	const project = path.join(profile, "project");
	const desktop = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({
			language: "en",
			launchProfiles: {
				[project]: { noExtensions: true, noSkills: true, noRules: true },
			},
		}),
	);
	await fs.writeFile(path.join(project, "README.md"), "# Local ARM audit\n");
	// A persisted session for the restore-from-disk path, in the stock JSONL
	// format. It holds a user turn and a `!` bash run, as this credential-less
	// profile can produce: an assistant reply would name a model, and omp ≥ 18.6.3
	// refuses to open a session whose saved model it cannot restore. Written once
	// omp reports its cwd: stock refuses a session recorded elsewhere, and Windows
	// temp paths come back long-named where os.tmpdir() spells them 8.3.
	const seededSession = path.join(agent, "sessions", "seeded", "seeded-session.jsonl");
	const seedSession = async (cwd: string) => {
		await fs.mkdir(path.dirname(seededSession), { recursive: true });
		const at = new Date().toISOString();
		await fs.writeFile(
			seededSession,
			[
				{ type: "session", version: 3, id: "01a11000-0000-7000-8000-00000000seed", timestamp: at, cwd },
				{
					type: "message",
					id: "seed0001",
					parentId: null,
					timestamp: at,
					message: { role: "user", content: [{ type: "text", text: "run the audit" }], timestamp: Date.now() },
				},
				{
					type: "message",
					id: "seed0002",
					parentId: "seed0001",
					timestamp: at,
					message: {
						role: "bashExecution",
						command: "printf 'arm audit ok'",
						output: "arm audit ok",
						exitCode: 0,
						cancelled: false,
						truncated: false,
						timestamp: Date.now(),
					},
				},
			]
				.map(entry => JSON.stringify(entry))
				.join("\n")
				.concat("\n"),
		);
	};
	const env = {
		...process.env,
		PI_CODING_AGENT_DIR: agent,
		PI_CONFIG_DIR: path.relative(os.homedir(), profile),
		OMP_PROFILE: "",
		PI_PROFILE: "",
	};
	Reflect.deleteProperty(env, "ELECTRON_RUN_AS_NODE");
	Reflect.deleteProperty(env, "MOMO_OMP");
	const executablePath = process.env.MOMO_TEST_APP;
	const app = await electron.launch({
		...(executablePath ? { executablePath } : {}),
		args: [
			...(executablePath ? [] : [path.resolve(process.env.MOMO_E2E_OUT ?? "out", "renderer/index.html")]),
			project,
			`--user-data-dir=${desktop}`,
		],
		env,
	});
	const mainOutput: string[] = [];
	app.process().stdout?.on("data", (chunk: Buffer) => mainOutput.push(chunk.toString()));
	app.process().stderr?.on("data", (chunk: Buffer) => mainOutput.push(chunk.toString()));
	try {
		// Inside the try: a launch whose window never shows still leaves
		// main-process.log behind and is torn down by exitApp.
		const page = await app.firstWindow();
		const errors: string[] = [];
		page.on("pageerror", error => errors.push(error.message));
		// First run is inline in the empty main area (no dialog); it only shows on an
		// empty session, so it is dismissed where present rather than asserted.
		const dismissSetupIfPresent = async (title: string, laterLabel: string) => {
			const setup = page.getByRole("region", { name: title, exact: true });
			if ((await setup.count()) === 0) return;
			await setup.getByRole("button", { name: laterLabel, exact: true }).click();
			await expect(setup).toHaveCount(0);
		};
		// The whole payload, so a failure prints the sidecar's error message too.
		await expect
			.poll(() => page.evaluate(() => window.omp.sidecar.getStatus()), { timeout: 60_000 })
			.toMatchObject({ status: "ready" });
		// No provider in this profile (Apple's keyless on-device model does not
		// count), so the inline first-run setup takes the empty session.
		const setup = page.getByRole("region", { name: "Set up Momo", exact: true });
		// The check runs once the session is ready and reads omp's provider catalog first: on a cold hosted runner
		// that read outlasted the default 10 s once (v0.59.0's release run), so the region gets the 30 s the
		// sidecar's other real-omp waits here have.
		await expect(setup).toBeVisible({ timeout: 30_000 });
		await expect(setup.getByRole("searchbox", { name: "Search providers" })).toBeVisible();
		// The popular providers are their own group on top, each with stock's own login id, and the rest follow.
		const featured = setup.locator("[data-featured-provider]");
		// Google's card is the AI Ultra sign-in on omp 19.4.10+, the Gemini API key alone before it.
		await expect(featured).toHaveCount(4);
		expect(
			await featured.evaluateAll(items => items.map(item => item.getAttribute("data-featured-provider"))),
		).toEqual(["anthropic", "google-ai-ultra", "openai-codex", "openrouter"]);
		await expect(setup.locator('button[data-provider-connect="openai-codex"]')).toBeVisible();
		await expect(setup.locator('button[data-provider-connect="anthropic"]')).toBeVisible();
		await expect(setup.getByRole("heading", { name: "Other providers", exact: true })).toBeVisible();
		await setup.getByRole("button", { name: "Set up later", exact: true }).click();
		await expect(setup).toHaveCount(0);
		const runtime = await runtimeSelection(app, page);
		if (executablePath) {
			expect(runtime.isPackaged).toBe(true);
			expect(runtime.sidecarOverride).toBeNull();
		}
		await fs.writeFile("test-results/runtime-selection.json", JSON.stringify(runtime, null, 2));
		const evidence = await page.evaluate(
			async exportPath => {
				const rpc = window.omp.rpc;
				const before = await rpc.getState();
				const settings = await rpc.getSettings();
				const schema = await rpc.getSettingsSchema();
				const changed = await rpc.setSetting("compaction.enabled", false);
				const effective = await rpc.getState();
				const changes = await rpc.getGitChanges();
				const jobs = await rpc.getJobs();
				const shell = await rpc.bash("printf 'arm audit ok'");
				// Stock omp writes the session file only after a model reply, so a
				// bash-only session is not restorable: read and export it live.
				const transcript = await rpc.getTranscript();
				const exported = await rpc.exportHtml(exportPath);
				const saved = await rpc.getState();
				const sessionPath = saved.success && (saved.data as RpcSessionState).sessionFile;
				if (!sessionPath) throw new Error("get_state reported no session file");
				const fresh = await rpc.newSession();
				const restored = await rpc.switchSession(sessionPath);
				return {
					before,
					settings,
					schema,
					changed,
					effective,
					changes,
					jobs,
					shell,
					saved,
					fresh,
					restored,
					transcript,
					exported,
				};
			},
			path.join(profile, "audit-export.html"),
		);
		for (const response of Object.values(evidence)) expect(response.success, JSON.stringify(response)).toBe(true);
		expect(evidence.changed.data).toMatchObject({ value: false });
		expect(evidence.effective.data).toMatchObject({ autoCompactionEnabled: false });
		expect(evidence.changes.data).toMatchObject({ isRepo: false });
		await fs.writeFile("test-results/real-core-contract.json", JSON.stringify(evidence, null, 2));
		expect(JSON.stringify(evidence.transcript.data)).toContain("arm audit ok");
		// The export is a standalone page for a browser. The app's own windows load only the app origin (the shell
		// refuses a file: page: "app windows cannot load remote pages"), so the file opens in Playwright's Chromium, as
		// a person opens it from the folder.
		const browser = await chromium.launch();
		try {
			const exportPage = await browser.newPage();
			// Stock's export viewer loads marked and highlight.js from a CDN before it draws #messages
			// (export/html/template.html.txt): on a hosted runner that fetch outlasted the default 10 s (v0.89.0's release
			// run, the page still at "Loading session viewer…"), so it gets the 30 s the real-omp waits here have.
			await exportPage.goto(pathToFileURL(path.join(profile, "audit-export.html")).href);
			await expect(exportPage.locator("#messages")).toContainText("arm audit ok", { timeout: 30_000 });
			await exportPage.screenshot({
				path: "test-results/exported-session.png",
				scale: "css",
				animations: "disabled",
			});
		} finally {
			await browser.close();
		}
		await page.screenshot({ path: "test-results/04-real-core.png", scale: "css", animations: "disabled" });
		await expect(page.getByRole("dialog")).toHaveCount(0);
		const original = evidence.saved.data as RpcSessionState;
		await page.locator("textarea").first().fill("/new");
		await page.getByRole("button", { name: "Send", exact: true }).click();
		await expect
			.poll(async () => {
				const state = await page.evaluate(() => window.omp.rpc.getState());
				return state.success ? (state.data as RpcSessionState).sessionId : original.sessionId;
			})
			.not.toBe(original.sessionId);
		await expect(page.getByText("The originating session was replaced or closed.", { exact: false })).toHaveCount(0);
		await seedSession(original.cwd);
		await page.evaluate(async sessionPath => {
			const result = await window.omp.rpc.switchSession(sessionPath);
			if (!result.success) throw new Error(result.error);
			const { data } = result;
			if (data && typeof data === "object" && "cancelled" in data && data.cancelled === true) {
				throw new Error("switch_session was cancelled");
			}
		}, seededSession);
		await page.reload();
		await expect(page.locator("[data-transcript-kind]").filter({ hasText: "arm audit ok" })).toHaveCount(1);
		await dismissSetupIfPresent("Set up Momo", "Set up later");
		const artifacts = seededSession.slice(0, -6);
		await fs.mkdir(path.join(artifacts, "nested"), { recursive: true });
		await fs.writeFile(path.join(artifacts, "nested", "artifact.txt"), "session artifact");
		await fs.copyFile(seededSession, `${seededSession}.123.bak`);
		// Leave the seeded session for a new one (`/new`), then delete it through the sidebar's IPC: the stock
		// helper's `deleteSessionWithArtifacts` takes the file, its artifacts and the stale `.bak` (#11499).
		await page.locator("textarea").first().fill("/new");
		await page.getByRole("button", { name: "Send", exact: true }).click();
		await expect
			.poll(async () => {
				const state = await page.evaluate(() => window.omp.rpc.getState());
				return state.success ? (state.data as RpcSessionState).sessionFile : seededSession;
			})
			.not.toBe(seededSession);
		await page.evaluate(sessionPath => window.omp.sessions.delete(sessionPath), seededSession);
		await expect(fs.access(seededSession)).rejects.toThrow();
		await expect(fs.access(artifacts)).rejects.toThrow();
		await expect(fs.access(`${seededSession}.123.bak`)).rejects.toThrow();
		// The palette's "context" row opens Stats on This session (its "stats" row opens All sessions).
		await openDestination(page, "insights", "context");
		const stats = page.locator('section[data-destination="insights"]');
		await expect(stats).toBeVisible();
		// Stats open on This session. `/new` replaced the tab's runtime without a
		// tab switch; the page must read the new session, not refuse as the old one.
		await expect(stats.getByText("Total tokens", { exact: true })).toBeVisible({ timeout: 15000 });
		await expect(stats).not.toContainText("Couldn't load session stats");
		// The global dashboard sections live under Stats › All sessions (default scope is This session).
		await stats.getByRole("tab", { name: "Activity", exact: true }).click();
		await stats.getByRole("tab", { name: "All sessions", exact: true }).click();
		for (const label of [
			"Overview",
			"Models",
			"Providers",
			"Tools",
			"Costs",
			"Errors",
			"Frustration",
			"Gain",
			"Projects",
			"Requests",
		]) {
			await stats.locator("[data-stats-nav]").getByRole("tab", { name: label, exact: true }).click();
			await expect(stats.getByText("Loading stats…", { exact: true })).toHaveCount(0, { timeout: 30000 });
			await expect(stats).not.toContainText("Couldn't load stats", { timeout: 15000 });
			await page.screenshot({ path: `test-results/stats-${label}.png`, scale: "css", animations: "disabled" });
		}
		await page.keyboard.press("Escape");
		await page.evaluate(async () => {
			await window.omp.prefs.set("language", "ko");
		});
		await page.reload();
		// The rail's Settings is an icon, named for the language it now reads.
		await expect(page.locator('[data-sidebar-destinations] button[data-destination="settings"]')).toHaveAttribute(
			"aria-label",
			"설정",
		);
		await dismissSetupIfPresent("Momo 시작하기", "나중에 설정");
		await page.keyboard.press("ControlOrMeta+Comma");
		const settings = page.locator("[data-settings-page]");
		await expect(settings).toContainText("권한 및 보안");
		const sectionIds = await settings
			.locator("[data-settings-section]")
			.evaluateAll(elements => elements.map(element => element.getAttribute("data-settings-section") ?? ""));
		// Every section of the catalog but "devicePermissions", which only macOS has.
		expect(sectionIds).toEqual([
			"general",
			"appearance",
			"keyboard",
			"accounts",
			"orchestration",
			"agent",
			"memory",
			"tools",
			"permissions",
			"workspace",
			"schedules",
			"bots",
			"connections",
			"updates",
			"advanced",
		]);
		const content = settings.locator(".settings-content");
		const settingsPages: Array<{ page: string; text: string }> = [];
		const capture = async (name: string) => {
			await expect(content.locator(".animate-spin")).toHaveCount(0, { timeout: 30_000 });
			await expect(content).not.toContainText("Something went wrong");
			await expect(content).not.toContainText("Typo Detection (macOS)");
			await expect(content).not.toContainText("Word Autocomplete (macOS)");
			await expect(content).not.toContainText("Autocorrect (macOS)");
			settingsPages.push({ page: name, text: await content.innerText() });
			await page.screenshot({ path: `test-results/settings-${name}.png`, scale: "css", animations: "disabled" });
		};
		for (const id of sectionIds) {
			await settings.locator(`[data-settings-section="${id}"]`).click();
			await capture(id);
		}
		// Each setting belongs to one section; Other settings is only the future-schema fallback.
		await expect(settings.locator("#settings-advanced-category")).toHaveCount(0);
		await fs.writeFile("test-results/settings-pages.json", JSON.stringify(settingsPages, null, 2));
		const settingsSearch = settings.getByRole("searchbox", { name: "설정 검색" });
		await settingsSearch.fill("bash.patterns");
		await settings.getByRole("button", { name: "Bash 승인 패턴", exact: true }).click();
		const rules = settings.locator('[id="setting-bash.patterns"]');
		await expect(rules.locator("textarea")).toHaveValue("[]");
		const rule = { match: "echo audit-blocked", approval: "deny" };
		await rules.locator("textarea").fill(JSON.stringify([rule]));
		await rules.getByRole("button", { name: "적용", exact: true }).click();
		await expect
			.poll(() => page.evaluate(() => window.omp.rpc.getSettings(["bash.patterns"])))
			.toMatchObject({ success: true, data: { values: { "bash.patterns": [rule] } } });
		await rules.locator("textarea").fill("[]");
		await rules.getByRole("button", { name: "적용", exact: true }).click();
		await expect
			.poll(() => page.evaluate(() => window.omp.rpc.getSettings(["bash.patterns"])))
			.toMatchObject({ success: true, data: { values: { "bash.patterns": [] } } });
		await settings.locator('[data-settings-section="appearance"]').click();
		const themes = settings.getByRole("radiogroup", { name: "테마" });
		await expect(themes).toBeVisible();
		await page.screenshot({ path: "test-results/05-packaged-ko.png", scale: "css", animations: "disabled" });
		const backgrounds: string[] = [];
		// The Momo set in its light and its dark mode (ThemePicker: the set's card, then the mode's segment).
		await themes.locator('[data-theme-set="momo"]').click();
		await expect(themes.locator('[data-theme-set="momo"]')).toHaveAttribute("aria-checked", "true");
		for (const mode of ["light", "dark"]) {
			const segment = settings.locator(`[data-theme-mode="${mode}"]`);
			await segment.click();
			await expect(segment).toHaveAttribute("aria-checked", "true");
			backgrounds.push(
				await page.evaluate(() =>
					getComputedStyle(document.documentElement).getPropertyValue("--sc-surface-canvas"),
				),
			);
			await page.screenshot({
				path: `test-results/packaged-theme-momo-${mode}.png`,
				scale: "css",
				animations: "disabled",
			});
		}
		expect(backgrounds[0]).not.toBe(backgrounds[1]);
		await page.keyboard.press("Escape");
		// Delay the real IPC boot snapshot while the user makes a newer choice.
		await page.evaluate(() => window.omp.prefs.set("fontSize", 18));
		await page.addInitScript(() => {
			if (window !== window.top) return;
			const install = () => {
				const prefs = window.omp.prefs;
				const get = prefs.get;
				const pending = Promise.withResolvers<void>();
				Reflect.set(window, "releaseAuditPrefs", pending.resolve);
				prefs.get = async key => {
					const value = await get(key);
					if (!key) {
						Reflect.set(window, "auditPrefsRequested", true);
						await pending.promise;
					}
					return value;
				};
			};
			if (window.omp) install();
			else document.addEventListener("readystatechange", install, { once: true });
		});
		await page.reload();
		await page.waitForFunction(() => Reflect.get(window, "auditPrefsRequested") === true);
		await dismissSetupIfPresent("Momo 시작하기", "나중에 설정");
		await page.keyboard.press("ControlOrMeta+Comma");
		const freshSettings = page.locator("[data-settings-page]");
		await freshSettings.locator('[data-settings-section="appearance"]').click();
		// The Momo set's light mode: the set's card, then the mode's segment.
		await freshSettings.locator('[data-theme-set="momo"]').click();
		const freshLight = freshSettings.locator('[data-theme-mode="light"]');
		await freshLight.click();
		await expect(freshLight).toHaveAttribute("aria-checked", "true");
		const chosenBackground = await page.evaluate(() =>
			getComputedStyle(document.documentElement).getPropertyValue("--sc-surface-canvas"),
		);
		const font = freshSettings.locator("#setting-gui-fontSize select");
		const chosenFont = await font.inputValue();
		const initialSize = await page.locator("body").evaluate(body => getComputedStyle(body).fontSize);
		const otherSize = initialSize === "16px" ? "17" : "16";
		await font.selectOption(otherSize);
		await expect(page.locator("body")).toHaveCSS("font-size", `${otherSize}px`);
		await font.selectOption(chosenFont);
		await expect(page.locator("body")).toHaveCSS("font-size", initialSize);
		await page.keyboard.press("Escape");
		await page.evaluate(() => Reflect.get(window, "releaseAuditPrefs")());
		await page.evaluate(async () => {
			await window.omp.prefs.get();
			const { promise, resolve } = Promise.withResolvers<void>();
			requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
			await promise;
		});
		expect(
			await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue("--sc-surface-canvas")),
		).toBe(chosenBackground);
		await expect(page.locator("body")).toHaveCSS("font-size", initialSize);
		expect(errors).toEqual([]);
	} finally {
		await fs.writeFile("test-results/main-process.log", mainOutput.join(""));
		await exitApp(app);
		// exitApp returned once every process the app started is gone; Windows can still refuse a folder a process
		// just released for a few hundred ms.
		await fs.rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
});

// The browser sign-in on the installed omp (MOMO_TEST_APP: the packaged app),
// with no credentials and no real login: stock's loopback callback binds where
// the app spawns omp, the panel hands the default browser (recorded by the test host,
// never the in-app preview) the launch page, which redirects to the provider
// with that callback as redirect_uri. Cancel ends stock's `login` through the
// callback's denial; omp's serial command queue answers again at once and the
// code paste stock raced against the callback never becomes a chat card.
test("system omp's browser sign-in: loopback callback, default browser, cancel through the callback", async () => {
	test.setTimeout(120_000);
	const profile = await fs.mkdtemp(path.join(os.tmpdir(), "momo-real-login-"));
	const project = path.join(profile, "project");
	const desktop = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({
			language: "en",
			launchProfiles: { [project]: { noExtensions: true, noSkills: true, noRules: true } },
		}),
	);
	const env = {
		...process.env,
		PI_CODING_AGENT_DIR: agent,
		PI_CONFIG_DIR: path.relative(os.homedir(), profile),
		OMP_PROFILE: "",
		PI_PROFILE: "",
	};
	Reflect.deleteProperty(env, "ELECTRON_RUN_AS_NODE");
	Reflect.deleteProperty(env, "MOMO_OMP");
	const executablePath = process.env.MOMO_TEST_APP;
	const app = await electron.launch({
		...(executablePath ? { executablePath } : {}),
		args: [
			...(executablePath ? [] : [path.resolve(process.env.MOMO_E2E_OUT ?? "out", "renderer/index.html")]),
			project,
			`--user-data-dir=${desktop}`,
		],
		env,
	});
	try {
		const page = await app.firstWindow();
		const errors: string[] = [];
		page.on("pageerror", error => errors.push(error.message));
		const opened = await watchExternalOpens(app);
		await expect
			.poll(() => page.evaluate(() => window.omp.sidecar.getStatus()), { timeout: 60_000 })
			.toMatchObject({ status: "ready" });
		// First run is one of the two sign-in surfaces (Settings › Models the other).
		const setup = page.getByRole("region", { name: "Set up Momo", exact: true });
		await setup.getByRole("searchbox", { name: "Search providers" }).fill("Anthropic");
		// The picker is a grid of mark + name buttons (stock names it "Anthropic (Claude Pro/Max)"); the sign-in
		// panel is one block under it.
		await setup.locator('[data-provider-connect="anthropic"]').click();
		const methods = page.getByRole("dialog", { name: "How would you like to connect Claude?", exact: true });
		await methods.getByRole("button", { name: "Sign in with your subscription", exact: true }).click();
		const anthropic = setup.locator("[data-login-panel]");
		await expect(anthropic.locator("[data-login-progress]")).toHaveText("Waiting for you to finish in the browser…");
		await expect(
			anthropic.getByRole("button", { name: "Browser can't get back to Momo? Paste the code" }),
		).toBeVisible();
		await expect(page.locator("[data-prompt-card]")).toHaveCount(0);

		// A first-run browser sign-in opens the browser by itself.
		await expect.poll(opened).toHaveLength(1);
		const [launchUrl] = await opened();
		expect(launchUrl).toMatch(/^http:\/\/localhost:\d+\/launch$/);
		const launch = await fetch(launchUrl ?? "", { redirect: "manual" });
		expect(launch.status).toBe(302);
		const authorize = new URL(launch.headers.get("location") ?? "");
		expect(authorize.origin).toBe("https://claude.ai");
		const redirect = new URL(authorize.searchParams.get("redirect_uri") ?? "");
		expect(redirect.origin).toBe(new URL(launchUrl ?? "").origin);
		expect(redirect.pathname).toBe("/callback");

		await anthropic.getByRole("button", { name: "Cancel", exact: true }).click();
		await expect(anthropic.locator("[data-login-progress]")).toHaveCount(0);
		// The callback server went with the login: stock's `login` answered.
		await expect
			.poll(() =>
				fetch(launchUrl ?? "", { redirect: "manual" }).then(
					() => "listening",
					() => "closed",
				),
			)
			.toBe("closed");
		const started = Date.now();
		await page.evaluate(() => window.omp.rpc.getState());
		expect(Date.now() - started).toBeLessThan(5_000);
		await expect(page.getByText("Couldn't connect Claude")).toHaveCount(0);
		await expect(page.locator("[data-prompt-card]")).toHaveCount(0);
		expect(errors).toEqual([]);
	} finally {
		await exitApp(app);
		// As above: exitApp waited for every process the app started, and Windows can still refuse the project folder
		// (the omp's working directory) for a few hundred ms after the last of them ended.
		await fs.rm(profile, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
	}
});
