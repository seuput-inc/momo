/**
 * Files into the composer and paths out of replies, on the fake omp. Picked
 * and dropped files appear as chips. Sending resolves the remaining chips to
 * quoted host paths or inline text. The drop overlay names files and folders. Bare path mentions in a
 * reply link only when the path exists. A file opens at the cited line in a
 * dialog and moves to Files on request. Captures: light/dark × en/ko and a narrow window.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { type ElectronApplication, expect, type Page, test } from "@playwright/test";
import { capture, exitApp, launchApp, recordsOfType, variants } from "./harness";

type Language = "en" | "ko";
type Theme = "light" | "dark";

const escapeRegExp = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

async function launch(
	language: Language,
	theme: Theme,
): Promise<{ app: ElectronApplication; page: Page; profile: string; project: string; record: string }> {
	const profile = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-composer-files-")));
	const project = path.join(profile, "project");
	const desktop = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	await Promise.all([
		fs.mkdir(path.join(project, "local"), { recursive: true }),
		fs.mkdir(path.join(project, "docs"), { recursive: true }),
		fs.mkdir(desktop),
		fs.mkdir(agent),
		fs.mkdir(path.join(profile, "outside")),
	]);
	await fs.writeFile(path.join(project, "local", "PLAN.md"), "# Fixture plan\n\nShip the markdown wave.\n");
	await fs.writeFile(path.join(project, "docs", "spec.pdf"), Buffer.from("%PDF-1.4\n%\u0000fixture\n"));
	await fs.writeFile(path.join(profile, "outside", "Quarter Report.xlsx"), Buffer.from([80, 75, 3, 4, 0]));
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({ language, themeName: theme, firstRunComplete: true }),
	);
	const record = path.join(profile, "commands.jsonl");
	const app = await launchApp({ project, desktop, agent, profile, env: { MOMO_TEST_RECORD: record } });
	const page = await app.firstWindow();
	await page.setViewportSize({ width: 1280, height: 860 });
	await page.waitForFunction(() => window.omp?.rpc != null);
	await expect
		.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
		.toBe("ready");
	return { app, page, profile, project, record };
}

for (const language of variants(["en", "ko"] as const))
	for (const theme of variants(["light", "dark"] as const))
		test(`composer takes files and replies link paths (${language} ${theme})`, async () => {
			test.setTimeout(150_000);
			const { app, page, profile, project, record } = await launch(language, theme);
			try {
				const errors: string[] = [];
				page.on("pageerror", error => errors.push(error.message));
				const input = page.locator("textarea").first();
				const box = page.locator(".omp-composer-box").first();

				// Picker: any file type. A WebView2 File object carries bytes, never a path (`fs.pathForFile` is empty in
				// the Tauri host), so each pick lands as a copy in the profile's web-uploads folder, named by its own
				// name, and is mentioned by that absolute path (quoted when it holds a space).
				const sources = [
					path.join(project, "docs", "spec.pdf"),
					path.join(profile, "outside", "Quarter Report.xlsx"),
				];
				await box.locator('input[type="file"]').setInputFiles(sources);
				const uploads = path.join(profile, "desktop", "web-uploads");
				const copy = (name: string) =>
					`${escapeRegExp(path.join(uploads, "this-computer"))}${escapeRegExp(path.sep)}[0-9a-f-]{36}${escapeRegExp(path.sep)}${escapeRegExp(name)}`;
				const chips = box.locator("[data-draft-file-cards]");
				const picked = chips.locator("[data-file-path]");
				await expect(picked).toHaveCount(2);
				await expect(input).toHaveValue("");
				for (const [index, source] of sources.entries()) {
					const chip = picked.nth(index);
					const name = path.basename(source);
					await expect(chip).toContainText(name);
					const uploaded = await chip.getAttribute("data-file-path");
					expect(uploaded).toMatch(new RegExp(`^${copy(name)}$`));
					expect(await fs.readFile(uploaded ?? "")).toEqual(await fs.readFile(source));
				}

				// A dropped file without a path (a browser blob) goes in as its text.
				await page.evaluate(() => {
					const target = document.querySelector(".omp-composer-box");
					if (!target) throw new Error("composer missing");
					const transfer = new DataTransfer();
					transfer.items.add(new File(["alpha\nbravo"], "notes.txt", { type: "text/plain" }));
					target.dispatchEvent(new DragEvent("dragenter", { bubbles: true, dataTransfer: transfer }));
				});
				await expect(box.locator(".omp-composer-drop")).toHaveText(
					language === "en" ? "Drop files or folders to attach" : "파일이나 폴더를 놓으면 첨부돼요",
				);
				await capture(page, `${language}-${theme}-drop-overlay`);
				await page.evaluate(() => {
					const target = document.querySelector(".omp-composer-box");
					if (!target) throw new Error("composer missing");
					const transfer = new DataTransfer();
					transfer.items.add(new File(["alpha\nbravo"], "notes.txt", { type: "text/plain" }));
					target.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: transfer }));
				});
				await expect(chips.locator("[data-inline-file]")).toContainText("notes.txt");
				await expect(input).toHaveValue("");
				await expect(box.locator(".omp-composer-drop")).toHaveCount(0);
				await capture(page, `${language}-${theme}-composer-files`);

				// A file-only send includes the remaining workbook and text, leaving the removed PDF out.
				const workbook = await picked.nth(1).getAttribute("data-file-path");
				await picked.first().locator("[data-strip-remove]").click();
				await expect(picked).toHaveCount(1);
				await input.press("Enter");
				await expect
					.poll(async () => (await recordsOfType(record, "prompt"))[0]?.message)
					.toBe(`@"${workbook}"\n<attachment name="notes.txt">\nalpha\nbravo\n</attachment>`);
				await expect(chips).toHaveCount(0);
				await expect(page.locator(".omp-user-bubble [data-prompt-files] [data-file-path]")).toHaveAttribute(
					"data-file-path",
					workbook ?? "",
				);
				await expect(page.locator(".omp-user-bubble")).not.toContainText("web-uploads");
				await expect(page.locator(".omp-composer-toolbar[data-turn-running]")).toHaveCount(0);

				// Replies: existing paths link, a missing one stays text.
				// Below the auto-dock width the panel must stay closed until explicitly requested.
				await page.setViewportSize({ width: 900, height: 720 });
				const aside = page.locator("aside[data-docked]");
				await expect(aside).toHaveCount(0);
				await input.fill("fixture paths");
				await input.press("Enter");
				const reply = page.locator(".omp-transcript-content .markdown-body").filter({ hasText: "src/gone.ts" });
				await expect(reply.locator('a[data-path-link="file"]')).toHaveCount(2, { timeout: 30_000 });
				await expect(reply.locator('a[data-path-link="dir"]')).toHaveText("local/");
				await expect(reply.locator("a", { hasText: "src/gone.ts" })).toHaveCount(0);
				await expect(reply.locator('a[data-path-link="file"]').first()).toHaveAttribute("title", "local/PLAN.md:3");
				await capture(page, `${language}-${theme}-path-links`);

				await reply.locator('a[data-path-link="file"]').first().click();
				const preview = page.getByRole("dialog", { name: "PLAN.md", exact: true });
				const target = '[data-line="3"][data-target-line="true"]';
				await expect(preview.locator(target)).toContainText("Ship the markdown wave.", { timeout: 15_000 });
				await expect(aside).toHaveCount(0);
				await capture(page, `${language}-${theme}-path-open`);
				await preview
					.getByRole("button", {
						name: language === "en" ? "Open in side panel" : "사이드 패널에서 열기",
						exact: true,
					})
					.click();
				await expect(preview).toHaveCount(0);
				await expect(aside.locator("[data-file-preview-title]")).toContainText("PLAN.md");
				await expect(aside.locator(target)).toContainText("Ship the markdown wave.", { timeout: 15_000 });

				if (language === "en" && theme === "dark") {
					await page.setViewportSize({ width: 720, height: 860 });
					await reply.scrollIntoViewIfNeeded();
					await capture(page, "narrow-en-dark");
				}
				expect(errors).toEqual([]);
			} finally {
				await exitApp(app);
				await fs.rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
			}
		});
