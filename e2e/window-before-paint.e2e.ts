/**
 * A window whose page has not painted yet is on screen anyway, drawn as the app. An app window used to stay hidden
 * until its page's first paint, and a fresh WebView2 runtime took 50 s to start its browser process (nightly
 * 45646449982): no window at all for that long, so a person clicked the app again. That wait happens inside the
 * Tauri host's `build` of the window, so on Windows the host shows the window as soon as wry's WebView container exists
 * and draws the boot shell into it natively (`boot_paint.rs`) until WebView2's own window covers it. Elsewhere, and for
 * a page that is slow after that, the window shows 500 ms after making it, painted in the page's background
 * (`app_window.rs` `SHOW_BEFORE_PAINT`). Either way how late the paint came is logged. Test builds of the host hold
 * the build that long after the shell's first paint, pumping messages as wry does (`MOMO_TEST_SHELL_HOLD_WEBVIEW_MS`),
 * and answer the first app document late (`MOMO_TEST_SHELL_HOLD_PAGE_MS`). Unit cases: app_window.rs's and
 * boot_paint.rs's tests.
 */
import { execFileSync } from "node:child_process";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import sharp from "sharp";
import { PANEL_OPEN_MIN_PX, PANEL_WIDTH, RAIL_PX } from "../src/shared/boot-shell-geometry";
import windowBackground from "../src/shared/window-background.json" with { type: "json" };
import { desktopWindowState, exitApp, launchApp, readRecords } from "./harness";
import { screenshotBitmap } from "./screenshot-bitmap";

const HOLD_MS = 8_000;
const SIDEBAR_WIDTH = 320;

/** The window's client area as it is composed (`PrintWindow` with `PW_CLIENTONLY | PW_RENDERFULLCONTENT`), whatever covers it on screen. */
function captureWindow(hwnd: number, file: string): void {
	const helper = [
		"using System; using System.Runtime.InteropServices;",
		"public static class Capture {",
		'[DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);',
		'[DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr window, out Rect rect);',
		"[StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }",
		"}",
	].join(" ");
	execFileSync(
		"powershell.exe",
		[
			"-NoProfile",
			"-Command",
			[
				"Add-Type -AssemblyName System.Drawing;",
				`Add-Type -TypeDefinition '${helper}';`,
				`$h = [IntPtr]${hwnd}; $r = New-Object Capture+Rect; [void][Capture]::GetClientRect($h, [ref]$r);`,
				"$bmp = New-Object System.Drawing.Bitmap ($r.Right - $r.Left), ($r.Bottom - $r.Top);",
				"$g = [System.Drawing.Graphics]::FromImage($bmp); $dc = $g.GetHdc();",
				"[void][Capture]::PrintWindow($h, $dc, 3); $g.ReleaseHdc($dc);",
				`$bmp.Save('${file}', [System.Drawing.Imaging.ImageFormat]::Png)`,
			].join(" "),
		],
		{ stdio: "ignore" },
	);
}

test("a window whose page paints late shows before it, and the late paint is measured", async () => {
	const profile = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-before-paint-")));
	const [project, desktop, agent] = ["project", "desktop", "agent"].map(name => path.join(profile, name));
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({ language: "en", firstRunComplete: true, sidebarWidth: SIDEBAR_WIDTH, sidebarVisible: true }),
	);
	const log = path.join(desktop, "tauri-shell.jsonl");
	// Playwright attaches once WebView2 is up, so the boot shell is captured while the launch is still under way.
	const launching = launchApp({
		project,
		desktop,
		agent,
		profile,
		env: {
			MOMO_TEST_SHELL_HOLD_WEBVIEW_MS: String(HOLD_MS),
			MOMO_TEST_SHELL_HOLD_PAGE_MS: String(HOLD_MS),
		},
	});
	launching.catch(() => {});
	try {
		if (process.platform === "win32") {
			// The window is on screen with the boot shell while WebView2 is held starting, as a cold start holds it.
			const record = async (event: string) => (await readRecords(log)).find(entry => entry.event === event);
			await expect.poll(() => record("window.boot_shell_hold"), { timeout: 30_000 }).toBeTruthy();
			const boot = await record("window.boot_shell");
			expect(boot?.sidebar).toBe(SIDEBAR_WIDTH);
			expect(boot?.shown, "shown while the window was built").toBeTruthy();
			const file = test.info().outputPath("boot-shell.png");
			captureWindow(Number(boot?.hwnd), file);
			expect(await record("window.first_paint"), "captured before the page painted").toBeUndefined();
			const { width, height } = await sharp(file).metadata();
			const pixels = await screenshotBitmap(file);
			const scale = Number(boot?.scale);
			const at = (x: number, y: number) => {
				const i = (Math.round(y * scale) * (width ?? 0) + Math.round(x * scale)) * 4;
				const hex = (n: number | undefined) => (n ?? 0).toString(16).padStart(2, "0");
				return `#${hex(pixels[i + 2])}${hex(pixels[i + 1])}${hex(pixels[i])}`;
			};
			const scheme = boot?.dark ? "dark" : "light";
			const colours = { bg: windowBackground[scheme], ...windowBackground.bootShell[scheme] };
			const middle = (height ?? 0) / scale / 2;
			// The main pane starts past the rail and the list (the 1400 DIP default window leaves the list its 320).
			const mainX = RAIL_PX + SIDEBAR_WIDTH;
			for (const x of [mainX - 1, mainX, mainX + 24]) {
				expect(at(x, 12), `the title bar at ${x}`).toBe(colours.surface.toLowerCase());
				expect(at(x, 35), `the title bar's bottom edge at ${x}`).toBe(colours.border.toLowerCase());
			}
			expect(at(mainX, middle), "the main pane's first column").toBe(colours.bg.toLowerCase());
			expect(at(mainX + 24, middle), "the main pane").toBe(colours.bg.toLowerCase());
			// The rail's column, then the list: each ends in its border, both in the one band (boot_paint.rs); under Mica the
			// borders stay opaque over the tinted band, as the page draws them (`translucent_columns`).
			expect(at(RAIL_PX - 1, middle), "the rail's border").toBe(colours.border.toLowerCase());
			expect(at(mainX - 1, middle), "the sidebar's border").toBe(colours.border.toLowerCase());
			// A window this wide opens with its side panel, so the shell holds that column too, opaque under Mica as the page's.
			const windowWidth = (width ?? 0) / scale;
			if (windowWidth >= PANEL_OPEN_MIN_PX) {
				const panelX = windowWidth - PANEL_WIDTH.default;
				expect(at(panelX - 24, middle), "the main pane beside the panel").toBe(colours.bg.toLowerCase());
				expect(at(panelX + 24, middle), "the side panel").toBe(colours.surface.toLowerCase());
			}
			// Under the Mica backdrop the band is its surface colour over the backdrop, as the page draws it.
			const list = RAIL_PX + SIDEBAR_WIDTH / 2;
			if (boot?.mica) expect(at(list, middle), "the tinted band").not.toBe(colours.bg.toLowerCase());
			else expect(at(list, middle), "the sidebar band").toBe(colours.surface.toLowerCase());
		}
	} catch (error) {
		await exitApp(await launching).catch(() => {});
		throw error;
	}
	const app = await launching;
	try {
		const page = await app.firstWindow({ timeout: 45_000 });
		await expect(page.locator("#root")).not.toBeEmpty({ timeout: 30_000 });
		const records = await readRecords(log);
		const shown = records.findIndex(record => record.event === "window.shown_before_paint");
		const painted = records.findIndex(record => record.event === "window.first_paint");
		expect(shown, "the window showed before its page painted").toBeGreaterThanOrEqual(0);
		expect(painted, "the paint after it was measured").toBeGreaterThan(shown);
		expect(records[painted]?.ms).toBeGreaterThanOrEqual(HOLD_MS);
		expect((await desktopWindowState({ app, desktop })).visible).toBe(true);
	} finally {
		await exitApp(app);
	}
});
