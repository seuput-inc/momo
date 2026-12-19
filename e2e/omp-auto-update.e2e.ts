/**
 * omp updates, end to end, with the fixture omp's `update --check` and a fake installer (`MOMO_TEST_OMP_UPDATES=1`,
 * `MOMO_TEST_INSTALLER`; both are needed for a test launch to check at all). The check runs on the fixture omp with
 * that omp's folder first on PATH and reports a newer release (`MOMO_TEST_LATEST_OMP`) than the fixture (`FLOOR`,
 * the minimum, at or below the omp this release was tested with). A pass nobody asked for moves omp only to the exact
 * tested omp (`tools/omp/mod.rs` `pinned_target`, R2-P1-15; never past the registry's latest, so `NEWER` below the
 * tested omp is held too), so a newer release is held whatever the hidden pref `ompFollowVerified`
 * says (`untested` within the tested major, `untested-major` above it): nothing installs on its own, Settings says why,
 * and "Update now" installs it, by name where Bun owns the omp (`bun-global`), through stock's `omp update` where
 * nothing does. Once the installer reports the new
 * version, main re-detects omp, restarts the idle tab on it (the boot log shows the floor then the newer one) with its
 * draft, shows one "omp updated to …" toast, and the restarted bridge's capabilities probe names a feature the new omp
 * lacks; gui-runtime.jsonl says who did what. Stock's own `update.auto` (`MOMO_TEST_STOCK_CONFIG`) is turned off
 * while the pref and the switch are on and given back when the switch goes off; without the pref stock's config file
 * stays byte for byte as it was.
 */
import { readFileSync } from "node:fs";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, type Page, test } from "@playwright/test";
import type { ElectronApplication } from "playwright";
import { en } from "../src/renderer/locales/en";
import { writeFakeOmp } from "./fixture/test-fake-omp";
import { FIXTURE_MIN_OMP_VERSION as FLOOR, FIXTURE_NEWER_OMP_VERSION as NEWER } from "./fixture/version";
import { exitApp, fixtureOmp, launchApp, pressShortcutUntilVisible } from "./harness";

/** A release a major above the tested omp. */
const UNTESTED_MAJOR = "99.0.0";
/** The omp this release was tested with (`src/shared/omp-tested.json`). */
const TESTED: string = JSON.parse(
	readFileSync(path.join(import.meta.dirname, "../src/shared/omp-tested.json"), "utf8"),
).version;
/** The hidden pref under which Momo takes stock's own `update.auto` (desktop-prefs.ts `OMP_FOLLOW_VERIFIED_PREF`). */
const FOLLOW = { ompFollowVerified: true };

/**
 * The fake installer: logs each call; an omp install (`bun-global` for the Bun-owned fixture, `omp-update` for one no
 * package manager owns) waits for the test's `go` file, then "installs" the launch's newest omp.
 */
const INSTALLER = `
import { appendFileSync, existsSync, writeFileSync } from "node:fs";
import { join } from "node:path";
const [item, method] = process.argv.slice(2);
const dir = process.env.MOMO_FAKE_INSTALLER_DIR;
appendFileSync(join(dir, "installs.log"), item + " " + method + "\\n");
if (item === "omp" && (method === "omp-update" || method === "bun-global")) {
	while (!existsSync(join(dir, "go"))) await Bun.sleep(25);
	writeFileSync(process.env.MOMO_FAKE_VERSION_FILE, process.env.MOMO_FAKE_NEW_VERSION);
	console.log("Updated to " + process.env.MOMO_FAKE_NEW_VERSION);
} else {
	console.log("fake " + item + " install");
}
`;

/** The warning for one optional feature the newer omp no longer serves, as the toast words it. */
const GOAL_BUDGET_WARNING = (en["bridgeHealth.unsupportedOptional"] ?? "")
	.replace("{version}", NEWER)
	.replace("{features}", en["bridgeHealth.feature.goalBudget"] ?? "");

const DRAFT = "a draft that must survive the omp restart";

interface Launched {
	app: ElectronApplication;
	page: Page;
	root: string;
	errors: string[];
	/** The fixture omp Momo runs. */
	omp: string;
}

/** One line per `omp update --check` main ran: the first PATH entry it gave the check. */
async function checks(launched: Launched): Promise<string[]> {
	const log = await fs.readFile(path.join(launched.root, "update-checks.log"), "utf8").catch(() => "");
	return log.split("\n").filter(Boolean);
}

/** The `omp-update` lines of gui-runtime.jsonl, in order: each step and the path that started it (`checked launch`). */
async function updateLog(launched: Launched): Promise<string[]> {
	const log = await fs
		.readFile(path.join(launched.root, "desktop", "logs", "gui-runtime.jsonl"), "utf8")
		.catch(() => "");
	return log
		.split("\n")
		.filter(Boolean)
		.map(line => JSON.parse(line) as { source?: string; message?: string; details?: { path?: string } })
		.filter(entry => entry.source === "omp-update")
		.map(entry => `${entry.message} ${entry.details?.path}`);
}

interface LaunchOptions {
	/** What the fixture omp's `update --check` calls the newest release, and what the fake installer installs. */
	latest?: string;
	/** Stock's global config (`update.auto`); absent: no config file. */
	stockConfig?: Record<string, boolean>;
	/**
	 * The fixture omp sits in a Bun root (`<root>/install/global/node_modules/@oh-my-pi/pi-coding-agent`), so a pass
	 * person's "Update now" installs a named version there (`bun-global`); default true. Without it no package manager
	 * owns the omp: "Update now" moves it through stock's `omp update`.
	 */
	bunOwned?: boolean;
}

async function launch(name: string, prefs: Record<string, unknown>, options: LaunchOptions = {}): Promise<Launched> {
	const latest = options.latest ?? NEWER;
	const root = await fs.mkdtemp(path.join(os.tmpdir(), `momo-update-${name}-`));
	const project = path.join(root, "project");
	const desktop = path.join(root, "desktop");
	const agent = path.join(root, "agent");
	const installerDir = path.join(root, "installer");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent), fs.mkdir(installerDir)]);
	const stockConfig = path.join(root, "stock-config.json");
	if (options.stockConfig) await fs.writeFile(stockConfig, JSON.stringify(options.stockConfig));
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({ firstRunComplete: true, language: "en", ...prefs }),
	);
	const omp = await fixtureOmp(root);
	if (options.bunOwned ?? true) {
		// `ompBunRoot`: the folder above the launcher's holds Bun's global install of the package.
		const pkg = path.join(
			path.dirname(path.dirname(omp)),
			"install",
			"global",
			"node_modules",
			"@oh-my-pi",
			"pi-coding-agent",
		);
		await fs.mkdir(pkg, { recursive: true });
		await fs.writeFile(
			path.join(pkg, "package.json"),
			JSON.stringify({ name: "@oh-my-pi/pi-coding-agent", version: FLOOR }),
		);
	}
	const installer = await writeFakeOmp(installerDir, INSTALLER);
	const app = await launchApp({
		project,
		desktop,
		agent,
		profile: root,
		env: {
			MOMO_OMP: omp,
			MOMO_TEST_INSTALLER: installer,
			MOMO_TEST_OMP_UPDATES: "1",
			MOMO_TEST_STOCK_CONFIG: stockConfig,
			MOMO_TEST_LATEST_OMP: latest,
			MOMO_FAKE_NEW_VERSION: latest,
			MOMO_TEST_UPDATE_CHECK_LOG: path.join(root, "update-checks.log"),
			MOMO_TEST_VERSION_FILE: path.join(root, "omp-version"),
			MOMO_TEST_BOOT_LOG: path.join(root, "boots.log"),
			MOMO_TEST_UNAVAILABLE_AFTER_UPDATE: "goalBudget",
			MOMO_FAKE_INSTALLER_DIR: installerDir,
			MOMO_FAKE_VERSION_FILE: path.join(root, "omp-version"),
		},
	});
	const page = await app.firstWindow();
	const errors: string[] = [];
	page.on("pageerror", error => errors.push(error.message));
	await page.setViewportSize({ width: 1280, height: 860 });
	await page.waitForFunction(() => window.omp?.rpc != null);
	return { app, page, root, errors, omp };
}

/** Quit the app; `afterQuit` runs before its temp folder goes. */
async function close(launched: Launched, afterQuit?: () => Promise<void>): Promise<void> {
	await exitApp(launched.app);
	try {
		await afterQuit?.();
	} finally {
		await fs.rm(launched.root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
}

const sidecarStatus = (page: Page) => page.evaluate(async () => (await window.omp.sidecar.getStatus()).status);
const updatePhase = (page: Page) => page.evaluate(async () => (await window.omp.ompUpdate.getState()).phase);

async function boots(launched: Launched): Promise<string[]> {
	const log = await fs.readFile(path.join(launched.root, "boots.log"), "utf8").catch(() => "");
	return log.split("\n").filter(Boolean);
}

async function installs(launched: Launched): Promise<string[]> {
	const log = await fs.readFile(path.join(launched.root, "installer", "installs.log"), "utf8").catch(() => "");
	return log.split("\n").filter(line => line.startsWith("omp "));
}

async function releaseInstaller(launched: Launched): Promise<void> {
	await fs.writeFile(path.join(launched.root, "installer", "go"), "");
}

/** After "go": one toast, the idle tab restarted on `NEWER`, its draft kept, the probe's warning, the state in Settings. */
async function expectUpdated(launched: Launched): Promise<void> {
	const { page } = launched;
	await expect(page.getByText(`omp updated to ${NEWER}`)).toBeVisible({ timeout: 30_000 });
	await expect.poll(() => boots(launched), { timeout: 30_000 }).toEqual([FLOOR, NEWER]);
	await expect.poll(() => sidecarStatus(page), { timeout: 30_000 }).toBe("ready");
	await expect(page.locator(".omp-composer-input").first()).toHaveValue(DRAFT);
	// The restarted bridge answered the capabilities probe for the newer omp; goalBudget is missing there.
	await expect(page.getByText(GOAL_BUDGET_WARNING)).toBeVisible({
		timeout: 30_000,
	});
	// Bun's root owns the fixture, so the unasked pass installed the version it picked, by name, never `omp update`.
	expect(await installs(launched)).toEqual(["omp bun-global"]);
	// Every check (main's, and Settings' on the tab) ran with this omp's folder first on PATH: stock's
	// `omp update` resolves `$which("omp")`, so that is the install it checked and would update.
	const ran = await checks(launched);
	expect(ran.length).toBeGreaterThan(0);
	expect(new Set(ran)).toEqual(new Set([path.dirname(launched.omp)]));
	// A check that starts right after the restart may still run here; the state it settles to is what counts.
	await expect
		.poll(() => page.evaluate(() => window.omp.ompUpdate.getState()), { timeout: 30_000 })
		.toMatchObject({
			phase: "idle",
			installed: NEWER,
			latest: NEWER,
			updatedTo: NEWER,
			failure: null,
		});
	expect(launched.errors).toEqual([]);
}

/** "Update now" without waiting for the pass it starts (it ends after the installer, which waits for `go`). */
async function askUpdate(page: Page): Promise<void> {
	await page.evaluate(() => {
		void window.omp.ompUpdate.now();
	});
}

/** Settings › Updates & about › This computer. */
async function openUpdates(page: Page) {
	const settings = page.locator("[data-settings-page]");
	if (!(await settings.isVisible())) await pressShortcutUntilVisible(page, "ControlOrMeta+Comma", settings);
	await settings.locator('[data-settings-section="updates"]').click();
	return settings;
}

test("a newer untested omp waits for Update now; the idle tab restarts on it with its draft, and the probe runs again", async () => {
	test.setTimeout(120_000);
	const launched = await launch("auto", {});
	try {
		const { page } = launched;
		const state = () => page.evaluate(() => window.omp.ompUpdate.getState());
		await expect.poll(() => sidecarStatus(page), { timeout: 30_000 }).toBe("ready");
		await page.locator(".omp-composer-input").first().fill(DRAFT);
		// Nobody clicked: the launch check found a release newer than the tested omp and held it, installing nothing.
		await expect.poll(state, { timeout: 30_000 }).toMatchObject({
			phase: "idle",
			installed: FLOOR,
			latest: NEWER,
			tested: TESTED,
			held: { version: NEWER, reason: "untested" },
			updatedTo: null,
			failure: null,
		});
		expect((await state()).verified).toBeUndefined();
		expect(await installs(launched)).toEqual([]);
		expect(await boots(launched)).toEqual([FLOOR]);
		// The person's ask (Settings' Update now, through the same call): Bun's root owns the fixture, so it installs the
		// newer release there by name, and the installer waits for `go` without touching the running tab.
		await askUpdate(page);
		await expect.poll(() => installs(launched), { timeout: 30_000 }).toEqual(["omp bun-global"]);
		expect(await boots(launched)).toEqual([FLOOR]);
		expect(await sidecarStatus(page)).toBe("ready");
		await releaseInstaller(launched);
		await expectUpdated(launched);
		expect((await state()).held).toBeNull();
		expect((await updateLog(launched)).slice(0, 5)).toEqual([
			"checked launch",
			"held launch",
			"checked manual",
			"started manual",
			"finished manual",
		]);
		// Settings: the switch is on, omp's row names the new version, and no status or held line speaks while omp is
		// current.
		const settings = await openUpdates(page);
		await expect(settings.locator("#setting-gui-toolsAutoUpdate [role='switch']")).toHaveAttribute(
			"aria-checked",
			"true",
		);
		const ompRow = settings.locator('[data-setup-item="omp"]');
		await expect(ompRow).toContainText(NEWER);
		await expect(ompRow.getByTestId("omp-update-now")).toBeVisible();
		await expect(settings.getByTestId("omp-update-status")).toHaveCount(0);
		await expect(settings.getByTestId("omp-update-held")).toHaveCount(0);
		// On a local tab "This computer" is the only place that updates omp: no second omp row above it.
		await expect(settings.getByText("The omp CLI installed on this system", { exact: false })).toHaveCount(0);
	} finally {
		await close(launched);
	}
});

test("under the hidden pref an untested major still waits: Settings says why, Update now installs it; stock's own update is taken and given back", async () => {
	test.setTimeout(120_000);
	// No package manager owns this omp: a person's "Update now" moves it through stock's `omp update`.
	const launched = await launch("held", FOLLOW, {
		latest: UNTESTED_MAJOR,
		stockConfig: { "update.auto": true },
		bunOwned: false,
	});
	try {
		const { page } = launched;
		const state = () => page.evaluate(() => window.omp.ompUpdate.getState());
		const stockAuto = async () =>
			JSON.parse(await fs.readFile(path.join(launched.root, "stock-config.json"), "utf8"))["update.auto"];
		await expect.poll(() => sidecarStatus(page), { timeout: 30_000 }).toBe("ready");
		// The launch check found the untested release and left it alone: no installer ran, the tab keeps its omp. Above a
		// floor below the tested omp the pass would bring it to the tested omp, which an omp no package manager owns
		// never gets unasked (`skipped`, `no-install`).
		await expect.poll(state, { timeout: 30_000 }).toMatchObject({
			phase: "idle",
			installed: FLOOR,
			latest: UNTESTED_MAJOR,
			held: { version: UNTESTED_MAJOR, reason: "untested-major" },
			updatedTo: null,
			failure: null,
		});
		expect((await state()).verified).toBeUndefined();
		expect(await installs(launched)).toEqual([]);
		expect(await boots(launched)).toEqual([FLOOR]);
		// Momo is the one owner of omp updates: stock's own background update went off.
		await expect.poll(stockAuto, { timeout: 30_000 }).toBe(false);
		await expect.poll(async () => (await state()).stockAutoTaken, { timeout: 30_000 }).toBe(true);
		// Settings › Updates & about › This computer: omp's row says what is held and why, and keeps Update now.
		const settings = await openUpdates(page);
		// The CLI tools list repeats the held line on its own omp row (#292).
		const held = settings.locator('[data-setup-item="omp"]').getByTestId("omp-update-held");
		await expect(held).toContainText(`omp ${UNTESTED_MAJOR} is available`);
		await expect(held).toContainText(`tested with omp ${TESTED}`);
		await expect(settings.getByTestId("omp-update-status")).toHaveCount(0);
		await expect(settings.getByTestId("omp-stock-auto-taken")).toBeVisible();
		// The person's click is the ask: the same update now runs.
		await settings.locator('[data-setup-item="omp"]').getByTestId("omp-update-now").click();
		await expect.poll(() => installs(launched), { timeout: 30_000 }).toEqual(["omp omp-update"]);
		await releaseInstaller(launched);
		await expect.poll(state, { timeout: 30_000 }).toMatchObject({
			phase: "idle",
			installed: UNTESTED_MAJOR,
			updatedTo: UNTESTED_MAJOR,
			held: null,
			failure: null,
		});
		await expect.poll(() => boots(launched), { timeout: 30_000 }).toEqual([FLOOR, UNTESTED_MAJOR]);
		await expect(held).toHaveCount(0);
		// Who installed what: the launch's check held it, the person's pass installed it (a later repair check may
		// follow). The stock take-over writes its own lines to the same log, at whatever moment its `omp config` calls
		// answer. While the floor is below the tested omp, the launch's pass also named the tested omp and skipped it.
		const passes = (await updateLog(launched)).filter(line => !line.startsWith("stock-auto"));
		const launchPass = FLOOR === TESTED ? [] : ["started launch", "skipped launch"];
		expect(passes.slice(0, 5 + launchPass.length)).toEqual([
			"checked launch",
			"held launch",
			...launchPass,
			"checked manual",
			"started manual",
			"finished manual",
		]);
		expect(await updateLog(launched)).toContain("stock-auto-taken undefined");
		// Turning "Keep tools up to date" off gives stock's own update back (Settings again: the update restarted the tab).
		await openUpdates(page);
		await settings.locator("#setting-gui-toolsAutoUpdate [role='switch']").click();
		await expect.poll(stockAuto, { timeout: 30_000 }).toBe(true);
		await expect(settings.getByTestId("omp-stock-auto-taken")).toHaveCount(0);
		await expect.poll(() => updateLog(launched), { timeout: 30_000 }).toContain("stock-auto-given-back undefined");
	} finally {
		await close(launched);
	}
});

test("without the hidden pref (an upgrade from 0.135.0) a newer untested omp is held, nothing installs on its own, and stock's config is never touched", async () => {
	test.setTimeout(120_000);
	const launched = await launch("off", {}, { stockConfig: { "update.auto": true } });
	const config = path.join(launched.root, "stock-config.json");
	const before = await fs.readFile(config);
	try {
		const { page } = launched;
		const state = () => page.evaluate(() => window.omp.ompUpdate.getState());
		await expect.poll(() => sidecarStatus(page), { timeout: 30_000 }).toBe("ready");
		// A newer minor of the tested major is no exception: only the exact tested omp installs unasked.
		await expect.poll(state, { timeout: 30_000 }).toMatchObject({
			phase: "idle",
			installed: FLOOR,
			latest: NEWER,
			held: { version: NEWER, reason: "untested" },
			updatedTo: null,
			failure: null,
			stockAutoTaken: false,
		});
		expect((await state()).verified).toBeUndefined();
		expect(await installs(launched)).toEqual([]);
		expect(await boots(launched)).toEqual([FLOOR]);
		const log = await updateLog(launched);
		expect(log.slice(0, 2)).toEqual(["checked launch", "held launch"]);
		expect(log.filter(line => line.startsWith("started") || line.startsWith("stock-auto"))).toEqual([]);
	} finally {
		// Byte for byte, after the app has quit too.
		await close(launched, async () => {
			expect((await fs.readFile(config)).equals(before)).toBe(true);
		});
	}
});

/** Opt-in captures (`MOMO_OMP_UPDATE_CAPTURES=<dir>`): the updating row, the updated toast and Settings' omp rows. */
const CAPTURES = process.env.MOMO_OMP_UPDATE_CAPTURES ?? "";
for (const [language, themeName] of [
	["en", "light"],
	["ko", "dark"],
] as const)
	test(`omp update captures (${language} ${themeName})`, async () => {
		test.skip(!CAPTURES, "MOMO_OMP_UPDATE_CAPTURES=<dir> captures the update surfaces");
		test.setTimeout(120_000);
		await fs.mkdir(CAPTURES, { recursive: true });
		const launched = await launch(`capture-${language}`, { language, themeName });
		try {
			const { page } = launched;
			const shot = async (name: string) => {
				await page.mouse.move(1, 1);
				await page.screenshot({
					path: path.join(CAPTURES, `${language}-${themeName}-${name}.png`),
					scale: "css",
					animations: "disabled",
				});
			};
			await expect.poll(() => sidecarStatus(page), { timeout: 30_000 }).toBe("ready");
			await expect
				.poll(async () => (await page.evaluate(() => window.omp.ompUpdate.getState())).held?.version, {
					timeout: 30_000,
				})
				.toBe(NEWER);
			await askUpdate(page);
			await expect.poll(() => updatePhase(page), { timeout: 30_000 }).toBe("updating");
			const settings = page.locator("[data-settings-page]");
			await pressShortcutUntilVisible(page, "ControlOrMeta+Comma", settings);
			await settings.locator('[data-settings-section="updates"]').click();
			await expect(settings.getByTestId("omp-update-status")).toBeVisible();
			await shot("1-updating-settings");
			await page.keyboard.press("Escape");
			await releaseInstaller(launched);
			await expect.poll(() => boots(launched), { timeout: 30_000 }).toEqual([FLOOR, NEWER]);
			await expect.poll(() => sidecarStatus(page), { timeout: 30_000 }).toBe("ready");
			await expect(page.locator("[role='status'], [role='alert']").first()).toBeVisible({ timeout: 30_000 });
			await shot("2-updated-toast");
			await pressShortcutUntilVisible(page, "ControlOrMeta+Comma", settings);
			await settings.locator('[data-settings-section="updates"]').click();
			await expect(settings.locator('[data-setup-item="omp"]')).toContainText(NEWER);
			await shot("3-updated-settings");
		} finally {
			await close(launched);
		}
	});
