import { ChildProcess } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { Browser, Page } from "playwright-core";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
	appDirOfEntry,
	assertPageAutomation,
	assertTestAutomationHost,
	canAttachToShell,
	configureBoot,
	copyShellDiagnostics,
	ensureIsolatedLocalAppData,
	evaluateExpression,
	inspectorUrl,
	isAppPageUrl,
	isPackaged,
	leavesTheApp,
	ShellApplication,
	shellExecutable,
	stagedShell,
	testMomoHome,
	userDataFromArgs,
} from "./shell-launch";

const dirs: string[] = [];
afterEach(() => {
	vi.unstubAllGlobals();
	for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe("native automation without a main inspector", () => {
	const page = {
		url: () => "http://app.localhost/",
		isClosed: () => false,
		evaluate: async (run: () => unknown) => run(),
	} as unknown as Page;
	const browser = { contexts: () => [{ pages: () => [page] }] } as unknown as Browser;

	it("quits through the page and refuses hosted probes immediately", async () => {
		const quit = vi.fn();
		vi.stubGlobal("window", { omp: { app: { quit } } });
		const app = new ShellApplication(new ChildProcess(), undefined, browser, 12345);
		await app.requestExit();
		expect(quit).toHaveBeenCalledOnce();
		const hosted = app.evaluate.bind(app);
		await expect(hosted(() => 0)).rejects.toThrow("hosted main inspector");
	});

	it("uses the running shell's own version line and rejects missing evidence", async () => {
		const diagnostics = vi.fn();
		vi.stubGlobal("window", {
			omp: { system: { info: async () => ({ appVersion: "1.2.3" }) }, runtime: { diagnostics } },
		});
		diagnostics
			.mockResolvedValueOnce("## Versions\nMomo: 1.2.3\n")
			.mockResolvedValueOnce("Momo: 1.2.3 (dev build)\r\n")
			.mockResolvedValueOnce("");
		await expect(isPackaged(page)).resolves.toBe(true);
		await expect(isPackaged(page)).resolves.toBe(false);
		await expect(isPackaged(page)).rejects.toThrow("version line");
	});
});

describe("the shell launcher's pure parts", () => {
	it("retains the native log, the runtime log and the host's output before the profile goes, and tolerates a missing early-start log", () => {
		const dir = mkdtempSync(path.join(os.tmpdir(), "shell-diagnostics-"));
		dirs.push(dir);
		const output = path.join(dir, "output", "app-1");
		writeFileSync(path.join(dir, "tauri-shell.jsonl"), '{"event":"preview.events.lagged","skipped":40}\n');
		expect(copyShellDiagnostics(dir, output)).toEqual(["tauri-shell.jsonl"]);
		mkdirSync(path.join(dir, "logs"));
		writeFileSync(path.join(dir, "logs", "gui-runtime.jsonl"), '{"event":"preview-state"}\n');
		expect(copyShellDiagnostics(dir, output, "[autopilot] ban violation in t1: refs/heads/x created\n")).toEqual([
			"tauri-shell.jsonl",
			"gui-runtime.jsonl",
			"host-output.txt",
		]);
		rmSync(path.join(dir, "tauri-shell.jsonl"));
		rmSync(path.join(dir, "logs"), { recursive: true });
		expect(readFileSync(path.join(output, "tauri-shell.jsonl"), "utf8")).toBe(
			'{"event":"preview.events.lagged","skipped":40}\n',
		);
		expect(readFileSync(path.join(output, "gui-runtime.jsonl"), "utf8")).toBe('{"event":"preview-state"}\n');
		expect(readFileSync(path.join(output, "host-output.txt"), "utf8")).toContain("ban violation in t1");
	});
	it("keeps Momo's own folders in a spec's named home, else the home it gave the app, else its userData, never the person's", () => {
		const dir = mkdtempSync(path.join(os.tmpdir(), "momo-home-"));
		dirs.push(dir);
		const userData = path.join(dir, "desktop");
		const homeKey = process.platform === "win32" ? "USERPROFILE" : "HOME";
		const real = os.userInfo().homedir;
		const named = path.join(dir, "named");
		expect(testMomoHome({ MOMO_TEST_MOMO_HOME: named, [homeKey]: dir }, userData)).toBe(named);
		// bot-rename.e2e.ts seeds its bot under the home it gives the app.
		expect(testMomoHome({ [homeKey]: dir }, userData)).toBe(dir);
		// sidebar-delete-live.e2e.ts and any launch that keeps the runner's home.
		expect(testMomoHome({ [homeKey]: real }, userData)).toBe(path.join(userData, "momo-home"));
		expect(testMomoHome({}, userData)).toBe(path.join(userData, "momo-home"));
		expect(existsSync(path.join(userData, "momo-home"))).toBe(true);
		expect(existsSync(named)).toBe(true);
	});

	it("stages the Tauri host per platform and arch", () => {
		expect(stagedShell("win32", "x64", "/r")).toBe(
			path.join("/r", "resources", "momo-tauri", "win32-x64", "momo-shell.exe"),
		);
		expect(stagedShell("darwin", "arm64", "/r")).toBe(
			path.join("/r", "resources", "momo-tauri", "darwin-arm64", "momo-shell"),
		);
	});

	it("runs a packaged host when MOMO_E2E_SHELL names one, else the staged build", () => {
		expect(shellExecutable({ MOMO_E2E_SHELL: "/x/Momo.exe" })).toBe(path.resolve("/x/Momo.exe"));
		expect(shellExecutable({})).toBe(stagedShell());
	});

	it("finds the user-data dir in both switch spellings", () => {
		expect(userDataFromArgs(["/p", "--user-data-dir=/a b"])).toBe("/a b");
		expect(userDataFromArgs(["--user-data-dir", "/c"])).toBe("/c");
		expect(userDataFromArgs(["/p"])).toBeUndefined();
	});

	it("takes the checkout of a snapshot or of out/", () => {
		expect(appDirOfEntry(path.join("/repo", ".cache/out-snapshots/out-0123456789ab", "main", "index.js"))).toBe(
			path.resolve("/repo"),
		);
		expect(appDirOfEntry(path.join("/repo", "out", "main", "index.js"))).toBe(path.resolve("/repo"));
	});

	it("selects a native snapshot without setting up a Node child or inspector", () => {
		const env: NodeJS.ProcessEnv = {
			MOMO_NATIVE_BOOT: "1",
			MOMO_NODE: "node",
			MOMO_TAURI_TEST_NODE: "other",
			MOMO_TEST_NODE_INSPECT: "1",
		};
		const build = path.resolve("/repo/.cache/out-snapshots/out-123");
		expect(configureBoot(env, path.join(build, "main/index.js"))).toBe(true);
		expect(env).toEqual({
			MOMO_NATIVE_BOOT: "1",
			MOMO_APP_DIR: path.resolve("/repo"),
			MOMO_APP_ENTRY: path.join(build, "renderer/index.html"),
		});
		const hosted: NodeJS.ProcessEnv = { MOMO_NODE: "pinned" };
		expect(configureBoot(hosted, path.join(build, "main/index.js"))).toBe(false);
		expect(hosted).toMatchObject({
			MOMO_NODE: "pinned",
			MOMO_TEST_NODE_INSPECT: "1",
			MOMO_APP_ENTRY: path.join(build, "main/index.js"),
		});
	});
	it("reads Node's inspector url from the host's stderr", () => {
		const stderr =
			"Debugger listening on ws://127.0.0.1:51234/0a1b-2c\nFor help, see: https://nodejs.org/en/docs/inspector\n";
		expect(inspectorUrl(stderr)).toBe("ws://127.0.0.1:51234/0a1b-2c");
		expect(inspectorUrl("Debugger listening on ws://127.0.0.1:5")).toBe("ws://127.0.0.1:5");
		expect(inspectorUrl("nothing yet")).toBeUndefined();
	});

	it("recognises the app's pages on both engines' origins", () => {
		expect(isAppPageUrl("app://momo/index.html")).toBe(true);
		expect(isAppPageUrl("http://app.localhost/?window=1")).toBe(true);
		expect(isAppPageUrl("http://app.localhost.evil.test/")).toBe(false);
		expect(isAppPageUrl("about:blank")).toBe(false);
		expect(isAppPageUrl("https://example.com/")).toBe(false);
	});

	it("leaves startup alone until the app commits, but can drive Retry on the migration error page", () => {
		const pending = [
			{ type: "service_worker", url: "http://app.localhost/sw.js" },
			{ type: "page", url: "about:blank" },
			{ type: "page", url: "http://app.localhost/__profile/migrate?attempt=2" },
		];
		expect(canAttachToShell(pending, false)).toBe(false);
		expect(canAttachToShell([{ type: "page", url: "http://app.localhost/index.html" }], false)).toBe(true);
		expect(canAttachToShell([{ type: "page", url: "about:blank" }], true)).toBe(true);
	});

	it("counts a network request except to the app's own WebView2 origins", () => {
		expect(leavesTheApp("http://app.localhost/assets/main.js")).toBe(false);
		expect(leavesTheApp("http://ipc.localhost/omp_ipc")).toBe(false);
		expect(leavesTheApp("app://momo/index.html")).toBe(false);
		expect(leavesTheApp("data:image/svg+xml;charset=utf-8,%3Csvg%3E")).toBe(false);
		expect(leavesTheApp("https://app.localhost/")).toBe(true);
		expect(leavesTheApp("http://app.localhost.evil.test/")).toBe(true);
		expect(leavesTheApp("http://127.0.0.1:9229/json")).toBe(true);
		expect(leavesTheApp("wss://example.com/socket")).toBe(true);
	});

	it("drives pages on Windows only, and says why macOS cannot", () => {
		expect(() => assertPageAutomation("win32")).not.toThrow();
		expect(() => assertPageAutomation("darwin")).toThrow(/WKWebView.*tauri-native-smoke\.ts/);
		expect(() => assertPageAutomation("linux")).toThrow("ships on macOS and Windows only");
	});

	it("refuses a host whose build record lacks test-automation, since it would open no DevTools port", () => {
		const dir = mkdtempSync(path.join(os.tmpdir(), "omp-host-record-"));
		dirs.push(dir);
		const exe = path.join(dir, "momo-shell.exe");
		expect(() => assertTestAutomationHost(exe)).toThrow("cannot read");
		writeFileSync(path.join(dir, "momo-tauri.build.json"), JSON.stringify({ features: [] }));
		expect(() => assertTestAutomationHost(exe)).toThrow("without the test-automation feature");
		writeFileSync(path.join(dir, "momo-tauri.build.json"), JSON.stringify({ engine: "tauri" }));
		expect(() => assertTestAutomationHost(exe)).toThrow('"unrecorded"');
		writeFileSync(path.join(dir, "momo-tauri.build.json"), JSON.stringify({ features: ["test-automation"] }));
		expect(() => assertTestAutomationHost(exe)).not.toThrow();
	});

	it("evaluates fn(electron, arg) with an undefined arg spelled as undefined", async () => {
		const run = (expression: string, electron: unknown) =>
			new Function("globalThis", `return ${expression}`)({ __momoElectron: electron });
		const electron = { app: { name: "x" } };
		expect(
			await run(
				evaluateExpression(({ app }: { app: { name: string } }, n: number) => `${app.name}${n}`, 2),
				electron,
			),
		).toBe("x2");
		expect(
			await run(
				evaluateExpression((_e: unknown, arg: unknown) => arg === undefined, undefined),
				electron,
			),
		).toBe(true);
		await expect(
			run(
				evaluateExpression(() => 1, undefined),
				undefined,
			),
		).rejects.toThrow("__momoElectron");
	});

	it("creates AppData\\Local inside an isolated Windows USERPROFILE so WebView2 158+ binds its debug port", () => {
		const dir = mkdtempSync(path.join(os.tmpdir(), "omp-isolated-profile-"));
		dirs.push(dir);
		const home = path.join(dir, "home");
		expect(ensureIsolatedLocalAppData({ USERPROFILE: home }, "C:\\Users\\real", "darwin")).toBeUndefined();
		expect(
			ensureIsolatedLocalAppData({ USERPROFILE: "C:\\Users\\real" }, "C:\\Users\\real", "win32"),
		).toBeUndefined();
		expect(existsSync(path.join(home, "AppData", "Local"))).toBe(false);
		const created = ensureIsolatedLocalAppData({ USERPROFILE: home }, "C:\\Users\\real", "win32");
		expect(created).toBe(path.join(home, "AppData", "Local"));
		expect(existsSync(path.join(home, "AppData", "Local"))).toBe(true);
	});
});
