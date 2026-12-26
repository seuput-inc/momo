import { execFileSync } from "node:child_process";
import { copyFile, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";
import {
	type Browser,
	type BrowserServer,
	type BrowserType,
	expect,
	type Locator,
	type Page,
	test,
} from "@playwright/test";
import type { ElectronApplication } from "playwright";
import { assertAppBuilt } from "../scripts/e2e-app-entry";
import { withoutGitSelectors } from "../src/shared/git-env";
import type { SetupItemId } from "../src/shared/setup";
import { seedOmpAccount, writeFixtureSettings } from "./fixture/account-seed";
import {
	exitShellApp,
	externalOpenLog,
	isAppPageUrl,
	launchShell,
	requestPageQuit,
	testMomoHome,
} from "./fixture/shell-launch";
import { writeFakeOmp } from "./fixture/test-fake-omp";

/** Whether this computer draws the Mica backdrop (Windows 11 22H2, build 22621): only there does a window get it. */
export function windowsDrawsMica(): boolean {
	return process.platform === "win32" && Number(os.release().split(".")[2] ?? 0) >= 22621;
}

/** The process id in a fake omp's session id (`fixture-<pid>-<random>`, e2e/fixture/rpc-ui.ts); NaN for any other id. */
export function fixtureSessionPid(sessionId: string | undefined): number {
	return Number(/^fixture-(\d+)-/.exec(sessionId ?? "")?.[1]);
}

/**
 * Install the fake omp in `sidecar-fixture.ts` under `dir` for `MOMO_OMP`,
 * shaped like a real install: an executable script on POSIX, an `omp.cmd` shim
 * (spawned through cmd.exe, in a path with a space) on Windows.
 */
export async function fixtureOmp(dir: string): Promise<string> {
	const fixture = pathToFileURL(path.resolve("e2e/sidecar-fixture.ts")).href;
	const bin = await writeFakeOmp(dir, `import ${JSON.stringify(fixture)};\n`);
	const root = path.join(path.dirname(bin), "node_modules", "@oh-my-pi", "pi-coding-agent");
	await mkdir(root, { recursive: true });
	await writeFile(
		path.join(root, "package.json"),
		JSON.stringify({
			name: "@oh-my-pi/pi-coding-agent",
			type: "module",
			exports: {
				"./session/history-storage": "./history-storage.ts",
				"./session/session-listing": "./session-store.ts",
				"./session/session-manager": "./session-manager.ts",
				"./session/session-paths": "./session-paths.ts",
				"./session/session-storage": "./session-store.ts",
				"./session/session-loader": "./session-store.ts",
				"./session/session-title-slot": "./session-store.ts",
				"./session/transcript/transcript-entry": "./session-store.ts",
				"./config/models-config-schema": "./models-config.ts",
				"./utils/image-input": "./image-convert.ts",
				"./utils/image-resize": "./image-convert.ts",
				"./config/settings": "./worktree-location.ts",
				"./task/settings": "./worktree-location.ts",
			},
		}),
	);
	const store = pathToFileURL(path.resolve("e2e/session-store-fixture.ts")).href;
	await writeFile(path.join(root, "session-store.ts"), `export * from ${JSON.stringify(store)};\n`);
	// A move must exercise stock's journal relocation and ownership checks, not a simulated header rewrite.
	const bunHome = process.env.BUN_INSTALL || path.join(os.homedir(), ".bun");
	const stockSession = path.join(bunHome, "install/global/node_modules/@oh-my-pi/pi-coding-agent/src/session");
	const manager = path.join(stockSession, "session-manager.ts");
	await writeFile(
		path.join(root, "session-manager.ts"),
		`import { SessionManager as Fixture } from "./session-store.ts";
export const SessionManager = { ...Fixture, open: async (...args) => (await import(${JSON.stringify(pathToFileURL(manager).href)})).SessionManager.open(...args) };\n`,
	);
	// The move's plan (`sessions.planMove`) names the same destination by stock's own rule.
	const paths = pathToFileURL(path.join(stockSession, "session-paths.ts")).href;
	await writeFile(path.join(root, "session-paths.ts"), `export { sessionDirForCwd } from ${JSON.stringify(paths)};\n`);
	const history = pathToFileURL(path.resolve("e2e/history-store-fixture.ts")).href;
	await writeFile(path.join(root, "history-storage.ts"), `export * from ${JSON.stringify(history)};\n`);
	const config = pathToFileURL(path.resolve("e2e/models-config-fixture.ts")).href;
	await writeFile(path.join(root, "models-config.ts"), `export * from ${JSON.stringify(config)};\n`);
	const images = pathToFileURL(path.resolve("e2e/image-convert-fixture.ts")).href;
	await writeFile(path.join(root, "image-convert.ts"), `export * from ${JSON.stringify(images)};\n`);
	const catalog = path.join(path.dirname(root), "pi-catalog");
	await mkdir(catalog, { recursive: true });
	await writeFile(
		path.join(catalog, "package.json"),
		JSON.stringify({
			name: "@oh-my-pi/pi-catalog",
			type: "module",
			exports: { "./compat/providers": "./config.ts", "./compat/auth": "./config.ts", "./models": "./config.ts" },
		}),
	);
	await writeFile(path.join(catalog, "config.ts"), `export * from ${JSON.stringify(config)};\n`);
	const ai = path.join(path.dirname(root), "pi-ai");
	await mkdir(ai, { recursive: true });
	await writeFile(
		path.join(ai, "package.json"),
		JSON.stringify({ name: "@oh-my-pi/pi-ai", type: "module", exports: { "./oauth": "./oauth.ts" } }),
	);
	await writeFile(path.join(ai, "oauth.ts"), `export { getOAuthProviders } from ${JSON.stringify(config)};\n`);
	const location = pathToFileURL(path.resolve("e2e/worktree-location-fixture.ts")).href;
	await writeFile(path.join(root, "worktree-location.ts"), `export * from ${JSON.stringify(location)};\n`);
	const utils = path.join(path.dirname(root), "pi-utils");
	await mkdir(utils, { recursive: true });
	await writeFile(
		path.join(utils, "package.json"),
		JSON.stringify({ name: "@oh-my-pi/pi-utils", type: "module", exports: { ".": "./worktree-location.ts" } }),
	);
	await writeFile(path.join(utils, "worktree-location.ts"), `export * from ${JSON.stringify(location)};\n`);
	return bin;
}

/** Where one launch of the built app lives: every path is the test's own (a `mkdtemp` profile). */
export interface LaunchOptions {
	/** The folder the app opens. */
	project: string;
	/** userData (`--user-data-dir`). */
	desktop: string;
	/** omp's agent dir (`PI_CODING_AGENT_DIR`). */
	agent: string;
	/** The test's private root: `PI_CONFIG_DIR` (relative to the home dir) and where the fake omp is installed. */
	profile: string;
	/**
	 * Added to the app's environment over the defaults; `undefined` removes a variable (`MOMO_OMP: undefined`
	 * runs the system omp instead of the fake one).
	 */
	env?: Record<string, string | undefined>;
	/** Arguments after the userData flag. */
	args?: string[];
}

/**
 * The commit identity of the app's own git (the merge `momo_merge` makes). A hosted Windows runner has no global
 * `user.name`/`user.email`, so a merge there fails with "Committer identity unknown"; a developer's machine had one.
 * An identity the environment already sets wins.
 */
export const E2E_GIT_IDENTITY = {
	GIT_AUTHOR_NAME: "Momo E2E",
	GIT_AUTHOR_EMAIL: "e2e@example.invalid",
	GIT_COMMITTER_NAME: "Momo E2E",
	GIT_COMMITTER_EMAIL: "e2e@example.invalid",
} as const;

/**
 * What `launchApp` hands the shell's launcher (`electron.launch`'s options; `fixture/shell-launch.ts`): the pinned build on `project` with its own userData, omp
 * agent and config dirs, no omp profile, and the fake omp (`fixtureOmp`) unless `env` names `MOMO_OMP`.
 * `ELECTRON_RUN_AS_NODE`, which an Electron-hosted runner exports, never reaches the app.
 */
export async function appLaunchOptions(
	options: LaunchOptions,
): Promise<{ args: string[]; env: Record<string, string> }> {
	await seedOmpAccount(options.desktop);
	const extra = options.env ?? {};
	const env: Record<string, string | undefined> = {
		...E2E_GIT_IDENTITY,
		// The app must never inherit a leaked GIT_DIR or its kin (src/shared/git-env.ts).
		...withoutGitSelectors(process.env),
		PI_CODING_AGENT_DIR: options.agent,
		PI_CONFIG_DIR: path.relative(os.homedir(), options.profile),
		OMP_PROFILE: "",
		PI_PROFILE: "",
		// The app ends with this worker, even one that dies running no exit handler (src/main/test-launcher-exit.ts).
		MOMO_TEST_LAUNCHER_PID: String(process.pid),
		...("MOMO_OMP" in extra ? {} : { MOMO_OMP: await fixtureOmp(options.profile) }),
		// Machine setup's managed tools dir is `%LOCALAPPDATA%\momo\tools` on Windows (`managedToolsDir`), one
		// folder for every app on the PC. A launch that downloads through the test installer has its own, or a
		// parallel app renames its `.downloads/test-download.part` away and the install fails before it runs.
		...(process.platform === "win32" && "MOMO_TEST_DOWNLOAD" in extra
			? { LOCALAPPDATA: path.join(options.profile, "localappdata") }
			: {}),
		...extra,
	};
	const launchEnv: Record<string, string> = {};
	for (const [key, value] of Object.entries(env)) {
		if (value !== undefined && key !== "ELECTRON_RUN_AS_NODE") launchEnv[key] = value;
	}
	// Momo's own folders stay in the test's home, as `launchShell` keeps them; a launch that skips it gets the same.
	launchEnv.MOMO_TEST_MOMO_HOME = testMomoHome(launchEnv, options.desktop);
	await writeFixtureSettings(options.desktop, launchEnv);
	const entry = assertAppBuilt(launchEnv);
	return {
		args: [entry, options.project, `--user-data-dir=${options.desktop}`, ...(options.args ?? [])],
		env: launchEnv,
	};
}

/**
 * Launch the built app as {@link appLaunchOptions} describes: the Tauri host (`momo-shell`, WebView2) in native or hosted mode,
 * connected to as `fixture/shell-launch.ts` says. The result has the surface the specs use of `ElectronApplication`.
 */
export async function launchApp(options: LaunchOptions): Promise<ElectronApplication> {
	return (await launchShell(await appLaunchOptions(options))) as unknown as ElectronApplication;
}

/** Settings › Accounts opens the provider picker and login in a separate OMP account dialog. */
export async function startClaudeSubscription(page: Page, subscriptionLabel: string): Promise<Locator> {
	await page.locator("[data-settings-page] [data-add-account-button]").click();
	await page.locator('[data-wizard-category="omp"]').click();
	await page.locator('[data-add-account-step="omp"] [data-provider-connect="anthropic"]').click();
	await page.locator("[data-claude-connect]").getByRole("button", { name: subscriptionLabel, exact: true }).click();
	return page.locator('[data-wizard-omp-login="anthropic"]');
}

/**
 * The URLs the app hands the system's handler (the default browser, the mail app) from now on, oldest first. The test
 * host records them instead of opening anything (`MOMO_TEST_OPEN_EXTERNAL`, which `launchShell` sets; tauri-shell
 * `automation.rs`), whoever asked: a page's link (`system:open-external`) or main's `shell.openExternal`.
 */
export async function watchExternalOpens(app: ElectronApplication): Promise<() => Promise<string[]>> {
	const file = externalOpenLog(app);
	const read = async (): Promise<string[]> => {
		const text = await readFile(file, "utf8").catch((error: NodeJS.ErrnoException) => {
			if (error.code === "ENOENT") return "";
			throw error;
		});
		return text
			.split("\n")
			.filter(Boolean)
			.map(line => JSON.parse(line) as string);
	};
	const before = (await read()).length;
	return async () => (await read()).slice(before);
}

/** Read the OS clipboard independently of the WebView. */
export async function readClipboardText(): Promise<string> {
	if (process.platform === "darwin") return execFileSync("/usr/bin/pbpaste", { encoding: "utf8" });
	return execFileSync(
		"powershell.exe",
		[
			"-NoProfile",
			"-NonInteractive",
			"-Command",
			"[Console]::OutputEncoding=[Text.Encoding]::UTF8; [Console]::Write((Get-Clipboard -Raw))",
		],
		{ encoding: "utf8" },
	);
}
/**
 * Machine setup's back-off ledger (`<userData>/setup-state.json`, the core's `tools/setup/ledger.rs`) with three automatic misses
 * today for each of `items`, so the launch leaves them alone ("Paused after failed attempts"). Each miss names
 * the version that made it: the ledger ignores another version's misses (a fixed release repairs at its first
 * launch), and the built app launched unpackaged takes its `app.getVersion()` from the checkout's package.json. A
 * ledger without it read as an older version's and the launch installed the items at once.
 */
export async function seedSetupBackoff(desktop: string, items: readonly SetupItemId[]): Promise<void> {
	const appPackage = JSON.parse(await readFile(path.resolve("package.json"), "utf8"));
	const missed = { failures: 3, lastAttempt: Date.now(), app: String(appPackage.version) };
	await writeFile(
		path.join(desktop, "setup-state.json"),
		JSON.stringify(Object.fromEntries(items.map(item => [item, missed]))),
	);
}

/**
 * The theme, language, size or device variants a test is registered for. The default run keeps one
 * (the first, or those `keep` accepts) because the others only re-check rendering; `MOMO_VARIANTS=1`
 * registers every variant, for captures and the occasional full sweep. Unregistered variants do not
 * show as skipped and do not weigh on `scripts/e2e-shard.ts`.
 */
export function variants<T>(all: readonly T[], keep: (item: T) => boolean = item => item === all[0]): readonly T[] {
	return process.env.MOMO_VARIANTS === "1" ? all : all.filter(keep);
}

/** The process behind each WebKit phone browser, so {@link closeBrowser} can let go of it. */
const webkitServers = new WeakMap<Browser, BrowserServer>();

/**
 * A phone browser of `type`. WebKit is launched as a server this test holds (and connected to), so a close that cannot
 * finish can still be let go of: see {@link closeBrowser}.
 */
export async function launchBrowser(type: BrowserType): Promise<Browser> {
	if (type.name() !== "webkit") return type.launch();
	const server = await type.launchServer();
	const browser = await type.connect(server.wsEndpoint()).catch(async (error: unknown) => {
		await server.close();
		throw error;
	});
	webkitServers.set(browser, server);
	return browser;
}

/**
 * Closes a browser from {@link launchBrowser}. Playwright's WebKit for Windows sometimes leaves its WebKitNetworkProcess
 * behind when the browser process exits: it holds sockets the server already closed (CloseWait), survives the server
 * and the app, and does not exit even when terminated (`Stop-Process` succeeds, the process is still there 60 s
 * later). It inherited the browser's stdio pipes, and Playwright waits for them to close, so its close never returns,
 * nor does the worker's teardown (nightly 44304148487; 5 of 691 closes in flake-probes 44318325958, 44326978889,
 * 44326998079, 44327008525, every other close at most 415 ms; the kill in 44346305091, the teardown in 44355416904).
 * After 10 s this closes this side of those pipes, which ends Playwright's wait, and says so.
 */
export async function closeBrowser(browser: Browser): Promise<void> {
	const server = webkitServers.get(browser);
	if (!server) return browser.close();
	const outcome = browser
		.close()
		.then(() => server.close())
		.then(
			() => "closed" as const,
			(error: unknown) => ({ error }),
		);
	const { promise: stalled, resolve } = Promise.withResolvers<"stalled">();
	const timer = setTimeout(() => resolve("stalled"), 10_000);
	const result = await Promise.race([outcome, stalled]).finally(() => clearTimeout(timer));
	if (result === "stalled") {
		for (const stream of server.process().stdio) stream?.destroy();
		console.warn("[closeBrowser] WebKit's close did not finish in 10 s; its stdio pipes were let go");
	} else if (result !== "closed") throw result.error;
}

/** A screenshot of `page` in the test's output dir (`<name>.png`), CSS pixels, animations stopped. */
export async function capture(page: Page, name: string): Promise<void> {
	await page.screenshot({ path: test.info().outputPath(`${name}.png`), animations: "disabled", scale: "css" });
}

/** {@link capture} into `directory` instead, only when one is set (an opt-in capture env var). */
export async function captureTo(directory: string | undefined, page: Page, name: string): Promise<void> {
	if (!directory) return;
	await mkdir(directory, { recursive: true });
	await page.screenshot({ path: path.join(directory, `${name}.png`), scale: "css", animations: "disabled" });
}

/** Every record of a JSONL file the fake omp writes (`MOMO_TEST_RECORD`), in order; none before it exists. */
export async function readRecords(file: string): Promise<Record<string, unknown>[]> {
	const text = await readFile(file, "utf8").catch(() => "");
	return text
		.split("\n")
		.filter(Boolean)
		.map(line => JSON.parse(line) as Record<string, unknown>);
}

/** The records of `file` whose `type` is `type`. */
export async function recordsOfType(file: string, type: string): Promise<Record<string, unknown>[]> {
	return (await readRecords(file)).filter(record => record.type === type);
}

/**
 * The `agent_control.mail` frames the fake omp recorded in `file` whose `details` `keep` accepts, once per report id:
 * the mail outbox sends a report again until the receiver's journal holds it, and the receiver's bridge drops a
 * repeated id, so a spec that counts raw frames sees a resend as a second report.
 */
export async function mailReports(
	file: string,
	keep: (details: Record<string, unknown>, frame: Record<string, unknown>) => boolean,
): Promise<Record<string, unknown>[]> {
	const seen = new Set<unknown>();
	return (await recordsOfType(file, "agent_control.mail")).filter(frame => {
		const details = (frame.details ?? {}) as Record<string, unknown>;
		if (!keep(details, frame) || seen.has(details.id)) return false;
		seen.add(details.id);
		return true;
	});
}

/**
 * Call a control tool from the focused tab (or `tabId`) and read the fake omp's recorded result.
 * A bash command uses the existing turn origin. A prompt starts a person's turn and holds it
 * open until the tool returns, even if a report arrives meanwhile.
 */
export async function controlToolCaller(page: Page, record: string, tabId?: string) {
	const tabs = await page.evaluate(() => window.omp.tabs.list());
	const main = tabId ?? tabs.find(tab => tab.active)?.tabId ?? "";
	expect(main).not.toBe("");
	const results = async () =>
		(await readRecords(record))
			.filter(frame => frame.type === "host_tool_result" && frame.recordedBy !== undefined)
			.map(frame => {
				const result = frame.result as { content?: { text?: string }[] } | undefined;
				return { text: result?.content?.[0]?.text ?? "", isError: frame.isError === true };
			});
	return async (
		name: string,
		args: Record<string, unknown> = {},
		via: "bash" | "prompt" = "bash",
	): Promise<{ text: string; isError: boolean }> => {
		const before = (await results()).length;
		const response = await page.evaluate(
			([id, via, call]) =>
				window.omp.rpc.commandForTab(
					id,
					via === "prompt"
						? { type: "prompt", message: `fixture blocking tool:${call}` }
						: { type: "bash", command: `fixture:host-tool:${call}` },
				),
			[main, via, `${name} ${JSON.stringify(args)}`] as const,
		);
		expect(response).toMatchObject({ success: true });
		await expect.poll(async () => (await results()).length, { timeout: 90_000 }).toBe(before + 1);
		return (await results())[before] as { text: string; isError: boolean };
	};
}

/** The session ids an `momo_session_open` result names. */
export function openedSessions(text: string): string[] {
	return [...text.matchAll(/Opened session (\w+)/g)].map(match => match[1] ?? "");
}

/**
 * Wait until tab `tabId` is idle and its transcript holds the fake's answer `text` (by default its reply to a plain
 * prompt or an agent's brief), after the last user message containing `after` when given (the reply to a later
 * message, not an earlier one). Never read it as the tab's last answer: main asks an agent-opened child whose turn
 * ended with no `Result:` line and no report to report (`#nudgeSilent`, agent-control/service.ts, about a second after
 * that turn), and the fake's answer to that note ("Read the note report from …") then follows the reply.
 */
export async function untilAnswered(
	page: Page,
	tabId: string,
	options: { text?: string; after?: string } = {},
): Promise<void> {
	const wanted = { text: options.text ?? "Local fixture reply", after: options.after ?? null };
	await expect
		.poll(
			() =>
				page.evaluate(
					async ([id, { text, after }]) => {
						const tab = (await window.omp.tabs.list()).find(entry => entry.tabId === id);
						if (tab?.status !== "ready") return false;
						const response = await window.omp.rpc.commandForTab(id, {
							type: "get_transcript_page",
							fromEnd: true,
							limit: 50,
						});
						const messages =
							(response.data as { messages?: { role: string; content?: unknown }[] } | undefined)?.messages ??
							[];
						const texts = (content: unknown): string[] =>
							typeof content === "string"
								? [content]
								: Array.isArray(content)
									? content.flatMap(part => (part?.type === "text" ? [String(part.text)] : []))
									: [];
						const from =
							after === null
								? 0
								: messages.findLastIndex(
										message =>
											message.role === "user" && texts(message.content).some(line => line.includes(after)),
									);
						return (
							from >= 0 &&
							messages
								.slice(from)
								.some(message => message.role === "assistant" && texts(message.content).includes(text))
						);
					},
					[tabId, wanted] as const,
				),
			{ timeout: 30_000 },
		)
		.toBe(true);
}

/**
 * Press an app shortcut and wait for `target`. A key pressed while the renderer is still mounting has no listener
 * and is lost, so it is sent again, but only after a long wait: a slow runner may take seconds to show a page the
 * first press already opened, and a quick second press would toggle it shut again.
 */
export async function pressShortcutUntilVisible(page: Page, shortcut: string, target: Locator): Promise<void> {
	for (let attempt = 0; attempt < 3; attempt++) {
		if (await target.isVisible()) return;
		await page.keyboard.press(shortcut);
		if (
			await target.waitFor({ state: "visible", timeout: 12_000 }).then(
				() => true,
				() => false,
			)
		)
			return;
	}
	await expect(target).toBeVisible({ timeout: 1_000 });
}

/**
 * A Settings section's folded "Advanced" (`SettingsAdvanced`, a `<details>`) opened, as a person clicks it: since #58
 * Orchestration keeps model setup, model roles and fallback models there. The fold renders once the section's data
 * loaded, so it is waited for rather than counted at once.
 */
export async function openSettingsAdvanced(section: Locator, { tap = false } = {}): Promise<void> {
	const fold = section.locator("details[data-settings-advanced]").first();
	await fold.waitFor({ state: "attached", timeout: 30_000 });
	if (!(await fold.evaluate(element => (element as HTMLDetailsElement).open))) {
		const summary = fold.locator(":scope > summary");
		// A phone's page is tapped, so its input stays touch.
		await (tap ? summary.tap() : summary.click());
	}
	await expect.poll(() => fold.evaluate(element => (element as HTMLDetailsElement).open)).toBe(true);
}

type ActivateControl = (control: Locator) => Promise<void>;
const clickControl: ActivateControl = control => control.click();

/** Reach the palette through the sidebar or phone drawer, or by shortcut on a collapsed desktop. */
export async function clickCommandPalette(page: Page, activate: ActivateControl = clickControl): Promise<void> {
	const entry = page.locator("[data-command-center-entry]:visible").first();
	if (!(await entry.isVisible())) {
		const drawer = page.getByRole("button", { name: /^(Open menu|메뉴 열기)$/ }).first();
		if (!(await drawer.isVisible())) {
			await pressShortcutUntilVisible(
				page,
				"ControlOrMeta+k",
				page.locator('[role="dialog"]:has([data-palette-index])'),
			);
			return;
		}
		await activate(drawer);
	}
	await activate(entry);
}

/** Open the session's modes from the command palette, also reachable on touch screens. */
export async function openSessionMode(
	page: Page,
	mode: "goal" | "modes",
	activate: ActivateControl = clickControl,
): Promise<void> {
	await clickCommandPalette(page, activate);
	const palette = page.locator('[role="dialog"]:has([data-palette-index])');
	await palette.getByRole("combobox").fill(mode);
	await activate(palette.locator(`[data-command-name="${mode}"]`));
	await expect(page.locator("[data-composer-modes-section] textarea")).toBeVisible();
}

/**
 * Show a view of the desktop's docked panel (`aside[data-docked]`), as a person reaches it. The panel's own buttons
 * (`data-inspector-tab`) are the inspector views (Explorer for files, Agents, Source Control for diff, Checks); the
 * Terminal and Preview have no button there, and come from their command palette commands.
 */
export async function openPanelView(
	page: Page,
	view: "files" | "agents" | "diff" | "checks" | "terminal" | "preview",
): Promise<Locator> {
	const aside = page.locator("aside[data-docked]");
	if (view === "terminal" || view === "preview") {
		const palette = page.locator('[role="dialog"]:has([data-palette-index])');
		await pressShortcutUntilVisible(page, "ControlOrMeta+k", palette);
		await palette.getByRole("combobox").fill(view);
		await palette.locator(`[data-command-name="${view}"]`).click();
		await expect(palette).toHaveCount(0);
		await expect(aside).toBeVisible();
	} else {
		await pressShortcutUntilVisible(page, "ControlOrMeta+j", aside);
		const button = aside.locator(`[data-panel-views] [data-inspector-tab="${view}"]`);
		if ((await button.getAttribute("aria-pressed")) !== "true") await button.click();
		await expect(button).toHaveAttribute("aria-pressed", "true");
	}
	return aside;
}

/**
 * Show the first session's family rows (its subagents and the sessions its agent opened). A family is folded until the
 * person opens it and never opens by itself, so the chip is pressed only when it says the rows are folded.
 */
export async function openSidebarFamily(page: Page): Promise<void> {
	const chip = page.locator("[data-sidebar-subagents-toggle]").first();
	await expect(chip).toBeVisible({ timeout: 15_000 });
	if ((await chip.getAttribute("aria-expanded")) === "false") await chip.click();
}

/**
 * The key of a live tab's sidebar row (`data-session-path`). The owner's catalog names it: the saved file once there is
 * one, else a random `momo-live:` reference (82f9654d3), never the tab id. Asked by the tab that holds the session, and
 * waited for: a fresh tab is listed only once something was typed into it (`unstarted`).
 */
export async function sessionRowKey(page: Page, tabId: string): Promise<string> {
	let key: string | undefined;
	await expect
		.poll(
			async () => {
				key = await page.evaluate(
					async id => (await window.omp.sessions.listShared()).sessions.find(row => row.ownerTabId === id)?.path,
					tabId,
				);
				return key !== undefined;
			},
			{ message: `tab ${tabId} is in the session list`, timeout: 30_000 },
		)
		.toBe(true);
	return key ?? "";
}

/** A live tab's sidebar row ({@link sessionRowKey}). */
export async function sessionRow(page: Page, tabId: string): Promise<Locator> {
	return page.locator(`.omp-session-sidebar [data-session-path=${cssString(await sessionRowKey(page, tabId))}]`);
}

/**
 * Drag a tab's sidebar row onto pane `targetIndex` of the split workspace at (`x`, `y`) of its box, the person's split
 * gesture, and drop it. A fresh tab has no row until something is typed into it (`unstarted`, Sidebar.tsx), so the
 * tab is named first with a shell line, which lists it the way the person's first prompt does, and its row is found
 * by that name (keyed by its session file or by the tab, depending on what main has heard).
 */
export async function dragTabToPane(page: Page, tabId: string, targetIndex: number, x: number, y: number) {
	await expect
		.poll(async () => (await page.evaluate(() => window.omp.tabs.list())).find(tab => tab.tabId === tabId)?.status)
		.toBe("ready");
	const title = `Split pane ${tabId}`;
	const named = await page.evaluate(([id, command]) => window.omp.rpc.commandForTab(id, { type: "bash", command }), [
		tabId,
		`fixture:title:${title}`,
	] as const);
	expect(named).toMatchObject({ success: true });
	const row = page.locator(".omp-sidebar-session-row", { hasText: title });
	await expect(row).toHaveCount(1);
	const source = await row.boundingBox();
	const target = await page.locator(".omp-session-pane").nth(targetIndex).boundingBox();
	if (!source || !target) throw new Error("Missing split drag geometry");
	await page.mouse.move(source.x + source.width / 2, source.y + source.height / 2);
	await page.mouse.down();
	await page.mouse.move(source.x + source.width / 2 + 20, source.y + source.height / 2, { steps: 4 });
	await page.mouse.move(target.x + target.width * x + 2, target.y + target.height * y, { steps: 12 });
	await page.mouse.move(target.x + target.width * x, target.y + target.height * y, { steps: 2 });
	await expect(page.locator("[data-split-ghost]")).toHaveCount(1);
	await page.mouse.up();
}

/**
 * Open Settings through its footer button, Agents via ⌥A even when its row is hidden, or the requested Stats
 * scope through the palette. Repeat the shortcut if it was pressed before the renderer mounted.
 */
export async function openDestination(page: Page, destination: "agents" | "insights" | "settings"): Promise<void> {
	const button = page.locator(`[data-sidebar-destinations] button[data-destination="${destination}"]`);
	if (await button.isVisible()) return button.click();
	const target = page.locator(`section[data-destination="${destination}"]`);
	if (destination === "agents") return pressShortcutUntilVisible(page, "Alt+KeyA", target);
	const search = page.getByRole("dialog").getByRole("combobox");
	await pressShortcutUntilVisible(page, "ControlOrMeta+k", search);
	await search.fill("stats");
	await search.press("Enter");
}

/** The session info sheet through the palette's "context" row: the focused session's figures and context window. */
export async function openSessionInfo(page: Page): Promise<Locator> {
	const search = page.getByRole("dialog").getByRole("combobox");
	await pressShortcutUntilVisible(page, "ControlOrMeta+k", search);
	await search.fill("context");
	await search.press("Enter");
	const sheet = page.getByRole("dialog", { name: /^(Session info|세션 정보)$/ });
	await sheet.waitFor({ state: "visible", timeout: 15_000 });
	return sheet;
}

/**
 * `value` as a quoted CSS attribute-selector string. A Windows path's backslashes are CSS escapes
 * (`"C:\Users"` reads as `C:Users` with a `\U` escape), so a raw path in `[data-x="…"]` matches nothing there.
 */
export function cssString(value: string): string {
	return `"${value.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
}

/**
 * A real mouse drag of a session row onto the right edge of the split workspace, until the split's ghost
 * (`[data-split-ghost]`) shows there; the caller then releases the mouse. A row replaced between the press and the first
 * move starts no drag, so a drag that shows no ghost is released over the workspace and begun again. A drag that never
 * shows it fails with what the page saw: the drag events as `type@x,y` (a dragover only where the ghost count changed,
 * with whether the pane's handler took it, `prevented`), the `omp:tab-drag` events that arm the pane's drop, and any
 * error the page raised.
 */
export async function dragRowToRightEdge(page: Page, row: Locator): Promise<void> {
	const workspace = await page.locator(".omp-split-workspace").boundingBox();
	if (!workspace) throw new Error("expected the workspace box");
	const ghost = page.locator("[data-split-ghost]");
	await page.evaluate(() => {
		const seen: string[] = [];
		const note = (entry: string) => {
			if (seen.length >= 40) return;
			seen.push(entry);
			document.documentElement.dataset.dragSeen = seen.join(" ");
		};
		let ghosts = -1;
		const at = (event: DragEvent) => `${Math.round(event.clientX)},${Math.round(event.clientY)}`;
		for (const type of ["dragstart", "dragenter", "dragover", "dragleave", "drop", "dragend"])
			window.addEventListener(
				type,
				event => {
					if (!(event instanceof DragEvent)) return;
					const now = document.querySelectorAll("[data-split-ghost]").length;
					if (type === "dragover") {
						if (now === ghosts) return;
						ghosts = now;
					}
					note(`${type}@${at(event)}${type === "dragover" ? `:ghost${now}` : ""}`);
				},
				true,
			);
		// The bubbling phase: the pane's handler has run by then, and `preventDefault` says it took the drag.
		let prevented: boolean | undefined;
		window.addEventListener("dragover", event => {
			if (event.defaultPrevented !== prevented) {
				prevented = event.defaultPrevented;
				note(`dragover-prevented=${prevented}`);
			}
		});
		window.addEventListener("omp:tab-drag", event =>
			note(`omp:tab-drag=${JSON.stringify(event instanceof CustomEvent ? event.detail : null)}`),
		);
		window.addEventListener("error", event => note(`error=${event.message}`));
	});
	await expect(async () => {
		const rowBox = await row.boundingBox();
		if (!rowBox) throw new Error("expected the row's box");
		await page.mouse.move(rowBox.x + rowBox.width / 2, rowBox.y + rowBox.height / 2);
		await page.mouse.down();
		await page.mouse.move(rowBox.x + rowBox.width / 2 + 20, rowBox.y + rowBox.height / 2, { steps: 4 });
		await page.mouse.move(workspace.x + workspace.width * 0.92 + 2, workspace.y + workspace.height * 0.5, {
			steps: 10,
		});
		await page.mouse.move(workspace.x + workspace.width * 0.92, workspace.y + workspace.height * 0.5, { steps: 2 });
		try {
			await expect(ghost).toHaveAttribute("data-split-ghost", "right", { timeout: 1_500 });
		} catch (error) {
			await page.mouse.up();
			const seen = await page.evaluate(() => document.documentElement.dataset.dragSeen ?? "no drag event");
			// The dragged row as the sidebar drew it (an open tab found for it is what arms a split: `data-current` off and a
			// tab id on the row) and the tabs main lists, so a drag that armed nothing names the row or the tab at fault.
			const attributes = await row
				.evaluate(el =>
					[...el.attributes].map(attribute => `${attribute.name}=${attribute.value.slice(0, 60)}`).join(" "),
				)
				.catch((failure: unknown) => String(failure));
			const tabs = await page
				.evaluate(async () =>
					(await window.omp.tabs.list()).map(tab =>
						[
							tab.tabId,
							tab.status,
							tab.active ? "active" : "",
							tab.sessionPath?.split(/[\\/]/).at(-1) ?? "-",
						].join(" "),
					),
				)
				.catch((failure: unknown) => String(failure));
			throw new Error(
				`${String(error)}\ndrag events seen: ${seen}\nthe row: ${attributes}\ntabs: ${JSON.stringify(tabs)}`,
			);
		}
	}).toPass({ timeout: 30_000 });
}

/**
 * Walk a paired host's folder picker to `folder`: up to its root, then down one
 * level at a time. Each level is found by name through the filter, since the
 * host lists a bounded number of folders per level and a crowded temp folder
 * holds more. The row is clicked once the list shows the filter's answer (every
 * name contains the part, the host's rule in `listDirectories`), as a user waits
 * for it to narrow: a click while that answer lands can hit where the row was.
 */
export async function walkRemotePicker(picker: Locator, folder: string): Promise<void> {
	const pickerPath = picker.locator("[data-remote-picker-path]");
	await expect(pickerPath).not.toHaveText("");
	const root = path.parse(folder).root;
	while ((await pickerPath.textContent()) !== root) {
		const shown = await pickerPath.textContent();
		await picker.locator("[data-remote-picker-up]").click();
		await expect(pickerPath).not.toHaveText(shown ?? "");
	}
	let current = root;
	for (const part of path.relative(root, folder).split(path.sep)) {
		current = path.join(current, part);
		const needle = part.toLocaleLowerCase();
		await picker.locator("[data-remote-picker-filter]").fill(part);
		await expect
			.poll(async () => {
				const rows = await picker
					.locator("[data-remote-dir]")
					.evaluateAll(buttons => buttons.map(button => button.getAttribute("data-remote-dir") ?? ""));
				return rows.includes(current) && rows.every(row => path.basename(row).toLocaleLowerCase().includes(needle));
			})
			.toBe(true);
		await picker.locator(`[data-remote-dir=${cssString(current)}]`).click();
		await expect(pickerPath).toHaveText(current);
	}
}

/** Single-window Windows tests read the actual HWND, including while hidden. The helper verifies
 * it belongs to this shell before reading the client bounds in physical screen pixels. */
export async function desktopWindowState({ app, desktop }: { app: ElectronApplication; desktop: string }) {
	const records = await readRecords(path.join(desktop, "tauri-shell.jsonl"));
	const hwnd = Number(records.find(row => row.event === "window.boot_shell")?.hwnd);
	if (!Number.isSafeInteger(hwnd) || hwnd <= 0) throw new Error("Missing window.boot_shell HWND");
	const args = JSON.stringify({ hwnd, pid: app.process().pid, state: true });
	const state: {
		visible: boolean;
		minimized: boolean;
		maximized: boolean;
		width: number;
		opacity: number;
		onScreen: boolean;
		shown: { x: number; y: number; width: number; height: number };
	} = JSON.parse(
		execFileSync("bun", [path.join(import.meta.dirname, "fixture/win-chrome-hit.ts"), args], {
			encoding: "utf8",
			timeout: 10_000,
			windowsHide: true,
		}),
	);
	const count = app.windows().filter(page => isAppPageUrl(page.url())).length;
	return { ...state, count };
}

/** Exercise a normal, prompt-free quit. A confirmation or a crash must fail the test, so never force exit here. */
export async function quitApp(app: ElectronApplication): Promise<void> {
	const child = app.process();
	await requestPageQuit(await app.firstWindow());
	await expect.poll(() => child.exitCode ?? child.signalCode, { timeout: 30_000 }).toBe(0);
}

/** Set the actual desktop window's state through the same native controls the title bar uses. */
export async function setWindowMaximized(page: Page, maximized: boolean): Promise<void> {
	await page.evaluate(async target => {
		const chrome = window.omp.windowChrome.native;
		if (!chrome) throw new Error("Desktop window controls unavailable");
		if ((await chrome.getState()).maximized !== target) await chrome.toggleMaximize();
	}, maximized);
	await expect
		.poll(() => page.evaluate(async () => (await window.omp.windowChrome.native?.getState())?.maximized))
		.toBe(maximized);
}

/** Test cleanup waits for the process tree and bounds even an unresponsive shell's exit. */
export async function exitApp(app: ElectronApplication): Promise<void> {
	await exitShellApp(app as unknown as Parameters<typeof exitShellApp>[0]);
}

/** What a drawn box and a finger each reach, in CSS px. */
export interface HitSize {
	label: string;
	visual: { width: number; height: number };
	hit: { width: number; height: number };
}

/**
 * Wait until no finite animation runs on the matched elements or their ancestors. A popover's pop-in (`omp-pop-in`,
 * scale 0.95) and a dialog's (`omp-scale-in`, 0.93) shrink every box inside it until they end, and a loaded runner
 * can hold that first frame longer than a "settled box" poll waits: a 44 px row measured 41.8. Endless cues (the
 * working shimmer) are left out; a stalled animation is waited for 3 s at most.
 */
export async function animationsDone(locator: Locator): Promise<void> {
	await locator.evaluateAll(async nodes => {
		const running = new Set<Animation>();
		for (const node of nodes)
			for (let element: Element | null = node; element; element = element.parentElement)
				for (const animation of element.getAnimations())
					if (Number.isFinite(Number(animation.effect?.getComputedTiming().endTime))) running.add(animation);
		const cap = Promise.withResolvers<void>();
		setTimeout(cap.resolve, 3000);
		await Promise.race([
			Promise.all([...running].map(animation => animation.finished.catch(() => undefined))),
			cap.promise,
		]);
	});
}

/**
 * The mobile shell keeps controls small and gives each an invisible `::after` that reaches `--sc-touch-target`
 * (mobile.css): every visible match's drawn box next to the larger of it and that pseudo-element (a stretched row
 * link's `::after` covers its row), so a test can pin "dense to look at, 44 px to hit".
 */
export async function hitSizes(locator: Locator): Promise<HitSize[]> {
	await animationsDone(locator);
	return locator.evaluateAll(nodes =>
		nodes.flatMap(node => {
			const box = node.getBoundingClientRect();
			if (box.width === 0 || box.height === 0) return [];
			const after = getComputedStyle(node, "::after");
			const reach = after.content !== "none" && after.position === "absolute";
			return [
				{
					label: node.getAttribute("aria-label") ?? node.textContent?.trim().slice(0, 30) ?? node.tagName,
					visual: { width: box.width, height: box.height },
					hit: {
						width: Math.max(box.width, reach ? Number.parseFloat(after.width) : 0),
						height: Math.max(box.height, reach ? Number.parseFloat(after.height) : 0),
					},
				},
			];
		}),
	);
}

export async function makeSessionProfile(options: {
	language?: "en" | "ko";
	theme?: "light" | "dark";
	env?: Record<string, string>;
}) {
	const root = await realpath(await mkdtemp(path.join(os.tmpdir(), "momo-session-")));
	const project = path.join(root, "project");
	const desktop = path.join(root, "desktop");
	const agent = path.join(root, "agent");
	const record = path.join(root, "rpc.jsonl");
	await Promise.all([project, desktop, agent].map(dir => mkdir(dir)));
	await writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({
			language: options.language ?? "en",
			themeName: options.theme ?? "light",
			firstRunComplete: true,
			lastProject: project,
		}),
	);
	return {
		root,
		project,
		desktop,
		agent,
		record,
		env: { MOMO_TEST_SESSION_FILES: "1", MOMO_TEST_RECORD: record, ...options.env },
	};
}
type SessionProfile = Awaited<ReturnType<typeof makeSessionProfile>>;

/** Launch on the profile's userData; resolves once the first sidecar is ready. */
export async function launchSession(profile: SessionProfile): Promise<{ app: ElectronApplication; page: Page }> {
	const app = await launchApp({
		project: profile.project,
		desktop: profile.desktop,
		agent: profile.agent,
		profile: profile.root,
		env: profile.env,
	});
	const page = await app.firstWindow();
	await page.setViewportSize({ width: 1280, height: 860 });
	await page.waitForFunction(() => window.omp?.rpc != null);
	await expect
		.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
		.toBe("ready");
	return { app, page };
}

export async function cleanupSession(profile: SessionProfile): Promise<void> {
	await copyFile(profile.record, test.info().outputPath("rpc.jsonl")).catch(() => {});
	await rm(profile.root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
}

export async function command(page: Page, tabId: string, body: Record<string, unknown>) {
	return page.evaluate(([id, cmd]) => window.omp.rpc.commandForTab(id as string, cmd as never), [
		tabId,
		body,
	] as const) as Promise<{ success: boolean; data?: unknown; error?: string; code?: string }>;
}

export async function mainTab(page: Page): Promise<string> {
	const tabs = await page.evaluate(() => window.omp.tabs.list());
	return tabs.find(tab => tab.active)?.tabId ?? tabs[0]?.tabId ?? "";
}
