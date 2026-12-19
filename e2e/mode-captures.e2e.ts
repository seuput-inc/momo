/**
 * Goal dialog captures in English and Korean, light and dark themes, and a short window.
 * Runs only with MOMO_MODE_SHOTS=<dir> (before/after comparisons of the compact redesign).
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { cleanupSession, exitApp, launchSession, makeSessionProfile, openSessionMode } from "./harness";

const SHOTS = process.env.MOMO_MODE_SHOTS;
test.skip(!SHOTS, "set MOMO_MODE_SHOTS=<dir> to capture");

for (const language of ["en", "ko"] as const)
	for (const theme of ["light", "dark"] as const)
		test(`mode dialog captures (${language} ${theme})`, async () => {
			test.setTimeout(180_000);
			const dir = SHOTS ?? "";
			await fs.mkdir(dir, { recursive: true });
			const profile = await makeSessionProfile({ language, theme });
			const { app, page } = await launchSession(profile);
			try {
				const shoot = async (name: string) => {
					await page.mouse.move(1, 1);
					await page.screenshot({
						animations: "disabled",
						path: path.join(dir, `${language}-${theme}-${name}.png`),
						scale: "css",
					});
				};
				const dialog = page
					.locator('[role="dialog"]')
					.filter({ has: page.locator("[data-composer-modes-section]") });
				await openSessionMode(page, "modes");
				await expect(dialog).toBeVisible();
				await shoot("goal");
				// A short window: the dialog keeps inside the viewport and scrolls.
				await page.setViewportSize({ width: 1100, height: 620 });
				await page.waitForTimeout(400);
				const box = await dialog.boundingBox();
				const viewport = await page.evaluate(() => window.innerHeight);
				expect(box).not.toBeNull();
				expect((box?.y ?? -1) + (box?.height ?? 0)).toBeLessThanOrEqual(viewport);
				expect(box?.y ?? -1).toBeGreaterThanOrEqual(0);
				await shoot("goal-short-window");
				await page.keyboard.press("Escape");
				await expect(dialog).toHaveCount(0);
				// Model roles belongs to the separate Run settings popover.
				await page.locator("[data-run-settings-trigger]").click();
				const popover = page.locator('[role="dialog"]:has([data-approval-mode])');
				const roles = popover.locator("[data-run-sheet-row]").last();
				await expect(roles).toBeInViewport({ ratio: 1 });
				await shoot("run-settings-short-window");
			} finally {
				await exitApp(app);
				await cleanupSession(profile);
			}
		});
