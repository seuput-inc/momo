/**
 * Playwright's launcher for the Tauri host (`crates/tauri-shell`: the OS WebView), standing in for `_electron.launch`.
 *
 * The app is `momo-shell` (packaged: `Momo.exe`), which starts the core itself with MOMO_NATIVE_BOOT=1.
 *  - the pages: only where the WebView has a DevTools endpoint. On Windows the test-automation host
 *    (`MOMO_TEST_WEBVIEW2_DEBUG_PORT=<free port>`, set for this child alone) passes `--remote-debugging-port` to its
 *    app webviews, and `chromium.connectOverCDP` attaches to that port. macOS's WKWebView has no such endpoint and
 *    Playwright cannot drive it, so {@link launchShell} refuses there ({@link assertPageAutomation}); the macOS check
 *    is `scripts/tauri-native-smoke.ts`, through the host's own WebDriver;
 *  - hosted mode only: Node's inspector (`MOMO_TEST_NODE_INSPECT=1` makes the host start Node with `--inspect=127.0.0.1:0`
 *    and pass its stderr `Debugger listening on ws://…` line through), where `evaluate(fn, arg)` runs
 *    `fn(globalThis.__momoElectron, arg)`: the shim's module, as Playwright runs `fn(require("electron"), arg)`
 *    in Electron's main.
 *
 * {@link ShellApplication} has the surface the specs use of Playwright's `ElectronApplication`: `evaluate`,
 * `firstWindow`, `windows`, `waitForEvent("window")`, `process`, `context`, `close` and the `close` event.
 */
import { type ChildProcess, spawn } from "node:child_process";
import { EventEmitter } from "node:events";
import * as fs from "node:fs";
import { createServer } from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { type TestInfo, test } from "@playwright/test";
import { type Browser, type BrowserContext, type CDPSession, chromium, type Page } from "playwright-core";
import type * as AccountSeed from "./account-seed";

/** How long a running main process gets to act on a quit before it is killed. */
export const EXIT_GRACE_MS = 10_000;
/** Default bound on a launch: the host, WebView2's DevTools port, Node's inspector and the CDP connection. */
const LAUNCH_TIMEOUT_MS = 60_000;
/**
 * The process-tree helpers, loaded where they are used: `launch-then-die.ts` runs this file under plain Node, which
 * cannot resolve an extensionless TypeScript import, and never reaches a place that needs them.
 */
const processTree = () => import("../process-tree");
/**
 * `seedOmpAccount`, which every launch reaches, so under plain Node too: loaded by its file name, since plain Node
 * resolves a TypeScript file only by its extension and `tsc` refuses one in an import specifier.
 */
const accountSeed = () => import(new URL("./account-seed.ts", import.meta.url).href) as Promise<typeof AccountSeed>;
const REPO_ROOT = path.resolve(import.meta.dirname, "../..");
const diagnostics = new WeakMap<ChildProcess, { userData: string; output: string; hostOutput: () => string }>();

/**
 * What a failed test keeps of a launch: the host's native log (`<userData>/tauri-shell.jsonl`), the app's runtime log
 * (`<userData>/logs/gui-runtime.jsonl`), Chromium's log of the app's WebView2 on Windows (test builds pass
 * `--enable-logging`, automation.rs) and what the host and its Node main wrote (`host-output.txt`: main's own
 * `console.warn` lines, the Autopilot cycle's "ban violation in …" among them).
 */
export function copyShellDiagnostics(userData: string, output: string, hostOutput = ""): string[] {
	const copied: string[] = [];
	for (const [source, name] of [
		["tauri-shell.jsonl", "tauri-shell.jsonl"],
		[path.join("logs", "gui-runtime.jsonl"), "gui-runtime.jsonl"],
		[path.join("tauri-webview", "EBWebView", "chrome_debug.log"), "webview2-debug.log"],
		[path.join("tauri-webview", "netlog.json"), "webview2-netlog.json"],
	]) {
		try {
			fs.mkdirSync(output, { recursive: true });
			fs.copyFileSync(path.join(userData, source), path.join(output, name));
			copied.push(name);
		} catch (error) {
			if (!(error instanceof Error && "code" in error && error.code === "ENOENT")) throw error;
		}
	}
	if (hostOutput !== "") {
		fs.mkdirSync(output, { recursive: true });
		fs.writeFileSync(path.join(output, "host-output.txt"), hostOutput);
		copied.push("host-output.txt");
	}
	return copied;
}

function retainDiagnostics(child: ChildProcess): void {
	const capture = diagnostics.get(child);
	if (!capture) return;
	diagnostics.delete(child);
	try {
		copyShellDiagnostics(capture.userData, capture.output, capture.hostOutput());
	} catch (error) {
		console.warn(`[shell diagnostics] ${String(error)}`);
	}
}

/** `resources/momo-tauri/<platform>-<arch>/momo-shell(.exe)`, where `bun run build:tauri` stages the host. */
export function stagedShell(platform = process.platform, arch = process.arch, root = REPO_ROOT): string {
	return path.join(
		root,
		"resources",
		"momo-tauri",
		`${platform}-${arch}`,
		platform === "win32" ? "momo-shell.exe" : "momo-shell",
	);
}

/** The host a test runs: `MOMO_E2E_SHELL` (a packaged `Momo.exe`), else the staged build. */
export function shellExecutable(env: NodeJS.ProcessEnv = process.env): string {
	return env.MOMO_E2E_SHELL ? path.resolve(env.MOMO_E2E_SHELL) : stagedShell();
}

/** Throws, naming the missing file and how to build it, when the host is not there. Returns its path. */
export function assertShellBuilt(env: NodeJS.ProcessEnv = process.env): string {
	const exe = shellExecutable(env);
	if (!fs.existsSync(exe)) {
		throw new Error(
			`No Tauri host: ${exe} does not exist. Run \`bun run build:tauri\` (or point MOMO_E2E_SHELL at a built host).`,
		);
	}
	return exe;
}

/**
 * Throws unless the platform's WebView can be driven by Playwright. WebView2 (Windows) takes a DevTools port from its
 * environment; WKWebView (macOS) has no CDP endpoint, so a macOS run uses `scripts/tauri-native-smoke.ts` instead and
 * nothing here stands a browser of another engine in for the page.
 */
export function assertPageAutomation(platform: NodeJS.Platform = process.platform): void {
	if (platform === "win32") return;
	throw new Error(
		platform === "darwin"
			? "Playwright cannot attach to the macOS host: its page is a WKWebView, which exposes no CDP endpoint (WebView2 on Windows does). Run the native WebDriver smoke instead: MOMO_TAURI_TEST_BINARY=<resources/momo-tauri/darwin-arm64/momo-shell> MOMO_TAURI_TEST_OUTPUT=<private dir> bun scripts/tauri-native-smoke.ts"
			: `Momo's host ships on macOS and Windows only; Playwright drives its page through WebView2 on Windows, not on ${platform}.`,
	);
}

/** What `bun run build:tauri` writes beside the host it stages; a package keeps it next to `Momo.exe`. */
const BUILD_RECORD = "momo-tauri.build.json";

/**
 * Throws unless the host's build record lists the `test-automation` feature. A released host has no code that reads
 * MOMO_TEST_WEBVIEW2_DEBUG_PORT, so no DevTools port would ever open and a launch would wait out its timeout
 * for it: the e2e jobs stage the host with `./.github/actions/tauri-shell` `test-automation: "true"`
 * (`bun run build:tauri -- --test-automation` locally).
 */
export function assertTestAutomationHost(executable: string): void {
	const recordFile = path.join(path.dirname(executable), BUILD_RECORD);
	let record: { features?: unknown };
	try {
		record = JSON.parse(fs.readFileSync(recordFile, "utf8"));
	} catch (error) {
		throw new Error(
			`launchShell: cannot read ${recordFile} (${error instanceof Error ? error.message : String(error)}); only a host built with the test-automation feature leaves WebView2's DevTools port open`,
		);
	}
	const { features } = record;
	if (!Array.isArray(features) || !features.includes("test-automation")) {
		throw new Error(
			`launchShell: ${executable} was built without the test-automation feature (features: ${JSON.stringify(features ?? "unrecorded")}), so it never opens a DevTools port for Playwright. Stage a test host: bun run build:tauri -- --test-automation`,
		);
	}
}

/** The `--user-data-dir` of `args` (`--user-data-dir=<dir>` or `--user-data-dir <dir>`). */
export function userDataFromArgs(args: readonly string[]): string | undefined {
	for (let i = 0; i < args.length; i++) {
		const arg = args[i] ?? "";
		if (arg.startsWith("--user-data-dir=")) return arg.slice("--user-data-dir=".length);
		if (arg === "--user-data-dir") return args[i + 1];
	}
	return undefined;
}

/** The checkout hosting an out/ entry, its cached snapshot, or a sibling E2E copy. */
export function appDirOfEntry(entry: string): string {
	const parent = path.resolve(path.dirname(entry), "../..");
	return parent.endsWith(path.join(path.sep, ".cache", "out-snapshots")) ? path.resolve(parent, "../..") : parent;
}

/** The URL of Node's inspector from the shell's stderr (`Debugger listening on ws://127.0.0.1:9229/<id>`). */
export function inspectorUrl(text: string): string | undefined {
	return /Debugger listening on (ws:\/\/\S+)/.exec(text)?.[1];
}

/** The app's own pages: the custom-protocol origin of macOS, and the `http://app.localhost` WebView2 loads it from. */
export function isAppPageUrl(url: string): boolean {
	return url.startsWith("app://momo/") || url.startsWith("http://app.localhost/");
}

/**
 * A request a page makes to the network: http(s) or ws(s) to anything but the app's own two WebView2 origins, the
 * page (`http://app.localhost`) and the host's IPC endpoint (`http://ipc.localhost`), which the host serves itself.
 * An `app://` page (macOS) makes none.
 */
export function leavesTheApp(url: string): boolean {
	let parsed: URL;
	try {
		parsed = new URL(url);
	} catch {
		return false;
	}
	if (!/^(https?|wss?):$/.test(parsed.protocol)) return false;
	return !(parsed.protocol === "http:" && (parsed.host === "app.localhost" || parsed.host === "ipc.localhost"));
}

/** A TCP port nothing listens on now: the OS picks it, it is released at once and handed to WebView2. */
async function freePort(): Promise<number> {
	const server = createServer();
	const listening = Promise.withResolvers<void>();
	server.once("error", listening.reject);
	server.listen(0, "127.0.0.1", () => listening.resolve());
	await listening.promise;
	const address = server.address();
	const closed = Promise.withResolvers<void>();
	server.close(() => closed.resolve());
	await closed.promise;
	if (!address || typeof address === "string") throw new Error("launchShell: the OS gave no TCP port");
	return address.port;
}

type DevToolsTarget = { type: string; url: string };

export function canAttachToShell(targets: readonly DevToolsTarget[], migrationFailed: boolean): boolean {
	return targets.some(({ type, url }) => {
		if (type !== "page") return false;
		if (url === "about:blank") return migrationFailed;
		return isAppPageUrl(url) && new URL(url).pathname !== "/__profile/migrate";
	});
}

async function devToolsTargets(port: number): Promise<DevToolsTarget[]> {
	const response = await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(1_000) });
	if (!response.ok) throw new Error(`DevTools HTTP ${response.status}`);
	return (await response.json()) as DevToolsTarget[];
}

function sleep(ms: number): Promise<void> {
	const { promise, resolve } = Promise.withResolvers<void>();
	setTimeout(resolve, ms);
	return promise;
}

/** What `evaluate` runs in main: `fn(<the shim's electron module>, arg)`, awaited. */
export function evaluateExpression(fn: ((...args: never[]) => unknown) | string, arg: unknown): string {
	const source = typeof fn === "function" ? fn.toString() : fn;
	return (
		"(async () => {\n" +
		"const electron = globalThis.__momoElectron;\n" +
		'if (!electron) throw new Error("main exposes no globalThis.__momoElectron (MOMO_TEST_NODE_INSPECT=1 not honoured)");\n' +
		`return await (${source})(electron, ${arg === undefined ? "undefined" : JSON.stringify(arg)});\n` +
		"})()"
	);
}

interface InspectorResult {
	result?: { type: string; subtype?: string; value?: unknown; description?: string };
	exceptionDetails?: { text: string; exception?: { description?: string; value?: unknown } };
}

/** The Error an evaluation that threw in main reports: its message without the `Error: ` prefix. */
function mainError(details: NonNullable<InspectorResult["exceptionDetails"]>): Error {
	const description = details.exception?.description ?? String(details.exception?.value ?? details.text);
	const lines = description.split("\n");
	const first = lines[0] ?? description;
	const named = /^(\w*Error): ([\s\S]*)$/.exec(first);
	const error = new Error(named ? named[2] : first);
	if (named?.[1]) error.name = named[1];
	error.stack = description;
	return error;
}

/** A client of Node's inspector: `Runtime.evaluate` only. */
class Inspector {
	readonly #socket: WebSocket;
	readonly #pending = new Map<number, PromiseWithResolvers<unknown>>();
	#next = 1;
	#closed = false;

	private constructor(socket: WebSocket) {
		this.#socket = socket;
		socket.addEventListener("message", event => this.#onMessage(String(event.data)));
		socket.addEventListener("close", () => this.#onClose());
		socket.addEventListener("error", () => this.#onClose());
	}

	static async connect(url: string, timeoutMs: number): Promise<Inspector> {
		const socket = new WebSocket(url);
		const opened = Promise.withResolvers<void>();
		socket.addEventListener("open", () => opened.resolve(), { once: true });
		socket.addEventListener("error", () => opened.reject(new Error(`could not reach Node's inspector at ${url}`)), {
			once: true,
		});
		const timer = setTimeout(
			() => opened.reject(new Error(`Node's inspector at ${url} did not open in ${timeoutMs} ms`)),
			timeoutMs,
		);
		try {
			await opened.promise;
		} finally {
			clearTimeout(timer);
		}
		return new Inspector(socket);
	}

	get closed(): boolean {
		return this.#closed;
	}

	#onMessage(raw: string): void {
		const message = JSON.parse(raw) as { id?: number; result?: unknown; error?: { message: string } };
		if (message.id === undefined) return;
		const waiter = this.#pending.get(message.id);
		if (!waiter) return;
		this.#pending.delete(message.id);
		if (message.error) waiter.reject(new Error(message.error.message));
		else waiter.resolve(message.result);
	}

	#onClose(): void {
		this.#closed = true;
		for (const waiter of this.#pending.values())
			waiter.reject(new Error("The app's main process (Node's inspector connection) has been closed"));
		this.#pending.clear();
	}

	send(method: string, params: Record<string, unknown>): Promise<unknown> {
		if (this.#closed)
			return Promise.reject(new Error("The app's main process (Node's inspector connection) has been closed"));
		const id = this.#next++;
		const waiter = Promise.withResolvers<unknown>();
		this.#pending.set(id, waiter);
		this.#socket.send(JSON.stringify({ id, method, params }));
		return waiter.promise;
	}

	async evaluate<R>(expression: string): Promise<R> {
		const answer = (await this.send("Runtime.evaluate", {
			expression,
			awaitPromise: true,
			returnByValue: true,
			allowUnsafeEvalBlockedByCSP: true,
		})) as InspectorResult;
		if (answer.exceptionDetails) throw mainError(answer.exceptionDetails);
		return answer.result?.value as R;
	}

	close(): void {
		try {
			this.#socket.close();
		} catch {
			// already closed
		}
	}
}

const launches = new WeakMap<
	ChildProcess,
	{
		externalLog: string;
		inspector?: Inspector;
		appDir?: string;
		sidecarOverride?: string;
	}
>();
type RunningApp = Pick<ShellApplication, "process">;

/** Test host output, recorded even when there is no Node environment to inspect. */
export function externalOpenLog(app: RunningApp): string {
	const file = launches.get(app.process())?.externalLog;
	if (!file) throw new Error("Expected an app started by launchShell");
	return file;
}

/** Read the shell's packaged flag through core/diagnostics.rs. Fail on an unknown report format. */
export async function isPackaged(page: Page): Promise<boolean> {
	return page.evaluate(async () => {
		const [{ appVersion }, report] = await Promise.all([window.omp.system.info(), window.omp.runtime.diagnostics()]);
		const version = report.split(/\r?\n/).find(line => line.startsWith("Momo: "));
		if (version === `Momo: ${appVersion}`) return true;
		if (version === `Momo: ${appVersion} (dev build)`) return false;
		throw new Error("Unexpected Momo version line in the diagnostics report");
	});
}

/** The shell executable and launch inputs are evidence even when there is no Node environment. */
export async function runtimeSelection(app: RunningApp, page: Page) {
	const launch = launches.get(app.process());
	if (!launch) throw new Error("Expected an app started by launchShell");
	const packaged = await isPackaged(page);
	const executable = path.resolve(app.process().spawnfile);
	const resourcesPath = packaged
		? path.resolve(path.dirname(executable), process.platform === "darwin" ? "../Resources" : "resources")
		: path.resolve(launch.appDir ?? REPO_ROOT, "resources");
	return {
		isPackaged: packaged,
		appPath: packaged ? path.join(resourcesPath, "app") : path.dirname(resourcesPath),
		executable,
		resourcesPath,
		pid: shellPid(app),
		sidecarOverride: launch.sidecarOverride ?? null,
	};
}

/** Quit is a send. The shell can close the page before the CDP reply arrives. */
export async function requestPageQuit(page: Page): Promise<void> {
	await page
		.evaluate(() => window.omp.app.quit())
		.catch(error => {
			if (!page.isClosed() && !String(error).includes("has been closed")) throw error;
		});
}

/** The Tauri process owns every core, including in hosted mode. */
export function shellPid(app: RunningApp): number {
	const pid = app.process().pid;
	if (pid === undefined) throw new Error("The shell did not start");
	return pid;
}

/** Kill the desktop owner in crash tests. Killing the launcher alone in hosted mode can strand its main. */
export async function desktopPid(app: RunningApp): Promise<number> {
	const inspector = launches.get(app.process())?.inspector;
	return inspector ? inspector.evaluate<number>("process.pid") : shellPid(app);
}

/** Options of {@link launchShell}: Playwright's `electron.launch` options the specs pass. */
export interface ShellLaunchOptions {
	/**
	 * Unpackaged: `[<pinned build entry>, ...app arguments]` as `electron.launch` took them. With
	 * `executablePath` (a packaged app) they are the app's arguments alone.
	 */
	args?: string[];
	env?: Record<string, string | undefined>;
	/** A packaged `Momo(.exe)`; else the staged shell. */
	executablePath?: string;
	cwd?: string;
	timeout?: number;
	/**
	 * `null`, as `electron.launch` took it: no `prefers-color-scheme` emulation, so the pages report the scheme the
	 * host's native theme gives them. Without it Playwright's CDP attach pins every page to `light`.
	 */
	colorScheme?: null;
}

/**
 * `connectOverCDP`'s `noDefaults` (the way to leave the color scheme alone) also leaves out Playwright's focus
 * emulation, which keeps the page of a window that never takes focus focused: sent here, page by page. Playwright keeps
 * the emulation with the session that set it, so the sessions stay open for the app's life.
 */
function keepFocusEmulation(browser: Browser): void {
	const sessions: CDPSession[] = [];
	const emulate = (context: BrowserContext, page: Page) => {
		void context
			.newCDPSession(page)
			.then(async session => {
				sessions.push(session);
				await session.send("Emulation.setFocusEmulationEnabled", { enabled: true });
			})
			.catch(() => undefined);
	};
	for (const context of browser.contexts()) {
		for (const page of context.pages()) emulate(context, page);
		context.on("page", page => emulate(context, page));
	}
}

/** Process, inspector and CDP connection of one running shell: the stand-in for Playwright's `ElectronApplication`. */
export class ShellApplication extends EventEmitter {
	readonly #child: ChildProcess;
	readonly #inspector: Inspector | undefined;
	readonly #browser: Browser;
	readonly #debugPort: number;

	constructor(child: ChildProcess, inspector: Inspector | undefined, browser: Browser, debugPort: number) {
		super();
		this.#child = child;
		this.#inspector = inspector;
		this.#browser = browser;
		this.#debugPort = debugPort;
		child.once("close", () => this.emit("close"));
	}

	/** The shell process (its stdout and stderr carry Node's). */
	process(): ChildProcess {
		return this.#child;
	}

	/** WebView2's DevTools port: a spec connects there again once Playwright dropped a page whose renderer ended. */
	devToolsPort(): number {
		return this.#debugPort;
	}

	/** The pages' default CDP browser context. */
	context(): BrowserContext {
		const [context] = this.#browser.contexts();
		if (!context) throw new Error("The shell's CDP connection has no browser context");
		return context;
	}

	/** Every page the shell has open: the app's windows first, then views and other targets. */
	windows(): Page[] {
		const pages = this.#browser
			.contexts()
			.flatMap(context => context.pages())
			.filter(page => !page.isClosed() && !page.url().startsWith("devtools://"));
		return [...pages.filter(isAppPage), ...pages.filter(page => !isAppPage(page))];
	}

	/**
	 * The app's first window once its page is the app's own and its preload has run (`window.omp` exists), as
	 * Electron's `firstWindow` handed back a window whose preload had run. The host creates a window at `about:blank`
	 * and navigates it to the app a moment later (`wc_op loadURL`); on that blank page the preload has no Tauri IPC and
	 * defines no `window.omp`, and the navigation destroys the page's execution context, so a spec's first
	 * `page.evaluate(() => window.omp…)` on a page returned too early read `undefined` or lost its context.
	 */
	async firstWindow(options: { timeout?: number } = {}): Promise<Page> {
		const timeout = options.timeout ?? 30_000;
		const deadline = Date.now() + timeout;
		for (;;) {
			const first = this.windows().find(isAppPage);
			if (first) {
				const remaining = timeout > 0 ? Math.max(1, deadline - Date.now()) : 0;
				await first.waitForFunction(() => "omp" in window, undefined, { timeout: remaining });
				return first;
			}
			if (this.#child.exitCode !== null || this.#child.signalCode !== null)
				throw new Error("app.firstWindow: the app has exited");
			if (timeout > 0 && Date.now() > deadline) {
				// Which targets the shell had open: none (the host never created a window), `about:blank` (the navigation to
				// the app never came) or something else.
				const pages = this.windows().map(page => page.url());
				throw new Error(
					`app.firstWindow: Timeout ${timeout}ms exceeded; open pages: ${JSON.stringify(pages)}; host exit code: ${this.#child.exitCode}${await this.#timeoutEvidence()}`,
				);
			}
			await sleep(50);
		}
	}

	/**
	 * What the host and WebView2 said when no page became the app's: the targets WebView2 itself lists and what each
	 * page's own `location` reads (Playwright's cached `url()` may still say `about:blank` for a page that moved on),
	 * the native log's last lines (whether the host got `loadURL` and the app WebView attached) and the host's output.
	 */
	async #timeoutEvidence(): Promise<string> {
		const capture = diagnostics.get(this.#child);
		const locations = await Promise.all(
			this.windows().map(async page =>
				Promise.race([
					page.evaluate(() => location.href).catch((error: unknown) => `evaluate failed: ${String(error)}`),
					sleep(2_000).then(() => "no answer in 2 s"),
				]),
			),
		);
		let nativeLog = "";
		if (capture) {
			try {
				nativeLog = fs.readFileSync(path.join(capture.userData, "tauri-shell.jsonl"), "utf8").slice(-3_000);
			} catch {
				nativeLog = "(no native log)";
			}
		}
		return (
			`\nDevTools targets: ${await devToolsTargets(this.#debugPort).then(
				targets => JSON.stringify(targets.map(({ type, url }) => `${type} ${url}`)),
				error => `unreadable (${String(error)})`,
			)}` +
			`\npage locations: ${JSON.stringify(locations)}` +
			`\nnative log tail:\n${nativeLog}` +
			`\nhost output tail:\n${capture?.hostOutput().slice(-3_000) ?? ""}`
		);
	}

	/** The next window the shell opens (only `"window"` exists on a shell). */
	async waitForEvent(
		event: "window",
		options:
			| { timeout?: number; predicate?: (page: Page) => boolean | Promise<boolean> }
			| ((page: Page) => boolean) = {},
	): Promise<Page> {
		if (event !== "window") throw new Error(`app.waitForEvent("${event}") is not supported on the shell`);
		const { timeout = 30_000, predicate } = typeof options === "function" ? { predicate: options } : options;
		const known = new Set(this.windows());
		const deadline = Date.now() + timeout;
		for (;;) {
			for (const page of this.windows()) {
				if (known.has(page)) continue;
				known.add(page);
				if (!predicate || (await predicate(page))) return page;
			}
			if (timeout > 0 && Date.now() > deadline) throw new Error(`app.waitForEvent: Timeout ${timeout}ms exceeded.`);
			await sleep(50);
		}
	}

	/** Runs `fn(electron, arg)` in the app's Node main; `electron` is the shim's module. */
	evaluate<R, Arg = undefined>(fn: (electron: never, arg: Arg) => R | Promise<R>, arg?: Arg): Promise<R> {
		if (!this.#inspector)
			return Promise.reject(
				new Error(
					"This test still needs the hosted main inspector. MOMO_NATIVE_BOOT=1 exposes only the shell and its pages.",
				),
			);
		return this.#inspector.evaluate<R>(evaluateExpression(fn as (...args: never[]) => unknown, arg));
	}

	/** In hosted mode a forced exit bypasses the quit dialog. Native boot owns the regular page quit. */
	async requestExit(): Promise<void> {
		if (this.#inspector)
			return this.#inspector.evaluate("void setImmediate(() => globalThis.__momoElectron.app.exit(0))");
		const page = this.windows().find(isAppPage);
		if (!page) {
			// A failed migration may leave the host on about:blank with no IPC.
			this.#child.kill("SIGKILL");
			return;
		}
		try {
			await requestPageQuit(page);
		} catch (error) {
			// A renderer crash or a failed preload can leave an app URL without a usable page.
			console.warn(`[exitApp] cannot request native quit: ${String(error)}`);
			this.#child.kill("SIGKILL");
		}
	}

	/** Ends the app through its own exit and waits for the process tree ({@link exitShellApp}). */
	async close(): Promise<void> {
		await exitShellApp(this);
	}

	/**
	 * Drops the inspector and CDP connections. Node, started with `--inspect`, waits at its exit for an attached
	 * debugger to disconnect ("Waiting for the debugger to disconnect…"), so the quit lets go of it before it waits.
	 */
	async disconnect(): Promise<void> {
		this.#inspector?.close();
		await this.#browser.close().catch(() => undefined);
	}
}

const isAppPage = (page: Page) => isAppPageUrl(page.url());

/**
 * Exit the app and wait until the
 * process is gone so WebView2 stops writing its profile before it is removed.
 * The exit is scheduled after `evaluate` returns: exiting inside it races the
 * reply ("Resulting promise was garbage collected") and can mask a test's error.
 * Hosted runs use main's own `app.exit`. Native runs send the normal page quit. CDP `Browser.close` alone
 * would close WebView2 without the shell's teardown. A stuck process is killed
 * after a grace period, so the test reports its own failure instead of the
 * worker teardown timing out.
 *
 * On Windows a process keeps the folder it works in from being removed, and the launcher exits before the app
 * under it has: main, WebView2's browser and helpers, the omp it started, that omp's MCP servers and the git it ran wind
 * down for another ~0.1 s (measured: the omp and its `npx` chain were alive when `exitApp` returned, and the
 * spec's `fs.rm(profile)` failed `EBUSY` on `project`, 5 of 24 runs of `real-core.e2e.ts`). So the processes
 * below the launcher are listed before the exit and waited for after it; one still running after the grace
 * period is killed.
 */
export async function exitShellApp(
	app: Pick<ShellApplication, "process" | "requestExit" | "disconnect">,
): Promise<void> {
	// A killed app (a spec's crash) has closed its connections: `process()` then throws, and a `finally`
	// that cleans up after it would replace the test's own error with that one (nightly 39510409009).
	let child: ChildProcess;
	try {
		child = app.process();
	} catch {
		return;
	}
	try {
		if (!child || child.exitCode !== null || child.signalCode !== null) return;
		const { processesBelow, waitForProcessesToExit } = await processTree();
		const owned = child.pid === undefined ? [] : processesBelow(child.pid);
		const exited = Promise.withResolvers<void>();
		child.once("exit", () => exited.resolve());
		const quit = app.requestExit();
		const stuck = Promise.withResolvers<"stuck">();
		const timer = setTimeout(() => stuck.resolve("stuck"), EXIT_GRACE_MS);
		try {
			if ((await Promise.race([quit, stuck.promise])) === "stuck") {
				quit.catch(() => undefined);
				child.kill("SIGKILL");
			}
		} catch (error) {
			// A spec that killed the app (SIGKILL) and then failed ends here with the app gone: wait for the launcher below
			// rather than let "Target closed" replace the spec's own failure in the report.
			if (!String(error).includes("has been closed")) throw error;
		} finally {
			clearTimeout(timer);
		}
		await app.disconnect();
		// `app.exit(0)` was asked and answered, yet the app can stay: nightly 41931516185's judge-preview-check finished every
		// assertion in 2.3 s and then waited here until the 90 s test timeout (its trace ends at exitApp's evaluate). The wait
		// is bounded like the ask above: a late app is killed and the spec goes on, with a line saying so.
		const late = Promise.withResolvers<"late">();
		const lateTimer = setTimeout(() => late.resolve("late"), EXIT_GRACE_MS);
		if ((await Promise.race([exited.promise.then(() => "exited" as const), late.promise])) === "late") {
			console.warn(`[exitApp] the app did not exit ${EXIT_GRACE_MS} ms after the quit request; killed it`);
			child.kill("SIGKILL");
			await exited.promise;
		}
		clearTimeout(lateTimer);
		await waitForProcessesToExit(owned, EXIT_GRACE_MS);
	} finally {
		// Specs remove profiles before the runner marks a thrown assertion failed.
		retainDiagnostics(child);
	}
}

/** With `MOMO_E2E_SHELL_LOG=1`: every page that opens, crashes or closes, so a "Target closed" has a cause on record. */
function traceTargets(browser: Browser, pid: number | undefined): void {
	const say = (what: string, page: Page) => console.error(`[shell ${pid}] page ${what}: ${page.url()}`);
	const watch = (page: Page) => {
		say("opened", page);
		page.on("close", () => say("closed", page));
		page.on("crash", () => say("crashed", page));
	};
	for (const context of browser.contexts()) {
		context.pages().forEach(watch);
		context.on("page", watch);
	}
}

/** The last bytes of what the shell wrote, for the message of a launch that failed. */
const TAIL_BYTES = 16 * 1024;

/**
 * Edge WebView2 158+ resolves `%USERPROFILE%\AppData\Local` to verify `--user-data-dir` is non-default before binding
 * `--remote-debugging-port`. Specs that redirect `USERPROFILE` to a fresh empty temp folder lack that directory, so
 * WebView2 refuses DevTools ("requires a non-default data directory"). Ensure it exists for isolated test profiles.
 */
export function ensureIsolatedLocalAppData(
	env: NodeJS.ProcessEnv,
	baseUserProfile = process.env.USERPROFILE,
	platform = process.platform,
): string | undefined {
	if (platform !== "win32") return undefined;
	const profile = env.USERPROFILE;
	if (!profile || profile === baseUserProfile) return undefined;
	const localAppData = path.join(profile, "AppData", "Local");
	fs.mkdirSync(localAppData, { recursive: true });
	return localAppData;
}

/** Keep the pinned build when an older spec passed main/index.js as its build marker. */
export function configureBoot(env: NodeJS.ProcessEnv, entry?: string): boolean {
	const native = env.MOMO_NATIVE_BOOT === "1";
	if (entry) {
		env.MOMO_APP_DIR = appDirOfEntry(entry);
		env.MOMO_APP_ENTRY = native ? path.resolve(path.dirname(entry), "../renderer/index.html") : path.resolve(entry);
	}
	if (native) {
		Reflect.deleteProperty(env, "MOMO_NODE");
		Reflect.deleteProperty(env, "MOMO_TAURI_TEST_NODE");
		Reflect.deleteProperty(env, "MOMO_TEST_NODE_INSPECT");
	} else {
		pinNodeRuntime(env);
		env.MOMO_TEST_NODE_INSPECT = "1";
	}
	return native;
}

/** The pinned Node the packaged app runs (`bun run build:node`) for the host's child, else `node` on PATH. */
export function pinNodeRuntime(env: NodeJS.ProcessEnv): void {
	const pinnedNode = path.join(
		REPO_ROOT,
		"resources",
		"node",
		`${process.platform}-${process.arch}`,
		process.platform === "win32" ? "node.exe" : "node",
	);
	if (!env.MOMO_NODE && fs.existsSync(pinnedNode)) env.MOMO_NODE = pinnedNode;
}

/**
 * The home a test app keeps Momo's own folders under (`~/momo/chats`, `~/.momo/bots`; `MOMO_TEST_MOMO_HOME`, main's
 * `momoHome`), never the person's: the one a spec names, else the home folder a spec gave the app (`HOME`, on Windows
 * `USERPROFILE`, where it seeds its bots), else `momo-home` in the launch's userData. The folder exists afterwards.
 */
export function testMomoHome(env: NodeJS.ProcessEnv, userData: string): string {
	const key = (folder: string) => {
		const resolved = path.resolve(folder);
		return process.platform === "win32" ? resolved.toLowerCase() : resolved;
	};
	const given = process.platform === "win32" ? env.USERPROFILE : env.HOME;
	const home =
		env.MOMO_TEST_MOMO_HOME ||
		(given && key(given) !== key(os.userInfo().homedir) ? given : path.join(userData, "momo-home"));
	fs.mkdirSync(home, { recursive: true });
	return home;
}

/**
 * Start the shell and connect to it, as `electron.launch` did for Electron. `args[0]` is the built app's entry
 * (a file one directory below the pinned build) unless `executablePath` names a packaged app. The userData folder
 * (`--user-data-dir`, else `MOMO_TEST_USER_DATA_DIR`) is required: a launch without one would work in the
 * person's real profile.
 */
export async function launchShell(options: ShellLaunchOptions = {}): Promise<ShellApplication> {
	assertPageAutomation();
	const timeout = options.timeout || LAUNCH_TIMEOUT_MS;
	const env: NodeJS.ProcessEnv = { ...(options.env ?? process.env) };
	// An Electron-hosted runner exports it; it would make a Node-based child run as plain Node.
	Reflect.deleteProperty(env, "ELECTRON_RUN_AS_NODE");
	const args = [...(options.args ?? [])];
	let executable: string;
	let entry: string | undefined;
	if (options.executablePath) {
		executable = options.executablePath;
	} else {
		executable = assertShellBuilt(env);
		entry = args.shift();
		if (!entry) throw new Error("launchShell: args[0] must be a built app entry (or give executablePath)");
	}
	assertTestAutomationHost(executable);
	const native = configureBoot(env, entry);
	const userData = userDataFromArgs(args) ?? env.MOMO_TEST_USER_DATA_DIR;
	if (!userData)
		throw new Error("launchShell: pass --user-data-dir=<private dir>; the shell would use the real profile");
	// Every test profile has an account its tabs start under (`seedOmpAccount`), whichever launcher made it.
	const seed = await accountSeed();
	await seed.seedOmpAccount(userData);
	await seed.writeFixtureSettings(userData, env);
	env.MOMO_TEST_MOMO_HOME = testMomoHome(env, userData);
	// The test host records every URL the app hands the system's handler instead of opening it (tauri-shell
	// `automation.rs`): no test opens a browser, and a spec reads them through `watchExternalOpens` (harness.ts).
	env.MOMO_TEST_OPEN_EXTERNAL = path.join(userData, "opened-external.jsonl");
	// The person is at the computer (shell-calls.ts `desktopAway`) unless a spec says otherwise: a runner has no input
	// and reads away, which would show the banners a focused window keeps quiet.
	env.MOMO_TEST_DESKTOP_AWAY ??= "0";
	const debugPort = await freePort();
	// The host opens WebView2's DevTools port for its app webviews from this variable, in this child's environment only.
	// WebView2's own loader variables are not used: a host's explicit data directory and arguments override them.
	Reflect.deleteProperty(env, "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");
	Reflect.deleteProperty(env, "WEBVIEW2_USER_DATA_FOLDER");
	env.MOMO_TEST_WEBVIEW2_DEBUG_PORT = String(debugPort);
	ensureIsolatedLocalAppData(env);
	if (env.MOMO_SHIPPED_TAG) {
		const { copyReleaseGuiEnv } = await import("../../scripts/gui-env");
		copyReleaseGuiEnv(env, "to-release");
	}

	const child = spawn(executable, args, { env, cwd: options.cwd, stdio: ["pipe", "pipe", "pipe"] });
	let info: TestInfo | undefined;
	try {
		info = test.info();
	} catch {
		// The launcher is also imported by plain-Node lifetime probes.
	}
	let tail = "";
	if (info)
		diagnostics.set(child, {
			userData,
			output: info.outputPath("shell-logs", String(child.pid ?? "launch")),
			hostOutput: () => tail,
		});
	let stderr = "";
	let migrationFailed = false;
	let inspector: Inspector | undefined;
	const remember = (chunk: Buffer, isStderr: boolean) => {
		const text = chunk.toString();
		tail = (tail + text).slice(-TAIL_BYTES);
		if (env.MOMO_E2E_SHELL_LOG === "1") process.stderr.write(`[shell ${child.pid}] ${text}`);
		if (!isStderr) return;
		stderr = (stderr + text).slice(-TAIL_BYTES);
		migrationFailed ||= stderr.includes('"event":"profile.migrate.gave_up"');
		// The app quit by itself (its own `app.quit()`): Node now waits for the attached debugger, so let go of it.
		if (inspector && stderr.includes("Waiting for the debugger to disconnect")) inspector.close();
	};
	child.stdout?.on("data", (chunk: Buffer) => remember(chunk, false));
	child.stderr?.on("data", (chunk: Buffer) => remember(chunk, true));
	const spawnFailed = Promise.withResolvers<never>();
	child.once("error", error => spawnFailed.reject(error));
	const exitedEarly = Promise.withResolvers<never>();
	child.once("exit", (code, signal) =>
		exitedEarly.reject(new Error(`the shell exited during launch (${signal ?? code}); output:\n${tail}`)),
	);
	exitedEarly.promise.catch(() => undefined);
	spawnFailed.promise.catch(() => undefined);

	const deadline = Date.now() + timeout;
	const until = async <T>(what: string, probe: () => T | undefined | Promise<T | undefined>): Promise<T> => {
		for (;;) {
			const value = await probe();
			if (value !== undefined) return value;
			if (Date.now() > deadline) throw new Error(`launchShell: ${what} within ${timeout} ms; output:\n${tail}`);
			await Promise.race([sleep(50), spawnFailed.promise, exitedEarly.promise]);
		}
	};

	let browser: Browser | undefined;
	try {
		if (!native) {
			const url = await until("Node's inspector did not report its URL", () => inspectorUrl(stderr));
			inspector = await Inspector.connect(url, Math.max(1_000, deadline - Date.now()));
		}
		// Attaching Playwright to the initial blank target can stall WebView2's first custom-scheme navigation.
		await until(`WebView2 opened neither the app nor its migration error page on ${debugPort}`, async () => {
			const targets = await devToolsTargets(debugPort).catch(() => []);
			return canAttachToShell(targets, migrationFailed) ? true : undefined;
		});
		for (let attempt = 0; ; attempt++) {
			try {
				browser = await chromium.connectOverCDP(`http://127.0.0.1:${debugPort}`, {
					timeout: Math.max(1_000, deadline - Date.now()),
					noDefaults: options.colorScheme === null,
				});
				break;
			} catch (error) {
				if (attempt >= 20 || Date.now() > deadline) throw error;
				await Promise.race([sleep(100), exitedEarly.promise]);
			}
		}
		if (options.colorScheme === null) keepFocusEmulation(browser);
		if (env.MOMO_E2E_SHELL_LOG === "1") traceTargets(browser, child.pid);
		const app = new ShellApplication(child, inspector, browser, debugPort);
		launches.set(child, {
			externalLog: env.MOMO_TEST_OPEN_EXTERNAL,
			inspector,
			appDir: env.MOMO_APP_DIR,
			sidecarOverride: env.MOMO_OMP,
		});
		return app;
	} catch (error) {
		inspector?.close();
		await browser?.close().catch(() => undefined);
		const { processesBelow, waitForProcessesToExit } = await processTree();
		const owned = child.pid === undefined ? [] : processesBelow(child.pid);
		child.kill("SIGKILL");
		await waitForProcessesToExit(owned, EXIT_GRACE_MS);
		retainDiagnostics(child);
		throw error;
	}
}
