/**
 * The session's work in the two places it lives (#47/#48, the 5.2 work surface): the side panel on a wide window
 * (it opens by itself at 1200 px and up), else the composer's work rail, whose last part (a chevron) opens the work
 * board above the composer. Nothing about the work shows around the composer beside the open panel.
 */
import type { Locator, Page } from "@playwright/test";

/** The docked side panel. */
export const dockedPanel = (page: Page): Locator => page.locator("aside[data-docked]");

/** The work rail: the composer's first line while the side panel is closed. */
export const workRail = (page: Page): Locator => page.locator("[data-work-rail-line]").first();

/** Close the side panel when it shows, so the work folds into the composer's rail. */
export async function closeSidePanel(page: Page): Promise<void> {
	const panel = dockedPanel(page);
	if (!(await panel.isVisible())) return;
	await page
		.getByRole("button", { name: /^(Close side panel|사이드 패널 닫기)$/ })
		.first()
		.click();
	await panel.waitFor({ state: "hidden" });
}

/** The work board's panel above the rail, while open (not one still leaving). */
export const workBoardPanel = (page: Page): Locator => page.locator("[data-work-strip-panel]:not([data-leaving])");

/** Open the work board from the rail's chevron (closing the side panel first); returns the board inside it. */
export async function openWorkBoard(page: Page): Promise<Locator> {
	await closeSidePanel(page);
	const panel = workBoardPanel(page);
	if (!(await panel.isVisible())) await page.locator("[data-work-chip]").first().click();
	await panel.waitFor();
	return panel.locator("[data-work-board-panel]");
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
