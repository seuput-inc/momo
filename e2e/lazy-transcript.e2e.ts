import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import type { ElectronApplication, Page } from "playwright";
import { exitApp, launchApp } from "./harness";
import { closeSidePanel } from "./work-rail";

let app: ElectronApplication;
let page: Page;
let profile: string;
let record: string;
let errors: string[];

test.beforeEach(async () => {
	profile = await fs.mkdtemp(path.join(os.tmpdir(), "momo-lazy-transcript-"));
	const project = path.join(profile, "project");
	const desktop = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({ language: "en", firstRunComplete: true, transcriptDetail: "full" }),
	);
	record = path.join(profile, "rpc.jsonl");
	app = await launchApp({
		project,
		desktop,
		agent,
		profile,
		env: {
			MOMO_TEST_RECORD: record,
			MOMO_TEST_LONG_SESSION: "1",
		},
	});
	page = await app.firstWindow();
	errors = [];
	page.on("pageerror", error => errors.push(error.message));
	await page.waitForFunction(() => window.omp?.rpc != null);
	await expect.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status).toBe("ready");
	await expect(page.getByText("Long session answer 249", { exact: true })).toBeVisible();
});

test.afterEach(async () => {
	if (app) await exitApp(app);
	if (record) await fs.copyFile(record, test.info().outputPath("rpc.jsonl")).catch(() => {});
	if (profile) await fs.rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
});

async function fixture(command: string): Promise<void> {
	const response = await page.evaluate(command => window.omp.rpc.bash(command), command);
	expect(response.success).toBe(true);
}

async function anchor(): Promise<{ key: string; offset: number }> {
	return page.locator(".omp-transcript-scroll").evaluate(element => {
		const top = element.getBoundingClientRect().top;
		for (const row of element.querySelectorAll<HTMLElement>("[data-row-key]")) {
			const box = row.getBoundingClientRect();
			if (box.bottom > top + 4) return { key: row.dataset.rowKey ?? "", offset: box.top - top };
		}
		throw new Error("No visible transcript anchor");
	});
}

async function capture(name: string): Promise<void> {
	const directory = process.env.MOMO_TRANSCRIPT_SCREENSHOTS;
	if (!directory) return;
	await fs.mkdir(directory, { recursive: true });
	for (const [theme, label] of [
		["light", "Momo Light"],
		["dark", "Momo Dark"],
	]) {
		const input = page.locator("textarea").first();
		await input.fill("/theme");
		await page.getByRole("button", { name: "Send", exact: true }).click();
		const picker = page.getByRole("dialog");
		await picker.getByPlaceholder("Search themes…").fill(label ?? "");
		await picker
			.locator("[data-theme-entry]")
			.filter({ hasText: label ?? "" })
			.click();
		await expect(picker).toHaveCount(0);
		await expect(page.getByRole("button", { name: "Close", exact: true })).toHaveCount(0);
		await page.screenshot({
			path: path.join(directory, `${name}-${theme}.png`),
			scale: "css",
			animations: "disabled",
		});
	}
}

test("renders only the tail, anchors older pages, reaches the first turn and appends live messages", async () => {
	const calls = (await fs.readFile(record, "utf8"))
		.split("\n")
		.filter(Boolean)
		.map(line => JSON.parse(line) as { type: string; offset?: number; limit?: number; snapToTurn?: boolean });
	const pages = calls.filter(call => call.type === "sessions.transcript");
	expect(pages).toEqual(
		expect.arrayContaining([
			{ type: "sessions.transcript", offset: 0, limit: 0, recordedBy: expect.any(String) },
			expect.objectContaining({ offset: 1300, limit: 200, snapToTurn: true }),
		]),
	);
	// Startup identity and ready notifications can each rehydrate; neither may
	// walk forward through the older history.
	const bodies = pages.filter(call => (call.limit ?? 0) > 0);
	expect(bodies.length).toBeGreaterThan(0);
	expect(bodies.every(call => call.offset === 1300 && call.limit === 200 && call.snapToTurn === true)).toBe(true);
	await expect(page.getByText("Long session turn 000", { exact: true })).toHaveCount(0);
	expect(await page.locator("[data-transcript-kind]").count()).toBeLessThan(150);
	// The rail carries only turns: older ones load when the reader scrolls to the top. It hangs in the reading column's
	// gutter, which the panel a wide window opens with (#47) takes at this width.
	await closeSidePanel(page);
	const nav = page.getByRole("navigation", { name: "Turn navigation" });
	await expect(nav).toBeVisible();
	await fixture("fixture:hold-history");
	const scroll = page.locator(".omp-transcript-scroll");
	// Home, repeated until the page starts loading: a key sent while the renderer still settles is lost.
	await expect(async () => {
		await scroll.focus();
		await page.keyboard.press("Home");
		await expect(page.getByRole("status").filter({ hasText: "Loading earlier messages" })).toBeVisible({
			timeout: 2_000,
		});
	}).toPass({ timeout: 20_000 });
	await page.evaluate(
		() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))),
	);
	const before = await anchor();
	await capture("loading");
	await fixture("fixture:release-history");
	await expect(page.getByTestId("transcript-history-status")).toHaveCount(0);
	try {
		await expect
			.poll(async () =>
				page
					.locator("[data-row-key]")
					.evaluateAll((rows, key) => rows.some(row => (row as HTMLElement).dataset.rowKey === key), before.key),
			)
			.toBe(true);
	} catch (error) {
		// Seen once on a hosted runner (0 of 9 locally, CPU throttled up to 20×): where the view went instead.
		const view = await scroll.evaluate(element => ({
			scrollTop: element.scrollTop,
			scrollHeight: element.scrollHeight,
			rows: [...element.querySelectorAll<HTMLElement>("[data-row-key]")].map(
				row => `${row.dataset.rowKey} ${Math.round(row.getBoundingClientRect().top)}`,
			),
		}));
		await test.info().attach("prepend-view.json", { body: JSON.stringify({ before, view }, null, 2) });
		throw error;
	}
	await expect
		.poll(async () => {
			const after = await page.locator(".omp-transcript-scroll").evaluate((element, key) => {
				const row = Array.from(element.querySelectorAll<HTMLElement>("[data-row-key]")).find(
					row => row.dataset.rowKey === key,
				);
				if (!row) throw new Error("Anchor disappeared after prepend");
				return row.getBoundingClientRect().top - element.getBoundingClientRect().top;
			}, before.key);
			return Math.abs(after - before.offset);
		})
		.toBeLessThan(5);
	await capture("anchored-prepend");
	const firstTurn = nav.getByRole("button", { name: /Jump to turn .*Long session turn 000/ });
	// The rail draws only 20 ticks and an "earlier" item, so its button count stops growing once it is full; every
	// tick names the turns loaded so far ("Jump to turn 3 of 53: …"), which does grow with each page.
	const loadedTurns = async () =>
		Number(
			/ of (\d+):/.exec(
				(await nav
					.getByRole("button", { name: /^Jump to turn / })
					.first()
					.getAttribute("aria-label")) ?? "",
			)?.[1],
		);
	for (let index = 0; index < 12 && (await firstTurn.count()) === 0; index++) {
		const loaded = await loadedTurns();
		// As above: a Home sent while the renderer still settles from the last page is lost, so it is sent again.
		await expect(async () => {
			await scroll.focus();
			await page.keyboard.press("Home");
			await expect.poll(loadedTurns, { timeout: 3_000 }).toBeGreaterThan(loaded);
		}).toPass({ timeout: 30_000 });
	}
	await firstTurn.click();
	await expect(scroll.getByText("Long session turn 000", { exact: true })).toBeVisible();
	const input = page.locator("textarea").first();
	await input.fill("Live after older history");
	await input.press("Enter");
	await expect(page.getByText("Live after older history", { exact: true })).toBeVisible();
	await expect(page.getByText("Local fixture reply", { exact: true })).toBeVisible();
	expect(errors).toEqual([]);
});
