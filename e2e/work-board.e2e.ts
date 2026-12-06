/**
 * The work board on the fake omp: a wide session pane docks this session's live state in its right
 * margin — the running subagents and the todo list here — and shifts the transcript and composer
 * columns left together. It leaves when the pane gets narrow and when the side panel opens; the
 * sidebar's usage block lists every account, grouped by provider. The board's sections, ⌥B and its folds are
 * component-tested (WorkBoard, work-board-focus). Captures go to `MOMO_WORK_BOARD_CAPTURES`
 * (default: the test output directory).
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { type ElectronApplication, expect, type Locator, type Page, test } from "@playwright/test";
import { exitApp, launchApp, variants } from "./harness";

type Language = "en" | "ko";
type Theme = "light" | "dark";

const TEXT = {
	en: { board: "Work board", closePanel: "Close side panel", now: "Now" },
	ko: { board: "작업 현황", closePanel: "사이드 패널 닫기", now: "지금" },
} as const;

interface Launched {
	app: ElectronApplication;
	page: Page;
	root: string;
}

async function launch(language: Language, theme: Theme): Promise<Launched> {
	const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-work-board-")));
	const project = path.join(root, "project");
	const desktop = path.join(root, "desktop");
	const agent = path.join(root, "agent");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({ language, themeName: theme, firstRunComplete: true }),
	);
	const app = await launchApp({
		project,
		desktop,
		agent,
		profile: root,
		env: {
			// Stock-shaped session files: the split drag needs saved sessions.
			MOMO_TEST_SESSION_FILES: "1",
		},
	});
	const page = await app.firstWindow();
	await resize(app, 1600, 900);
	await page.waitForFunction(() => window.omp?.rpc != null);
	await expect
		.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
		.toBe("ready");
	return { app, page, root };
}

const resize = (app: ElectronApplication, width: number, height: number) =>
	app.evaluate(
		({ BrowserWindow }, size) => BrowserWindow.getAllWindows()[0]?.setContentSize(size.width, size.height),
		{ width, height },
	);

/** A `bash` line the fake omp reads as a fixture command. */
async function fixture(page: Page, line: string): Promise<void> {
	const response = await page.evaluate(command => window.omp.rpc.command({ type: "bash", command }), line);
	expect(response.success).toBe(true);
}

/**
 * Sends a prompt and waits until the fake omp has run it to its end (main records the run's reply). The composer
 * delivers a prompt a task and a prefs read after Enter, so a fixture command sent once the optimistic row shows can
 * reach omp first; the prompt's turn then ends the fixture's turn and its get_state empties the todos.
 */
async function send(page: Page, text: string): Promise<void> {
	const input = page.locator("textarea").first();
	await input.fill(text);
	await input.press("Enter");
	await expect(input).toHaveValue("");
	await expect
		.poll(async () => (await page.evaluate(() => window.omp.tabs.list())).find(tab => tab.active)?.lastRun?.reply, {
			timeout: 30_000,
		})
		.toBe("Local fixture reply");
}

async function left(locator: Locator): Promise<number> {
	const box = await locator.boundingBox();
	if (!box) throw new Error("expected a box");
	return Math.round(box.x);
}

for (const language of variants(["en", "ko"] as const))
	for (const theme of variants(["light", "dark"] as const))
		test(`the work board docks in a wide pane and steps aside for a narrow one and the side panel (${language} ${theme})`, async () => {
			test.setTimeout(180_000);
			const text = TEXT[language];
			const { app, page, root } = await launch(language, theme);
			const captures = process.env.MOMO_WORK_BOARD_CAPTURES;
			if (captures) await fs.mkdir(captures, { recursive: true });
			const capture = async (stage: string) => {
				const file = `work-board-${stage}-${language}-${theme}.png`;
				await page.screenshot({
					path: captures ? path.join(captures, file) : test.info().outputPath(file),
					animations: "disabled",
					scale: "css",
				});
			};
			try {
				const errors: string[] = [];
				page.on("pageerror", error => errors.push(error.message));
				const board = page.getByRole("complementary", { name: text.board });
				const pane = page.locator(".omp-session-pane").first();

				// Nothing to show before the first turn: no board takes the margin.
				await expect(page.locator(".omp-composer-input").first()).toBeVisible({ timeout: 30_000 });
				await expect(board).toHaveCount(0);
				await expect(pane).not.toHaveAttribute("data-work-board", "");

				// A finished turn that changed no file draws no "Changed" line.
				await send(page, "hello");
				await expect(page.locator("[data-transcript-kind]").first()).toBeVisible({ timeout: 30_000 });
				await expect(board.locator('[data-board-session="changes"]')).toHaveCount(0);

				// A running subagent and a todo list: the board appears with both.
				await fixture(page, "fixture:subagents");
				await fixture(page, "fixture:todo");
				await expect(board).toBeVisible();
				await expect(pane).toHaveAttribute("data-work-board", "");
				await expect(board.getByRole("heading", { name: text.now, exact: true })).toBeVisible();
				const explore = board.locator('[data-board-agent="sa-explore"]');
				await expect(explore).toContainText("Map the settings code");
				await expect(board.locator('[data-board-agent="sa-review"]')).toHaveCount(0);
				// The plan's count is said once, by the bar in the plan's own header.
				await expect(board.locator(".omp-work-board-progress")).toContainText("0/6");
				await expect(board.locator('[data-board-section="plan"]')).toContainText("Fixture task 1");

				// The board sits in the right margin, clear of the columns, which line up with each other.
				const boardBox = await board.boundingBox();
				const shell = page.locator(".omp-composer-shell").first();
				const shellBox = await shell.boundingBox();
				const paneBox = await pane.boundingBox();
				if (!boardBox || !shellBox || !paneBox) throw new Error("expected the board, composer and pane");
				expect(boardBox.x).toBeGreaterThanOrEqual(shellBox.x + shellBox.width);
				expect(boardBox.x + boardBox.width).toBeLessThanOrEqual(paneBox.x + paneBox.width);
				expect(boardBox.y).toBeGreaterThanOrEqual(paneBox.y);
				// Columns line up; subpixel rounding of the shifted columns may differ by a pixel or two (the
				// window's width on a hosted runner is odd, so each column's half pixel rounds its own way).
				expect(
					Math.abs((await left(page.locator(".omp-transcript-row").first())) - (await left(shell))),
				).toBeLessThanOrEqual(2);
				// The dock strips that say what the board says step aside while it shows.
				await expect(page.locator("[data-workspace-island]")).toBeHidden();
				await expect(page.locator('[data-dock-card="todo"]')).toBeHidden();
				await capture("wide");

				// A narrow window has no room, even beside a narrowed column (a 1000 px window's pane is about 750 px): the
				// board goes, the columns centre again and the status strip says the plan and the running work in its
				// place, so the dock's island and todo card still step aside.
				await resize(app, 1000, 900);
				await expect(board).toHaveCount(0);
				await expect(pane).not.toHaveAttribute("data-work-board", "");
				await expect(page.locator("[data-work-strip]")).toBeVisible();
				await expect(page.locator("[data-workspace-island]")).toBeHidden();
				await expect(page.locator('[data-dock-card="todo"]')).toBeHidden();
				await capture("narrow");
				await resize(app, 1600, 900);
				await expect(board).toBeVisible();

				// Opening a subagent opens the side panel, and the board steps aside for it.
				await explore.click();
				await expect(page.locator("aside[data-docked]")).toBeVisible();
				await expect(board).toHaveCount(0);
				await expect(pane).not.toHaveAttribute("data-work-board", "");
				await expect(page.locator("[data-work-strip]")).toBeVisible();
				await expect(page.locator("[data-workspace-island]")).toBeHidden();
				await expect(page.locator('[data-dock-card="todo"]')).toBeHidden();
				await page.getByRole("button", { name: text.closePanel }).click();
				await expect(page.locator("[data-workspace-island]")).toBeHidden();
				await expect(page.locator('[data-dock-card="todo"]')).toBeHidden();
				await expect(board).toBeVisible();
				// No close: nothing would open it again.
				await expect(board.getByRole("button", { name: /hide|close|숨기기|닫기/i })).toHaveCount(0);
				expect(errors).toEqual([]);
			} finally {
				await exitApp(app);
				await fs.rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
			}
		});

test("a 30-task plan's bar stays left of its count, and the count stays in the plan's header, narrow and with large text (en light)", async () => {
	test.setTimeout(180_000);
	const { app, page, root } = await launch("en", "light");
	try {
		// The docked board itself (a narrow pane shows a chip and sheet instead, which have no plan header line).
		const board = page.locator("aside[data-work-board-panel]").first();
		await send(page, "hello");
		await fixture(page, "fixture:todo 30");
		await expect(board.locator(".omp-work-board-progress")).toContainText("15/30");
		// A window just wide enough for the board to dock, and a wide one; then each again with large text.
		for (const fontSize of [15, 20])
			for (const width of [1400, 1920]) {
				await page.evaluate(size => {
					const scaled = `${size}px`;
					document.body.style.fontSize = scaled;
					document.documentElement.style.setProperty("--gui-font-size", scaled);
				}, fontSize);
				await resize(app, width, 900);
				await expect(board, `board docked at ${width} px, ${fontSize} px text`).toBeVisible();
				const geometry = await board.locator('[data-board-section="plan"] .omp-work-board-title').evaluate(head => {
					const bar = head.querySelector("[data-progress-segments]");
					const count = head
						.querySelector(".omp-work-board-progress > span[aria-hidden]")
						?.getBoundingClientRect();
					const title = head.querySelector(".omp-work-board-zone-title")?.getBoundingClientRect();
					const headBox = head.getBoundingClientRect();
					const last = bar?.lastElementChild?.getBoundingClientRect();
					return {
						barClearOfCount: !!last && !!count && last.right <= count.left,
						barAfterTitle: !!bar && !!title && bar.getBoundingClientRect().left >= title.right,
						countInHead: !!count && count.right <= headBox.right,
					};
				});
				expect({ fontSize, width, ...geometry }).toEqual({
					fontSize,
					width,
					barClearOfCount: true,
					barAfterTitle: true,
					countInHead: true,
				});
			}
	} finally {
		await exitApp(app);
		await fs.rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
});

for (const language of variants(["en", "ko"] as const))
	for (const theme of variants(["light", "dark"] as const))
		test(`the status bar's usage popover: every sign-in of the registered OMP account, the session's own marked, the footer opens accounts (${language} ${theme})`, async () => {
			test.setTimeout(180_000);
			const { app, page, root } = await launch(language, theme);
			try {
				const captures = process.env.MOMO_WORK_BOARD_CAPTURES;
				if (captures) await fs.mkdir(captures, { recursive: true });
				const shot = async (stage: string) => {
					if (captures)
						await page.screenshot({
							path: path.join(captures, `status-usage-${stage}-${language}-${theme}.png`),
							animations: "disabled",
							scale: "css",
						});
				};
				// A desktop window's usage opens from the status bar (the owner's decision, 25 Nov 2026): the core's overview of
				// the registered accounts (the profile's one OMP account), a row per provider its omp reports.
				const strip = page.locator("[data-status-usage]");
				const panel = page.locator('[data-usage-panel="popover"]');
				const rows = panel.locator("[data-usage-entry]");
				// No footer usage block on a desktop window, and the strip stands with its label before anything is measured.
				await expect(page.locator("[data-rail-pin='usage']")).toHaveCount(0);
				await expect(strip).toContainText(language === "en" ? "Usage" : "사용");

				// Providers the fixture adds with each count, and the sign-ins they hold in all.
				for (const count of [1, 2, 3, 5]) {
					await fixture(page, `fixture:usage-accounts:${count}`);
					await page.reload();
					await page.waitForFunction(() => window.omp?.rpc != null);
					await expect(page.locator("[data-usage-chip]").first()).toBeVisible();
					await strip.click();
					await expect(rows).toHaveCount(count);
					// Most used first (the default order): the fixture gives each later provider more.
					await expect(panel.locator("[data-usage-sort]")).toHaveAttribute("data-usage-sort", "usage:desc");
					// Detailed: each row's windows with their share; the reset rides the row's title.
					const first = rows.first();
					await expect(first.locator('[data-usage-window="5h"]')).toContainText(/\d+%/);
					await expect(first.locator('[data-usage-window="7d"]')).toContainText(/\d+%/);
					await expect(first.locator("[data-usage-reset]")).toBeVisible();
					// The session's own sign-in is marked, and only it.
					await expect(panel.locator("[data-usage-in-use]")).toHaveCount(1);
					await expect(
						panel.locator('[data-usage-credential="me@example.com (me…)"] [data-usage-in-use]'),
					).toContainText(language === "en" ? "In use" : "사용 중");
					if (count >= 2) {
						// Open the provider to see both Claude sign-ins.
						const row = panel.locator(
							'[data-usage-credential="side@example.com"], [data-usage-credential="work@example.com"]',
						);
						await row.locator("button").first().click();
						const detail = page.locator("[data-usage-detail-panel]");
						for (const address of ["side@example.com", "work@example.com"]) {
							await expect(detail).toContainText(address);
						}
						const back = detail.locator("[data-usage-detail-back]");
						if (await back.isVisible()) await back.click();
						else await row.locator("button").first().click();
					}
					// The rows scroll, but the whole panel (header too) stays inside its cap over the status bar.
					const scroller = await panel.evaluate(panel => {
						const rem = Number.parseFloat(getComputedStyle(document.documentElement).fontSize);
						return {
							height: panel.getBoundingClientRect().height,
							cap: Math.min(36 * rem, innerHeight),
							overflowY: getComputedStyle(panel.querySelector("[data-usage-rows]") as Element).overflowY,
						};
					});
					expect(scroller.height).toBeLessThanOrEqual(scroller.cap + 1);
					expect(scroller.overflowY).toBe("auto");
					await shot(`${count}`);
					await page.keyboard.press("Escape");
				}
				await strip.click();
				await panel.locator("[data-usage-manage]").click();
				await expect(page.locator('button[data-destination="settings"]')).toHaveAttribute("aria-current", "page");
			} finally {
				await exitApp(app);
				await fs.rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
			}
		});

async function expectPromptRoom(page: Page, hasStrip: boolean) {
	await expect(async () => {
		const bounds = await page.locator(".omp-session-pane").evaluate(pane => {
			const transcript = pane.querySelector(".omp-transcript-editorial")?.getBoundingClientRect();
			const dock = pane.querySelector("[data-workspace-dock]");
			const region = dock?.closest(".omp-composer-region")?.getBoundingClientRect();
			const ask = pane.querySelector<HTMLElement>(".omp-ask-dock");
			const card = ask?.querySelector("[data-prompt-card]");
			if (!transcript || !region || !ask || !card) throw new Error("Missing transcript, dock or question card");
			return {
				transcript: transcript.height,
				gap: region.top - transcript.bottom,
				strip: pane.querySelector(".omp-work-strip")?.getBoundingClientRect().height ?? 0,
				card: Number.parseFloat(getComputedStyle(card).height), // Before the entrance transform.
				dockCards: dock?.querySelector('[data-testid="workspace-dock"]')?.getBoundingClientRect().height ?? 0,
				room: Number.parseFloat(ask.style.getPropertyValue("--sc-prompt-room")),
			};
		});
		const numbers = JSON.stringify(bounds);
		expect(bounds.transcript, numbers).toBeGreaterThanOrEqual(240);
		expect(bounds.strip > 0, numbers).toBe(hasStrip);
		expect(Math.abs(bounds.gap - bounds.strip), numbers).toBeLessThanOrEqual(1);
		// The card can reclaim the dock's scrolling cards and the transcript above its floor, in this same layout.
		const ceiling = Math.floor(bounds.card + bounds.dockCards + bounds.transcript - 240);
		expect(Math.abs(bounds.room - ceiling), numbers).toBeLessThanOrEqual(1);
	}).toPass({ timeout: 5_000 });
}

test("after a session switch in the same tab, the room above the composer follows the work strip coming and going (en light)", async () => {
	test.setTimeout(180_000);
	const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-work-board-switch-")));
	const [project, desktop, agent] = ["project", "desktop", "agent"].map(name => path.join(root, name));
	await Promise.all([project, desktop, agent].map(dir => fs.mkdir(dir)));
	await fs.writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ language: "en", firstRunComplete: true }));
	// A stored session of this folder, which the session picker switches the tab to in place.
	const stored = path.join(agent, "sessions", "seeded", "switched-1.jsonl");
	await fs.mkdir(path.dirname(stored), { recursive: true });
	const at = new Date().toISOString();
	await fs.writeFile(
		stored,
		`${[
			{ type: "title", v: 1, title: "The switched session", updatedAt: at },
			{ type: "session", version: 3, id: "switched-1", timestamp: at, cwd: project },
			{ type: "message", id: "s-1", parentId: null, timestamp: at, message: { role: "user", content: "Earlier" } },
			{
				type: "message",
				id: "s-2",
				parentId: "s-1",
				timestamp: at,
				message: { role: "assistant", content: [{ type: "text", text: "Earlier answer" }] },
			},
		]
			.map(line => JSON.stringify(line))
			.join("\n")}\n`,
	);
	const app = await launchApp({ project, desktop, agent, profile: root, env: { MOMO_TEST_SESSION_FILES: "1" } });
	try {
		const page = await app.firstWindow();
		const errors: string[] = [];
		page.on("pageerror", error => errors.push(error.message));
		await resize(app, 1600, 1000);
		await page.waitForFunction(() => window.omp?.rpc != null);
		await expect
			.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
			.toBe("ready");
		await send(page, "hello");
		const [tab] = await page.evaluate(() => window.omp.tabs.list());

		// The session picker switches this tab to the stored session: still one tab, now on the other file.
		const option = page.getByRole("option").filter({ hasText: "The switched session" });
		await expect(async () => {
			if (!(await page.getByRole("dialog").isVisible())) await page.keyboard.press("ControlOrMeta+Shift+F");
			await expect(option).toBeVisible({ timeout: 5_000 });
		}).toPass({ timeout: 30_000 });
		await option.click();
		await expect
			.poll(async () => (await page.evaluate(() => window.omp.tabs.list())).map(entry => entry.sessionPath), {
				timeout: 30_000,
			})
			.toEqual([stored]);
		expect((await page.evaluate(() => window.omp.tabs.list()))[0]?.tabId).toBe(tab?.tabId);
		await expect(page.getByText("Earlier answer")).toBeVisible({ timeout: 30_000 });

		// A plan and an 8-option question: the board docks beside the pane, no strip; the transcript keeps its floor.
		await fixture(page, "fixture:todo");
		await fixture(page, "fixture:select 8");
		await expect(page.locator("[data-prompt-card]")).toContainText("Follow-up 8");
		await expect(page.locator("aside[data-work-board-panel]")).toBeVisible();
		await expectPromptRoom(page, false);

		// The side panel takes the board's margin: the strip occupies its own row above the dock.
		await page.keyboard.press("ControlOrMeta+j");
		await expect(page.locator("[data-work-strip]")).toBeVisible();
		await expectPromptRoom(page, true);

		// Closed again: the strip goes and the room comes back.
		await page.keyboard.press("ControlOrMeta+j");
		await expect(page.locator("[data-work-strip]")).toHaveCount(0);
		await expectPromptRoom(page, false);
		expect(errors).toEqual([]);
	} finally {
		await exitApp(app);
		await fs.rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
});
