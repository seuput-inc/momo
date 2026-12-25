/**
 * The session's work in the two places it lives (#47/#48, the 5.2 work surface): the side panel on a wide window
 * (it opens by itself at 1200 px and up), else the composer's work rail, whose last part (a chevron) opens the work
 * board above the composer. Nothing about the work shows around the composer beside the open panel. A phone's rail is
 * one line with one way in (#121): it opens the work sheet, which holds the usage meters, the panel's view and the
 * board's zones that view does not list; the helpers below reach the board in either place.
 */
import { expect, type Locator, type Page } from "@playwright/test";

/** The docked side panel. */
export const dockedPanel = (page: Page): Locator => page.locator("aside[data-docked]");

/** The work rail: the composer's first line while the side panel is closed. */
export const workRail = (page: Page): Locator => page.locator("[data-work-rail-line]").first();

/**
 * The docked side panel, opened when it starts closed: a wide window opens it by itself (#47) and then draws no toggle
 * in the title bar, so a click on the toggle would wait for one that never comes.
 */
export async function openSidePanel(page: Page): Promise<Locator> {
	const panel = dockedPanel(page);
	const toggle = page.locator('[data-tour="panel"]');
	await panel.or(toggle).first().waitFor();
	if (!(await panel.isVisible())) await toggle.click();
	await panel.waitFor();
	return panel;
}

/**
 * Close the side panel when it shows, so the work folds into the composer's rail. A window that just got narrower
 * closes the panel by itself a moment later, and its button may go before the click lands; a panel that stays up with
 * no button to press still fails.
 */
export async function closeSidePanel(page: Page): Promise<void> {
	const panel = dockedPanel(page);
	if (!(await panel.isVisible())) return;
	await page
		.getByRole("button", { name: /^(Close side panel|사이드 패널 닫기)$/ })
		.first()
		.click({ timeout: 10_000 })
		.catch(async (error: unknown) => {
			if (await panel.isVisible()) throw error;
		});
	await panel.waitFor({ state: "hidden" });
}

/**
 * Give the shown session an open todo, so its rail and the board behind it stay (#73): finished children alone raise
 * no rail, and one whose children stop running (or whose paired computer drops out) takes the open board with it.
 */
export async function keepSessionRail(page: Page): Promise<void> {
	const todo = await page.evaluate(() => window.omp.rpc.command({ type: "bash", command: "fixture:todo" }));
	expect(todo).toMatchObject({ success: true });
}

/** A phone's rail line: the one tap target that opens the work sheet. */
export const railOpener = (page: Page): Locator => page.locator("[data-rail-open-sheet]").first();

/** A phone's work sheet: the meters, the panel's view (a bot's Home, a session's Work view) and the board's zones. */
export const workSheet = (page: Page): Locator => page.locator('[data-sheet-kind="work-rail"]');

/** What the board says while closed, as read aloud: the chevron's status line, or beside a phone's rail line. */
export const workBoardStatus = (page: Page): Locator =>
	page.locator("[data-work-chip] [role=status], [data-rail-status]").first();

/** The work board's panel above the rail, or its part of a phone's work sheet, while open (not one still leaving). */
export const workBoardPanel = (page: Page): Locator =>
	page.locator('[data-work-strip-panel]:not([data-leaving]), [data-sheet-kind="work-rail"] [data-work-sheet-board]');

/**
 * Open the work board from the rail (closing the side panel first): its chevron, or a phone's line, whose sheet holds
 * it. Returns the board.
 */
export async function openWorkBoard(page: Page): Promise<Locator> {
	await closeSidePanel(page);
	const panel = workBoardPanel(page);
	if (!(await panel.isVisible())) await page.locator("[data-work-chip], [data-rail-open-sheet]").first().click();
	await panel.waitFor();
	return panel.locator("[data-work-board-panel]");
}

/** Fold the board away again: the chevron's second tap, or the phone sheet's close. */
export async function closeWorkBoard(page: Page): Promise<void> {
	const sheet = workSheet(page);
	if (await sheet.isVisible()) await sheet.locator("[data-dialog-close]").first().click();
	else if (await workBoardPanel(page).isVisible()) await page.locator("[data-work-chip]").first().click();
	await workBoardPanel(page).waitFor({ state: "hidden" });
}

/** Open the work board and one of its zones (`now`, `plan`, …) from its summary line; returns the open board panel. */
export async function openWorkBoardZone(page: Page, zone: string): Promise<Locator> {
	await openWorkBoard(page);
	const panel = workBoardPanel(page);
	const line = panel.locator(`[data-board-summary="${zone}"]`);
	await line
		.or(panel.locator(`[data-board-section="${zone}"]`))
		.first()
		.waitFor();
	if (await line.isVisible()) await line.click();
	return panel;
}
