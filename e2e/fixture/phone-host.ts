/**
 * A phone's page against the built app, for the specs that also need the computer behind it: a private profile with the
 * fake Tailscale and the fake omp (which records what it is sent), the desktop host with Mobile web on, and the fake
 * `tailscale serve` in front of it.
 *
 * On macOS Playwright cannot attach to the host's WKWebView, so the desktop page is driven through the host's native
 * WebDriver (`launchNative`, scripts/tauri-native-smoke.ts) for the three things the phone side needs of it (wait for
 * the preload, turn Mobile web on, read its phase); the phone's browser is Playwright's WebKit there as everywhere.
 * Needs MOMO_TAURI_TEST_BINARY (a test-automation host, `bun run build:tauri -- --test-automation`) and the pinned Node
 * (`bun run build:tauri`); the host's logs and a failed launch's page diagnosis land in the test's output folder.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { type BrowserType, chromium, devices, expect, type Page, test, webkit } from "@playwright/test";
import { _electron as electron } from "playwright";
import { Driver, launchNative, saveFailure, stopNative, until } from "../../scripts/tauri-native-smoke";
import { exitApp, fixtureOmp } from "../harness";
import { type FixtureTailscale, fixtureTailscale } from "./fake-tailscale-install";
import { phonePaired, recordPhoneLoads, ServeProxy, serveSites } from "./phone-serve";
import { copyShellDiagnostics } from "./shell-launch";

export const ENGINES: { name: string; type: BrowserType; device: (typeof devices)[string] }[] = [
	{ name: "chromium", type: chromium, device: devices["Pixel 7"] },
	{ name: "webkit", type: webkit, device: devices["iPhone 14"] },
];

/** A private app profile: its folders, the fake Tailscale, and the file the fake omp records its frames in. */
export interface Profile {
	root: string;
	desktop: string;
	project: string;
	agent: string;
	env: Record<string, string>;
	tailscale: FixtureTailscale;
	record: string;
}

export async function makeProfile(): Promise<Profile> {
	const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-mobile-attach-")));
	const project = path.join(root, "project");
	const desktop = path.join(root, "desktop");
	const agent = path.join(root, "agent");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({
			language: "en",
			themeName: "light",
			firstRunComplete: true,
			lastProject: project,
			// This host runs without MOMO_HEADLESS, which would count the tours as seen: no spotlight takes a tap.
			starterGuide: { seenAll: true },
		}),
	);
	const tailscale = await fixtureTailscale(root, { backendState: "Running" });
	const record = path.join(root, "omp-received.jsonl");
	const env: Record<string, string> = {};
	for (const [key, value] of Object.entries(process.env)) if (value !== undefined) env[key] = value;
	Object.assign(env, {
		PI_CODING_AGENT_DIR: agent,
		PI_CONFIG_DIR: path.relative(os.homedir(), root),
		OMP_PROFILE: "",
		PI_PROFILE: "",
		MOMO_OMP: await fixtureOmp(root),
		MOMO_TEST_RECORD: record,
		...tailscale.env,
	});
	Reflect.deleteProperty(env, "ELECTRON_RUN_AS_NODE");
	return { root, desktop, project, agent, env, tailscale, record };
}

export interface Received {
	type?: string;
	message?: string;
	images?: { type: string; mimeType: string; data: string }[];
}

/** What Momo adds under the person's words about the media they attached (`turn_media.rs`). */
const MEDIA_NOTE = /\n\n<momo-bot-note>\nAttached media \(added by Momo, not typed\):[\s\S]*<\/momo-bot-note>$/;

/** The prompt omp was sent with `message`, as the fake recorded it. */
export async function receivedPrompt(record: string, message: string): Promise<Received | undefined> {
	const text = await fs.readFile(record, "utf8").catch(() => "");
	return text
		.split("\n")
		.filter(line => line.trim())
		.map(line => JSON.parse(line) as Received)
		.find(frame => frame.type === "prompt" && frame.message?.replace(MEDIA_NOTE, "") === message);
}

/** The desktop window's page, as far as this spec reaches it. */
export interface Desktop {
	/** `expression` run in the page (a promise is awaited): its value. */
	evaluate(expression: string): Promise<unknown>;
	stop(): Promise<void>;
}

export interface Host {
	desktop: Desktop;
	proxy: ServeProxy;
}

export type Engine = (typeof ENGINES)[number];

/** Windows: Playwright attaches to the host's WebView2 page. */
async function launchWebView2Desktop(profile: Profile): Promise<Desktop> {
	const app = await electron.launch({
		args: [
			path.resolve(process.env.MOMO_E2E_OUT ?? "out", "renderer/index.html"),
			`--user-data-dir=${profile.desktop}`,
		],
		env: profile.env,
	});
	try {
		const desk = await app.firstWindow();
		await desk.waitForFunction(() => window.omp?.rpc != null);
		return { evaluate: expression => desk.evaluate(expression), stop: () => exitApp(app) };
	} catch (error) {
		await exitApp(app).catch(() => undefined);
		throw error;
	}
}

/** macOS: the host's own WebDriver, the way scripts/tauri-native-smoke.ts drives the packaged app. */
async function launchNativeDesktop(profile: Profile): Promise<Desktop> {
	const app = await launchNative("phone-host-", {
		profile: { root: profile.root, desktop: profile.desktop, project: profile.project, agent: profile.agent },
		// Without MOMO_HEADLESS, the setup scripts/tauri-native-smoke.ts runs this host in on the runner: the transparent
		// windows it asks for have not been tried under a driven WKWebView.
		env: { ...profile.env, MOMO_HEADLESS: undefined },
		output: test.info().outputPath("native-host"),
	});
	const driver = new Driver(app.port);
	const stop = async () => {
		await driver.evaluate("(setTimeout(() => window.omp.app.quit(), 0), true)").catch(() => undefined);
		await Promise.race([app.code.catch(() => undefined), delay(15_000)]);
		await stopNative(app);
		copyShellDiagnostics(app.desktop, app.profile);
	};
	try {
		await driver.attach(app.exited);
		await until(
			"The desktop page's preload",
			async () => (await driver.evaluate("window.omp?.rpc != null")) === true,
			app.exited,
		);
	} catch (error) {
		await saveFailure(driver, app.profile, error);
		await stop().catch(() => undefined);
		throw error;
	}
	return { evaluate: expression => driver.evaluate(expression), stop };
}

/** The app with Mobile web ready and the fake serve in front of it. */
export async function startHost(engine: Engine, profile: Profile): Promise<Host> {
	const desktop = await (process.platform === "darwin"
		? launchNativeDesktop(profile)
		: launchWebView2Desktop(profile));
	try {
		await desktop.evaluate(`window.omp.mobileWeb.command({ action: "enable" })`);
		await expect
			.poll(() => desktop.evaluate("window.omp.mobileWeb.getState().then(state => state.phase)"), {
				timeout: 60_000,
			})
			.toBe("ready");
		await expect.poll(() => serveSites(profile.tailscale).length, { timeout: 30_000 }).toBeGreaterThan(0);
		const site = serveSites(profile.tailscale).at(-1);
		if (!site) throw new Error("serve publishes no handler");
		const proxy = await ServeProxy.start(site, "seuput@example.com", undefined, {
			plainCookie: engine.name === "webkit",
			mediaWithoutCookies: engine.name === "webkit" && process.platform === "win32",
		});
		return { desktop, proxy };
	} catch (error) {
		await desktop.stop().catch(() => undefined);
		throw error;
	}
}

/** The phone page with a tab of its own in the project (a web window starts with none). */
export async function openPhonePage(phone: Page, proxy: ServeProxy, project: string) {
	const loads = recordPhoneLoads(phone);
	await phone.goto(`${proxy.url}/`);
	await phonePaired(phone);
	try {
		await phone.evaluate(cwd => window.omp.tabs.spawn({ cwd, kind: "agent" }), project);
		await phone.reload();
	} catch (error) {
		await loads.attach("phone-loads.txt");
		throw error;
	}
	await phonePaired(phone);
	await expect(phone.locator("[data-composer-input]").first()).toBeVisible({ timeout: 60_000 });
}
