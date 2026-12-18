import { once } from "node:events";
import * as fs from "node:fs/promises";
import { createServer } from "node:http";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { _electron as electron } from "playwright";
import * as native from "./fixture/native-driver";
import { freePort } from "./fixture/test-ports";
import { exitApp, fixtureOmp, pressShortcutUntilVisible } from "./harness";
import { screenshotBitmap } from "./screenshot-bitmap";
import { selectInspectorView } from "./select-inspector-view";

type PreviewInspection = { run: "eval"; code: string } | { run: "text"; text: string } | { run: "focus" | "frame" };

test("@smoke isolated Preview loads a local HTTP page without shell privileges", async () => {
	test.setTimeout(120_000);
	const screenshotDir = process.env.MOMO_PREVIEW_SCREENSHOTS ?? path.join(os.tmpdir(), "momo-preview-captures");
	const acceptLanguage: (string | undefined)[] = [];
	let redirectStart = 0;
	const redirectTimes = new Map<string, number>();
	let downloads = 0;
	const server = createServer((request, response) => {
		if (request.url === "/") acceptLanguage.push(request.headers["accept-language"]);
		if (request.url === "/slow") {
			response.writeHead(200, { "Content-Type": "text/html" });
			response.flushHeaders();
			return;
		}
		if (request.url === "/error") {
			response.destroy();
			return;
		}
		if (request.url === "/file") {
			response.writeHead(200, {
				"Content-Type": "application/octet-stream",
				"Content-Disposition": 'attachment; filename="fixture.txt"',
			});
			response.end("Preview download");
			downloads++;
			return;
		}
		response.writeHead(200, { "Content-Type": "text/html" });
		if (request.url === "/redirect" || request.url === "/framed") {
			const onload =
				request.url === "/framed"
					? "const f = document.body.appendChild(document.createElement('iframe')); " +
						"location.href='/edit?frames='+frames.length; f.remove()"
					: "location.href='/edit'";
			redirectStart = performance.now();
			response.end(`<!doctype html><title>Redirecting</title><body onload="${onload}">`);
			return;
		}
		if (request.url === "/edit" || request.url === "/edit?frames=1") {
			redirectTimes.set(request.url, performance.now() - redirectStart);
			response.end('<!doctype html><title>Edit fixture</title><input id=field aria-label="Field">');
			return;
		}
		if (request.url === "/untitled") {
			response.end("<!doctype html><p>No document title</p>");
			return;
		}
		if (request.url === "/download") {
			response.end(`<!doctype html><title>Download fixture</title><body onload="location.href='/file'">`);
			return;
		}
		response.end(
			'<!doctype html><title>Local preview fixture</title><h1>Real preview page</h1><a href="/next">Next</a>',
		);
	});
	await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
	const address = server.address();
	if (!address || typeof address === "string") throw new Error("No fixture server address");
	const url = `http://127.0.0.1:${address.port}/`;
	const profile = await fs.mkdtemp(path.join(os.tmpdir(), "omp-preview-"));
	const desktop = path.join(profile, "desktop");
	const project = path.join(profile, "project");
	const agent = path.join(profile, "agent");
	await Promise.all([fs.mkdir(desktop), fs.mkdir(project), fs.mkdir(agent)]);
	await fs.writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ language: "en", firstRunComplete: true }));
	const env = {
		...process.env,
		MOMO_HEADLESS: "1",
		PI_CODING_AGENT_DIR: agent,
		MOMO_OMP: await fixtureOmp(profile),
	};
	Reflect.deleteProperty(env, "ELECTRON_RUN_AS_NODE");
	const app = await electron.launch({
		// `--lang=de` stands for a system language whose locale file the package trims: Chromium alone would send
		// German first; the Preview sends the system's own languages (tauri-shell sessions/policy.rs accept_languages).
		args: [
			path.resolve(process.env.MOMO_E2E_OUT ?? "out", "renderer/index.html"),
			project,
			`--user-data-dir=${desktop}`,
			"--lang=de",
		],
		env,
	});
	try {
		const page = await app.firstWindow();
		await page.waitForFunction(() => window.omp?.rpc != null);
		await expect
			.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
			.toBe("ready");
		const aside = page.locator("aside[data-docked]");
		await selectInspectorView(page, "preview");
		await expect(aside.locator("form").getByRole("button", { name: "Open in browser", exact: true })).toBeVisible();
		const addressBar = page.getByRole("combobox", { name: "Preview URL" });
		const status = page.locator("[data-preview-status]");
		const open = async (address: string) => {
			await addressBar.fill(address);
			await addressBar.press("Enter");
		};
		await open(url);
		// The first navigation queues behind browser launch and page creation (13.7 s on Windows in run
		// 49394112227). Allow startup its own budget, then require the title within the usual page deadline.
		await expect
			.poll(() => acceptLanguage.length, { message: "Preview requested the local fixture", timeout: 60_000 })
			.toBeGreaterThan(0);
		await expect(status).toHaveText("Local preview fixture");
		const preferred = await native.ask<string[]>(app, "languages");
		expect(preferred.length).toBeGreaterThan(0);
		expect(
			acceptLanguage
				.at(-1)
				?.split(",")
				.map(part => part.split(";")[0]),
		).toEqual(acceptLanguages(preferred).split(","));
		// Resolve the shell's active Preview again after a navigation or a view being hidden.
		const inspect = (action: PreviewInspection) => native.inspect(app, action);
		const frame = async () => {
			const png = await inspect({ run: "frame" });
			if (png !== null && typeof png !== "string") throw new Error("Expected a Preview frame");
			return png;
		};
		const security = await inspect({
			run: "eval",
			code: "({ url: location.href, title: document.title, node: typeof require, ipc: typeof window.omp })",
		});
		expect(security).toEqual({ url, title: "Local preview fixture", node: "undefined", ipc: "undefined" });
		// Electron's isFocused is the window's own activation, not its focused webContents (`Widget::IsActive`,
		// `-[NSWindow isKeyWindow]`): a test window (MOMO_HEADLESS) is setFocusable(false) and shown inactive.
		expect(
			await native.ask<boolean>(app, "focused"),
			"the window was activated: the shell log's window.activation, window.inactive and window.webview_focus lines say by what",
		).toBe(false);
		const location = () => inspect({ run: "eval", code: "location.href" });
		// Measure only the loopback response to target request, excluding browser startup and UI waits.
		const redirect = async (from: string, target: string) => {
			await open(url + from);
			await expect(status).toHaveText("Edit fixture");
			expect(await location()).toBe(url + target);
			const elapsed = redirectTimes.get(`/${target}`);
			console.log(`Preview onload ${from} → ${target} in ${elapsed} ms`);
			expect(elapsed).toBeLessThan(2_000);
		};
		await redirect("redirect", "edit");
		// The application menu's edit commands act on the Preview view that holds native keyboard focus.
		const fieldValue = () => inspect({ run: "eval", code: "document.getElementById('field').value" });
		await inspect({ run: "eval", code: "document.getElementById('field').focus()" });
		await inspect({ run: "text", text: "abc" });
		await expect.poll(fieldValue).toBe("abc");
		// The native view takes the keyboard focus: the window's focused page is the Preview page now.
		await inspect({ run: "focus" });
		// CDP keys target WebView2 directly. Send Ctrl+A through the native menu's installed binding.
		if (process.platform === "win32") await native.ask(app, "menu.selectAll");
		else await page.keyboard.press("ControlOrMeta+a");
		await expect
			.poll(() =>
				inspect({
					run: "eval",
					code: "[document.activeElement.selectionStart, document.activeElement.selectionEnd]",
				}),
			)
			.toEqual([0, 3]);
		await inspect({ run: "text", text: "x" });
		await expect.poll(fieldValue).toBe("x");
		await open(`${url}untitled`);
		await expect
			.poll(() =>
				page.evaluate(async address => {
					const entries = await window.omp.preview.history({ action: "list", query: address });
					return entries.find(entry => entry.url === address)?.title;
				}, `${url}untitled`),
			)
			.toBe("");
		expect(await location()).toBe(`${url}untitled`);
		console.log("Preview recorded an empty title for /untitled after /edit");
		await redirect("framed", "edit?frames=1");
		await open(url);
		await expect(status).toHaveText("Local preview fixture");
		// The native surface holds pixels only while painting. Require a painted page before covering it.
		await expect.poll(frame).not.toBeNull();
		const palette = page.getByRole("dialog").getByRole("combobox");
		await pressShortcutUntilVisible(page, "ControlOrMeta+k", palette);
		await palette.fill("Background tasks");
		await page
			.getByRole("dialog")
			.locator("button[data-palette-index]", { hasText: "Background tasks" })
			.first()
			.click();
		await expect(page.locator('[data-view-sheet="jobs"]')).toBeVisible();
		await expect.poll(frame).toBeNull();
		await page.keyboard.press("Escape");
		for (const [theme, label] of [
			["light", "Momo Light"],
			["dark", "Momo Dark"],
		]) {
			await page.locator("textarea").first().fill("/theme");
			await page.getByRole("button", { name: "Send", exact: true }).click();
			const picker = page.getByRole("dialog", { name: "Choose theme" });
			await picker.getByPlaceholder("Search themes…").fill(label);
			await picker.locator("[data-theme-entry]").filter({ hasText: label }).click();
			await expect(picker).toHaveCount(0);
			const toast = page.getByRole("status").filter({ hasText: `Theme: ${label}` });
			await toast.getByRole("button", { name: "Close", exact: true }).click();
			await expect(toast).toHaveCount(0);
			let nativeCapture = "";
			await expect
				.poll(async () => {
					const painted = await frame();
					if (!painted) return false;
					nativeCapture = painted;
					const bitmap = await screenshotBitmap(Buffer.from(nativeCapture, "base64"));
					return bitmap.some(
						(alpha, index) =>
							index % 4 === 3 &&
							alpha > 0 &&
							Math.min(bitmap[index - 3], bitmap[index - 2], bitmap[index - 1]) < 200,
					);
				})
				.toBe(true);
			// Capture the actual app WebView through its test driver, not the separate Preview CDP service.
			// Native child pixels are checked and retained independently above.
			const shellCapture = (await page.screenshot({ animations: "disabled" })).toString("base64");
			await fs.mkdir(screenshotDir, { recursive: true });
			await fs.writeFile(path.join(screenshotDir, `preview-${theme}.png`), Buffer.from(shellCapture, "base64"));
			await fs.writeFile(
				path.join(screenshotDir, `preview-page-${theme}.png`),
				Buffer.from(nativeCapture, "base64"),
			);
			await open(`${url}slow`);
			await expect(status).toHaveText("Loading…");
			await aside.screenshot({
				animations: "disabled",
				path: path.join(screenshotDir, `preview-loading-${theme}.png`),
			});
			await aside.getByRole("button", { name: "Stop", exact: true }).click();
			await open(`${url}error`);
			await expect(aside.getByRole("alert")).toContainText("Couldn't load this page");
			await expect(aside.getByRole("button", { name: "Retry", exact: true })).toBeVisible();
			await aside.screenshot({
				animations: "disabled",
				path: path.join(screenshotDir, `preview-error-${theme}.png`),
			});
			await open(url);
			await expect(status).toHaveText("Local preview fixture");
		}
		console.log(`Preview captures: ${screenshotDir}`);

		// The same refused address must recover without clicking Retry or re-entering it.
		const port = await freePort();
		const lateUrl = `http://127.0.0.1:${port}/`;
		await open(lateUrl);
		await expect(aside.getByRole("alert")).toContainText("Reloads when the server starts.");
		const late = createServer((_request, response) => {
			response.writeHead(200, { "Content-Type": "text/html" });
			response.end("<!doctype html><title>Recovered</title>");
		});
		try {
			late.listen(port, "127.0.0.1");
			await once(late, "listening");
			await expect(status).toHaveText("Recovered");
			await expect(aside.getByRole("alert")).toHaveCount(0);
			expect(await location()).toBe(lateUrl);
			console.log("Preview recovered the refused URL automatically");
		} finally {
			late.close();
		}

		// Give Forward an entry first. The download starts a load but never commits over its source page.
		const back = aside.locator("form").getByRole("button", { name: "Back", exact: true });
		const forward = aside.locator("form").getByRole("button", { name: "Forward", exact: true });
		await open(url);
		await expect(status).toHaveText("Local preview fixture");
		await open(`${url}edit`);
		await expect(status).toHaveText("Edit fixture");
		const goBack = async () => {
			await expect(back).toBeEnabled();
			await back.click();
			await expect(status).toHaveText("Local preview fixture");
			expect(await location()).toBe(url);
			await expect(forward).toBeEnabled();
		};
		await goBack();
		const checkDownload = async () => {
			await expect(status).toHaveText("Download fixture");
			expect(await location()).toBe(`${url}download`);
			await expect(back).toBeEnabled();
			await expect(forward).toBeDisabled();
		};
		await open(`${url}download`);
		await expect.poll(() => downloads).toBeGreaterThan(0);
		await checkDownload();
		await goBack();
		await forward.click();
		await checkDownload();
		console.log("Preview Back and Forward navigated after the onload download");
	} finally {
		await exitApp(app);
		await new Promise<void>((resolve, reject) => server.close(error => (error ? reject(error) : resolve())));
		await fs.rm(profile, { recursive: true, force: true });
	}
});

/** The shell's Accept-Language for `preferred` (tauri-shell sessions/policy.rs `accept_languages`). */
function acceptLanguages(preferred: readonly string[]): string {
	const list: string[] = [];
	const add = (tag: string) => {
		if (tag && !list.some(entry => entry.toLowerCase() === tag.toLowerCase())) list.push(tag);
	};
	for (const raw of preferred) {
		const tag = raw.trim().replaceAll("_", "-");
		add(tag);
		add(tag.split("-")[0] ?? "");
	}
	if (list.length === 0) return "";
	add("en-US");
	add("en");
	return list.join(",");
}
