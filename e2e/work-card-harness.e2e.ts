/**
 * The work card's real layout on the dev harness (`vite.harness.config.ts`), at a desktop's and a phone's width (#1005):
 * a settled head draws every activity as an icon and its count and cuts none, the live preview is three and a half
 * rows, and an open list of ten or more rows scrolls inside the card, then hands the scroll on to the transcript.
 */
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { freePort } from "./fixture/test-ports";

let server: ViteDevServer | undefined;
let origin = "";

test.beforeAll(async () => {
	const port = await freePort();
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port, strictPort: true },
		logLevel: "error",
	});
	await server.listen();
	origin = `http://127.0.0.1:${port}`;
});

test.afterAll(async () => {
	await server?.close();
});

for (const look of [
	{ name: "desktop", viewport: { width: 1440, height: 900 }, hasTouch: false, row: 36 },
	{ name: "phone", viewport: { width: 390, height: 844 }, hasTouch: true, row: 44 },
]) {
	test.describe(look.name, () => {
		test.use({ viewport: look.viewport, hasTouch: look.hasTouch });

		test("a running card shows three and a half rows", async ({ page }) => {
			const list = page.locator(".omp-execution-group[data-live-steps] .omp-process-group");
			// The harness sets the run going once, 1.5 s after it boots (dev-harness/boot.ts). A page still loading its
			// transcript then misses it for good, so only a fresh load helps.
			await expect(async () => {
				await page.goto(`${origin}/harness.html?theme=light&lang=en&card=live`);
				await expect(list).toBeVisible({ timeout: 10_000 });
			}).toPass({ timeout: 50_000 });
			await expect(list.locator(":scope > [data-flip-key]")).toHaveCount(4);
			await expect
				.poll(() => list.evaluate(element => [...element.children].map(row => row.getBoundingClientRect().height)))
				.toEqual([look.row / 2, look.row, look.row, look.row]);
			await expect(list.locator(":scope > [data-step-peek][inert]")).toHaveCount(1);
			await expect(list.locator(":scope > :last-child [data-step-state='running']")).toBeVisible();
		});

		test("a settled card counts in icons and scrolls a long list inside itself", async ({ page }) => {
			await page.goto(`${origin}/harness.html?theme=light&lang=en&card=pass`);
			const card = page.locator(".omp-execution-group").last();
			const head = card.locator(".omp-execution-group-header");
			await expect(head).toBeVisible({ timeout: 30_000 });
			await expect(head).toHaveAttribute("aria-label", /^\d+ tools · 3 skills · 2 agents · /);
			// The longest head: a goal beside the counts. It gives way, the counts do not.
			await card.locator(".omp-work-narrative").evaluate(title => {
				title.textContent = "Ship a work board that reads at a glance on a phone, a tablet and a 4K monitor alike";
			});
			const parts = await card.locator(".omp-summary-line").evaluate(line => {
				const box = line.getBoundingClientRect();
				return [...line.querySelectorAll(".omp-summary-part")].map(part => {
					const rect = part.getBoundingClientRect();
					return {
						icon: part.querySelectorAll("svg").length,
						whole: rect.right <= box.right + 1 && rect.bottom <= box.bottom + 1,
					};
				});
			});
			expect(parts).toEqual(Array(3).fill({ icon: 1, whole: true }));

			await head.click();
			const list = card.locator(".omp-step-scroll[data-scroll]");
			await expect(list).toBeVisible();
			const box = await list.evaluate(element => ({ height: element.clientHeight, content: element.scrollHeight }));
			expect(box.height).toBeCloseTo(look.row * 9.5, 0);
			expect(box.content).toBeGreaterThanOrEqual(look.row * 10);

			await list.scrollIntoViewIfNeeded();
			await list.hover();
			await page.mouse.wheel(0, box.content);
			await expect
				.poll(() => list.evaluate(element => element.scrollHeight - element.clientHeight - element.scrollTop))
				.toBeLessThanOrEqual(1);
			// At its end the list lets the page go on: it must not trap the reader.
			await expect(list).toHaveCSS("overscroll-behavior-y", "auto");
		});
	});
}
