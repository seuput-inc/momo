import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, realpathSync } from "node:fs";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, type TestInfo, test } from "@playwright/test";
import { type ElectronApplication, _electron as electron, type Page } from "playwright";
import { AI_MEMORY_BUILD_MANIFEST, AI_MEMORY_VERSION, type AiMemoryState } from "../src/shared/ai-memory";
import * as native from "./fixture/native-driver";
import { isPackaged, requestPageQuit, shellExecutable, shellPid } from "./fixture/shell-launch";
import { desktopWindowState, exitApp, fixtureOmp, setWindowMaximized, windowsDrawsMica } from "./harness";
import {
	descendantsIn,
	describeProcess,
	isAiMemoryService,
	processKey,
	processTree,
	type WinProcess,
	windowsProcesses,
} from "./process-tree";
import { screenshotBitmap } from "./screenshot-bitmap";

// What a Windows user sees when Momo opens: the packaged app (dist/win-unpacked, which release.yml's win job
// has just packaged; MOMO_E2E_EXE points at another Momo.exe, e.g. an installed release), NOT headless
// (MOMO_HEADLESS=1 makes every window transparent and would hide a blank one), on a profile with the stock
// pref defaults and no startup folder. The window must be shown on screen, the renderer must have mounted the app
// with no error, and the screen pixels inside the window must not be one flat color: a Mica window shown
// maximized stayed blank (black with a GPU, white on the runner) while the renderer had drawn the app. Screen and
// renderer captures, the renderer console, the main process output and the runtime log land in the test's
// output folder (uploaded by CI).

interface PixelStats {
	stddev: number;
	/** Share of pixels with luma below 12: a black window is ~1. */
	black: number;
	/** Distinct colors, 4 bits per channel: a blank window has one or two. */
	colors: number;
}

interface Bounds {
	x: number;
	y: number;
	width: number;
	height: number;
}

interface Launched {
	desktop: string;
	app: ElectronApplication;
	page: Page;
}

/** The screen pixels under `bounds`, as the user sees them (the compositor's output, Mica and all). */
function captureScreen(file: string, bounds: Bounds | null): void {
	const rect = bounds
		? `$r = New-Object System.Drawing.Rectangle ${bounds.x}, ${bounds.y}, ${bounds.width}, ${bounds.height};`
		: "$r = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds;";
	execFileSync(
		"powershell.exe",
		[
			"-NoProfile",
			"-Command",
			[
				"Add-Type -AssemblyName System.Windows.Forms, System.Drawing;",
				rect,
				"$bmp = New-Object System.Drawing.Bitmap $r.Width, $r.Height;",
				"$g = [System.Drawing.Graphics]::FromImage($bmp);",
				"$g.CopyFromScreen($r.Location, [System.Drawing.Point]::Empty, $r.Size);",
				`$bmp.Save('${file}', [System.Drawing.Imaging.ImageFormat]::Png)`,
			].join(" "),
		],
		{ stdio: "ignore" },
	);
}

async function pixelStats(file: string): Promise<PixelStats> {
	const bitmap = await screenshotBitmap(file);
	let count = 0;
	let sum = 0;
	let squares = 0;
	let black = 0;
	const colors = new Set<number>();
	for (let i = 0; i + 3 < bitmap.length; i += 4 * 3) {
		const b = bitmap[i] ?? 0;
		const g = bitmap[i + 1] ?? 0;
		const r = bitmap[i + 2] ?? 0;
		const luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
		count++;
		sum += luma;
		squares += luma * luma;
		if (luma < 12) black++;
		colors.add(((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4));
	}
	const mean = count ? sum / count : 0;
	return {
		stddev: count ? Math.sqrt(Math.max(0, squares / count - mean * mean)) : 0,
		black: count ? black / count : 1,
		colors: colors.size,
	};
}

/** The window is on screen and the screen shows the app inside it, not one flat (black) surface. */
async function expectDrawn(launched: Launched, info: TestInfo, name: string): Promise<void> {
	const { page } = launched;
	const state = await desktopWindowState(launched);
	expect(state, name).toMatchObject({ count: 1, visible: true, minimized: false, opacity: 1, onScreen: true });
	// Inset by the resize border, so pixels around the window never count as its content.
	const { x, y, width, height } = state.shown;
	const inset = { x: x + 16, y: y + 16, width: width - 32, height: height - 32 };
	const file = info.outputPath(`${name}-screen.png`);
	let screen: PixelStats | undefined;
	await expect
		.poll(
			async () => {
				captureScreen(file, inset);
				screen = await pixelStats(file);
				return screen.colors;
			},
			// One capture is a cold PowerShell loading System.Windows.Forms: on a busy runner the first took over 10 s and
			// the poll ended with no value at all (v0.61.30's release, the app drawn 2 s after launch).
			{ message: `${name}: the window shows one flat color on screen`, timeout: 30_000 },
		)
		.toBeGreaterThan(8);
	await info.attach(`${name}-screen`, { path: file, contentType: "image/png" });
	const rendererFile = info.outputPath(`${name}-renderer.png`);
	await page.screenshot({ path: rendererFile });
	const renderer = await pixelStats(rendererFile);
	await fs.appendFile(info.outputPath("captures.jsonl"), `${JSON.stringify({ name, state, screen, renderer })}\n`);
	expect(screen?.black ?? 1, `${name}: the window shows black on screen`).toBeLessThan(0.5);
	expect(screen?.stddev ?? 0, `${name}: the window shows one flat color on screen`).toBeGreaterThan(4);
	expect(renderer.colors, `${name}: the renderer drew one flat color`).toBeGreaterThan(8);
}

/** How a test ends the app: ⌘Q's teardown (`app.quit()`), or the one an update's `quitAndInstall()` runs. */
type QuitPath = "quit" | "update";

/**
 * Every named pipe libuv made (`\Device\NamedPipe\uv\<ptr>-<creator pid>`) and who holds it, then every file and pipe
 * ai-memory's service processes hold (Sysinternals Handle; CI's win-e2e sets MOMO_HANDLE_EXE).
 */
function handleReport(service: WinProcess[]): string | null {
	const handle = process.env.MOMO_HANDLE_EXE;
	if (!handle) return null;
	const run = (args: string[]) => {
		try {
			return execFileSync(handle, ["-accepteula", "-nobanner", "-a", ...args], {
				encoding: "utf8",
				maxBuffer: 64 * 1024 * 1024,
				timeout: 120_000,
				windowsHide: true,
			}).split(/\r?\n/);
		} catch (error) {
			return [`handle.exe ${args.join(" ")} failed: ${String(error)}`];
		}
	};
	return [
		...run(["NamedPipe"]).filter(line => line.includes("\\uv\\")),
		...service.flatMap(process => [
			`ai-memory service ${process.pid}, files and pipes:`,
			...run(["-p", String(process.pid)]).filter(line => /:\s+File\s/.test(line)),
		]),
	].join("\n");
}

/**
 * Quit the app the way `how` says, and wait until its process is closed: Playwright (like any parent reading the
 * app's output) waits for the app's stdio pipes to close, so a descendant that inherited them keeps it waiting.
 * Then nothing Momo started may still run — the setup supervisor (`momo-core --supervise`), an `ai-memory`
 * command it ran, omp — while ai-memory's own per-user service may, since it is designed to outlive the app. The shell's
 * process tree identifies this launch even when other tests run the same binary.
 */
async function quitAndCheck(
	app: ElectronApplication,
	how: QuitPath,
	profile: string,
	info: TestInfo,
	memory: TestMemory | undefined,
): Promise<void> {
	const launcher = app.process();
	const closed = Promise.withResolvers<"closed">();
	launcher.once("close", () => closed.resolve("closed"));
	const hostPid = shellPid(app);
	const before = windowsProcesses();
	const owned = processTree(before, hostPid).filter(process => !isAiMemoryService(process));
	const roles = [
		`Playwright worker ${process.pid}`,
		`Tauri shell ${hostPid}`,
		...owned.filter(process => process.pid !== hostPid).map(process => `owned ${describeProcess(process)}`),
		...before.filter(isAiMemoryService).map(process => `ai-memory service ${describeProcess(process)}`),
	];
	await fs.writeFile(info.outputPath(`processes-before-${how}.txt`), roles.join("\n"));
	// Use an inert Windows executable as the setup; the shell obtains a real process-start receipt.
	const setup = path.join(profile, "desktop", "updates", "momo-local-setup.exe");
	if (how === "update") {
		await fs.mkdir(path.dirname(setup), { recursive: true });
		await fs.copyFile(path.join(process.env.SystemRoot ?? "C:\\Windows", "System32", "where.exe"), setup);
		await native.ask(app, "restartWithSetup", { file: setup });
	} else {
		await requestPageQuit(await app.firstWindow());
	}
	// A real bound on a real process: its pipes close within moments of the quit, or never.
	const timer = Promise.withResolvers<"open">();
	const timeout = setTimeout(() => timer.resolve("open"), 30_000);
	const outcome = await Promise.race([closed.promise, timer.promise]);
	clearTimeout(timeout);
	const holders = handleReport(before.filter(isAiMemoryService));
	if (holders !== null) {
		await fs.writeFile(info.outputPath(`pipe-holders-after-${how}.txt`), `${roles.join("\n")}\n\n${holders}`);
		console.log(`[${how}] process roles:\n${roles.join("\n")}\n[${how}] libuv pipes and their holders:\n${holders}`);
	}
	if (outcome === "open") {
		const now = windowsProcesses();
		throw new Error(
			`${how}: the app's process never closed (its stdio pipes stayed open) within 30 s\n${roles.join("\n")}\nnow running:\n${now
				.filter(process => process.pid !== hostPid && /omp|ai-memory/i.test(process.name))
				.map(describeProcess)
				.join("\n")}`,
		);
	}
	const ownedKeys = new Set(owned.map(processKey));
	// The user's own omp sessions run ai-memory bridges too: one whose live parent was outside the app's tree
	// before the quit is theirs. An orphan the app left behind has no live parent, so it still counts.
	const foreign = new Set(
		before
			.filter(process =>
				before.some(
					parent =>
						parent.pid === process.ppid &&
						Number(parent.created) <= Number(process.created) &&
						!ownedKeys.has(processKey(parent)),
				),
			)
			.map(processKey),
	);
	const lower = (text: string | null) => (text ?? "").toLowerCase();
	const survivorsNow = () => {
		const now = windowsProcesses();
		const started = new Set(
			descendantsIn(now, owned)
				.filter(process => !isAiMemoryService(process))
				.map(processKey),
		);
		return now.filter(
			process =>
				started.has(processKey(process)) ||
				(lower(process.commandLine).includes(lower(profile)) && !(memory && ownsService(memory, process))) ||
				(/^ai-memory(\.exe)?$/i.test(process.name) &&
					!isAiMemoryService(process) &&
					!foreign.has(processKey(process))),
		);
	};
	// The launcher's pipes close a moment before main and its Chromium children have exited (measured on Windows:
	// ~0.1 s later, both quit paths). A child that outlived the app is still there after this bound.
	let survivors = survivorsNow();
	for (const deadline = Date.now() + 10_000; survivors.length > 0 && Date.now() < deadline; survivors = survivorsNow())
		await new Promise(resolve => setTimeout(resolve, 250));
	expect(survivors.map(describeProcess), `${how}: processes Momo started outlived it`).toEqual([]);
}

/** HKCU's logon entries: ai-memory's service is the `ai-memory` value. */
const RUN_KEY = String.raw`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`;

interface TestMemory {
	binary: string;
	data: string;
	digest: string;
}

// Windows can report the test's TEMP by its short, final or verbatim name.
function samePath(value: string | null | undefined, expected: string): boolean {
	if (!value) return false;
	try {
		return realpathSync.native(value).toLowerCase() === realpathSync.native(expected).toLowerCase();
	} catch {
		return false;
	}
}

// A private profile stages its own executable. Neither an executable name
// nor a PID is proof that a service belongs to this launch.
function ownsService(memory: TestMemory, running: WinProcess): boolean {
	if (!isAiMemoryService(running) || !samePath(running.exe, memory.binary)) return false;
	const args =
		/^(?:"[^"]+"|\S+)\s+--data-dir\s+(?:"([^"]+)"|(\S+))\s+(?:--config\s+(?:"[^"]+"|\S+)\s+)?(?:service-host --supervise|serve --transport http --enable-web)$/i.exec(
			running.commandLine ?? "",
		);
	return samePath(args?.[1] ?? args?.[2], memory.data);
}

function memoryPhase(state: AiMemoryState) {
	// A detail can contain setup output including URLs and credentials. Keep
	// only known error names and numeric OS errors, even in assertion text.
	const causes = state.detail?.match(
		/\b(?:ENOENT|EBUSY|EACCES|EPERM|EPIPE|ENOSPC|EADDRINUSE|EADDRNOTAVAIL|ECONNREFUSED|ETIMEDOUT|os error \d+|exit code \d+|timed out|access denied|waiting for bun|no output|setup failed|init failed|self-check|install-hooks|install-mcp|install-skills|step_stalled|still running|could not be safely stopped|extension root is not complete|could not start|does not answer|not a build record|hash mismatch)\b/gi,
	);
	return {
		phase: state.phase,
		step: state.step,
		unsupported: state.unsupported,
		wiring: state.wiring,
		causes: [...new Set(causes)],
	};
}

// Capture the failed step before teardown, without command arguments, tokens or user paths.
async function memoryEvidence(
	info: TestInfo,
	host: number,
	memory: TestMemory | undefined,
	desktop: string,
	timeline: Map<string, number>,
) {
	const all = windowsProcesses();
	const children = new Set(processTree(all, host).map(processKey));
	const processes = all
		.filter(p => children.has(processKey(p)) || (memory && isAiMemoryService(p) && samePath(p.exe, memory.binary)))
		.map(p => ({
			pid: p.pid,
			ppid: p.ppid,
			name: p.name,
			created: p.created,
			ownedService: !!memory && ownsService(memory, p),
			step: p.commandLine?.match(
				/\s(setup|init|service-host|serve|install-hooks|install-mcp|install-skills|--supervise)(?=\s|$)/,
			)?.[1],
		}));
	const wiring = path.join(desktop, "ai-memory", "omp-ext");
	const report = {
		phases: [...timeline].map(([event, elapsedMs]) => ({ elapsedMs, ...JSON.parse(event) })),
		processes,
		staged: !!memory && existsSync(memory.binary),
		hostRecord: !!memory && existsSync(path.join(memory.data, "service-host.json")),
		scratch: existsSync(`${wiring}.setup`),
		extension: existsSync(path.join(wiring, "index.ts")),
		logon: spawnSync("reg", ["query", RUN_KEY, "/v", "ai-memory"], { stdio: "ignore", windowsHide: true }).status,
	};
	await info.attach("memory-startup", { body: JSON.stringify(report, null, 2), contentType: "application/json" });
}

async function removeAiMemoryService(memory: TestMemory): Promise<void> {
	if (!existsSync(memory.binary)) return;
	const digest = createHash("sha256")
		.update(await fs.readFile(memory.binary))
		.digest("hex");
	expect(digest).toBe(memory.digest);
	// The product checks service-host.json, process birth, role and data
	// directory and retains the process handles across shutdown.
	if (existsSync(path.join(memory.data, "service-host.json"))) {
		execFileSync(memory.binary, ["--data-dir", memory.data, "service-host", "--stop"], {
			windowsHide: true,
			timeout: 30_000,
		});
	}
	await expect
		.poll(() =>
			windowsProcesses()
				.filter(p => ownsService(memory, p))
				.map(processKey),
		)
		.toEqual([]);
	// A later registration can belong to a different launch. Only remove
	// the exact quoted program and data directory written by this one.
	const remove = String.raw`
		$ErrorActionPreference = 'Stop'
		$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Run', $true)
		if ($key) {
			$entry = $key.GetValue('ai-memory')
			$prefix = '"' + $env:TEST_MEMORY_BIN + '" --data-dir "' + $env:TEST_MEMORY_DATA + '"'
			if ($entry -match ('^' + [regex]::Escape($prefix) + ' --config "[^"]+" service-host$') -and $key.GetValue('ai-memory') -ceq $entry) {
				$key.DeleteValue('ai-memory')
			}
		}
	`;
	execFileSync(
		"powershell.exe",
		["-NoProfile", "-NonInteractive", "-EncodedCommand", Buffer.from(remove, "utf16le").toString("base64")],
		{
			windowsHide: true,
			timeout: 15_000,
			env: { ...process.env, TEST_MEMORY_BIN: memory.binary, TEST_MEMORY_DATA: memory.data },
		},
	);
}

/**
 * Launch the packaged app the way the Start-menu shortcut does (no folder argument) on a fresh profile, with
 * `seed` writing into its userData first, and run `body` on it; diagnostics are saved whatever happens. The packaged
 * app sets its memory up for real (the staged ai-memory.exe, its logon entry, the server): the test waits for that,
 * then quits the app by `quit` and checks what is left running.
 */
async function withPackagedApp(
	seed: (userData: string) => Promise<void>,
	quit: QuitPath,
	body: (launched: Launched, info: TestInfo) => Promise<void>,
): Promise<void> {
	const info = test.info();
	const override = process.env.MOMO_E2E_EXE;
	const unpacked = path.resolve("dist/win-unpacked/Momo.exe");
	const executable = override || (existsSync(unpacked) ? unpacked : null);
	const profile = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-first-launch-")));
	const userData = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	await Promise.all([fs.mkdir(userData), fs.mkdir(agent)]);
	await seed(userData);
	const env: Record<string, string> = {};
	for (const [key, value] of Object.entries(process.env)) if (value !== undefined) env[key] = value;
	Object.assign(env, {
		PI_CODING_AGENT_DIR: agent,
		PI_CONFIG_DIR: path.relative(os.homedir(), profile),
		OMP_PROFILE: "",
		PI_PROFILE: "",
		MOMO_OMP: await fixtureOmp(profile),
	});
	// A real launch: shown, opaque, focusable, with its tray.
	for (const key of ["MOMO_HEADLESS", "ELECTRON_RUN_AS_NODE", "ELECTRON_RENDERER_URL"]) {
		Reflect.deleteProperty(env, key);
	}
	// ai-memory's service is global to the user: one this test's app started is stopped again at the end, so the next
	// launch starts (and is checked with) its own; one that was already there is left alone.
	const startsService =
		spawnSync("reg", ["query", RUN_KEY, "/v", "ai-memory"], { stdio: "ignore", windowsHide: true }).status === 1;
	let memory: TestMemory | undefined;
	const mainOutput: string[] = [];
	const consoleLines: string[] = [];
	const consoleErrors: string[] = [];
	const pageErrors: string[] = [];
	let app: ElectronApplication | null = null;
	// Playwright's handle on a closed app has no process any more: the test's own quit leaves nothing to exit.
	let closed = false;
	try {
		if (startsService) {
			const manifest = path.join(
				path.dirname(executable ?? shellExecutable()),
				"resources",
				"ai-memory-bin",
				AI_MEMORY_BUILD_MANIFEST,
			);
			if (existsSync(manifest)) {
				const { binarySha256: digest } = JSON.parse(await fs.readFile(manifest, "utf8"));
				expect(digest).toMatch(/^[0-9a-f]{64}$/);
				const stage = `${AI_MEMORY_VERSION}-${digest.slice(0, 8)}`;
				memory = {
					binary: path.join(userData, "tools", "ai-memory", stage, "ai-memory.exe"),
					data: path.join(profile, "memory-data"),
					digest,
				};
				env.AI_MEMORY_DATA_DIR = memory.data;
			}
		} else {
			// An existing registration still has to pass the app's health check.
			env.MOMO_AI_MEMORY_NO_SERVICE = "1";
		}
		const launchedApp = await electron.launch({
			...(executable ? { executablePath: executable } : {}),
			args: [
				...(executable ? [] : [path.resolve(process.env.MOMO_E2E_OUT ?? "out", "renderer/index.html")]),
				`--user-data-dir=${userData}`,
			],
			env,
		});
		app = launchedApp;
		app.process().once("close", () => {
			closed = true;
		});
		app.process().stdout?.on("data", chunk => mainOutput.push(String(chunk)));
		app.process().stderr?.on("data", chunk => mainOutput.push(String(chunk)));
		const gone: string[] = [];
		const watch = (target: Page) => target.on("crash", () => gone.push(target.url()));
		app.context().on("page", watch);
		app.windows().forEach(watch);
		const page = await app.firstWindow({ timeout: 60_000 });
		page.on("console", message => {
			const line = `[${message.type()}] ${message.text()}`;
			consoleLines.push(line);
			if (message.type() === "error") consoleErrors.push(line);
		});
		page.on("pageerror", error => pageErrors.push(error.stack ?? error.message));
		// The renderer mounted the app: the page shows text (the setup takeover, onboarding or a session).
		await page.waitForFunction(() => (document.body.innerText ?? "").trim().length > 0, null, { timeout: 60_000 });
		const launched = { app, page, desktop: userData };
		await expect.poll(async () => (await desktopWindowState(launched)).visible).toBe(true);

		await body(launched, info);

		expect(gone).toEqual([]);
		// A helper's end (WebView2's GPU process) is the shell's `child-process` line in the runtime log, not a main event.
		const runtimeLog = await fs.readFile(path.join(userData, "logs", "gui-runtime.jsonl"), "utf8").catch(() => "");
		expect(
			runtimeLog
				.split("\n")
				.filter(line => line.includes('"source":"child-process"') && !line.includes('"reason":"clean-exit"')),
		).toEqual([]);
		if (await isPackaged(page)) {
			// The packaged app's memory: the staged ai-memory.exe, ai-memory's own `setup` (its logon entry and its
			// service host, which outlives the app by design) and Momo's extension root.
			const state = () => page.evaluate(() => window.omp.aiMemory.getState());
			const timeline = new Map<string, number>();
			const started = Date.now();
			await expect
				.poll(
					async () => {
						const current = memoryPhase(await state());
						const event = JSON.stringify(current);
						if (!timeline.has(event)) timeline.set(event, Date.now() - started);
						return current.phase;
					},
					{ timeout: 240_000, message: "ai-memory never got ready" },
				)
				.toBe("ready")
				.catch(async error => {
					await memoryEvidence(info, shellPid(launchedApp), memory, userData, timeline).catch(() =>
						console.warn("Could not capture memory startup diagnostics"),
					);
					throw new Error(`${String(error)}\n${[...timeline.keys()].join("\n")}`);
				});
			if (startsService) {
				if (!memory) throw new Error("Missing packaged memory build manifest");
				const live = await state();
				expect(samePath(live.binary, memory.binary), "active executable belongs to this profile").toBe(true);
				expect(samePath(live.dataDir, memory.data), "service data belongs to this test").toBe(true);
			}
		}
		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
		await quitAndCheck(app, quit, profile, info, memory);
	} finally {
		try {
			captureScreen(info.outputPath("desktop.png"), null);
		} catch {
			// Diagnostics only.
		}
		await fs.writeFile(info.outputPath("main-process.log"), mainOutput.join(""));
		await fs.writeFile(
			info.outputPath("renderer-console.log"),
			[...consoleLines, ...pageErrors.map(error => `[pageerror] ${error}`)].join("\n"),
		);
		await fs
			.cp(path.join(userData, "logs"), info.outputPath("userdata-logs"), { recursive: true })
			.catch(() => undefined);
		if (app && !closed) await exitApp(app);
		if (memory) await removeAiMemoryService(memory);
		await fs.rm(profile, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
	}
}

test("@smoke Windows: the packaged app's first launch shows the app on screen, maximizing it keeps it drawn, and a quit leaves only ai-memory's service", async () => {
	test.skip(process.platform !== "win32", "the screen capture and the packaged build are the Windows job's");
	test.setTimeout(330_000);
	// No prefs.json, no window-state.json: a new user's first double-click.
	await withPackagedApp(
		async () => undefined,
		"quit",
		async (launched, info) => {
			const mica = await launched.page.evaluate(() => document.documentElement.dataset.mica);
			expect(mica).toBe(windowsDrawsMica() ? "true" : undefined);
			await expectDrawn(launched, info, "first-launch");
			// A Mica window maximized after its first show draws fine; only one shown maximized went blank.
			await setWindowMaximized(launched.page, true);
			await expect.poll(async () => (await desktopWindowState(launched)).maximized).toBe(true);
			await expectDrawn(launched, info, "maximized");
		},
	);
});

test("@smoke Windows: a window saved maximized opens drawn on screen, not blank, and a quit for an update leaves only ai-memory's service", async () => {
	test.skip(process.platform !== "win32", "the screen capture and the packaged build are the Windows job's");
	test.setTimeout(330_000);
	// The geometry WindowManager saved when the user last closed a maximized window.
	await withPackagedApp(
		userData =>
			fs.writeFile(
				path.join(userData, "window-state.json"),
				JSON.stringify({ windowState: { x: 0, y: 0, width: 1400, height: 900, isMaximized: true } }),
			),
		"update",
		async (launched, info) => {
			expect((await desktopWindowState(launched)).maximized).toBe(true);
			await expectDrawn(launched, info, "saved-maximized");
			// The fix: a window that opens maximized has no Mica, so its renderer paints the whole canvas.
			expect(await launched.page.evaluate(() => document.documentElement.dataset.mica)).toBeUndefined();
			await setWindowMaximized(launched.page, false);
			await expect.poll(async () => (await desktopWindowState(launched)).maximized).toBe(false);
			await expectDrawn(launched, info, "restored");
		},
	);
});
