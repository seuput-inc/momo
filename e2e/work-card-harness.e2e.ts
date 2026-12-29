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

		test("a settled head shows all five counts whole, each with its own tooltip", async ({ page }) => {
			await page.goto(`${origin}/harness.html?theme=light&lang=en&card=pass&activities=all`);
			const card = page.locator(".omp-execution-group").last();
			const head = card.locator(".omp-execution-group-header");
			await expect(head).toBeVisible({ timeout: 30_000 });
			// The time and five two-digit figures beside a long goal.
			await expect(card.locator(".omp-work-narrative")).toContainText("Ship a work board");
			await expect(card.locator(".omp-execution-group-duration")).toBeVisible();
			const counts = card.locator(".omp-summary-part[title]");
			await expect(counts).toHaveCount(5);
			const seen = await counts.evaluateAll(parts =>
				parts.map(part => {
					const rect = part.getBoundingClientRect();
					// Every ancestor that clips must hold the part whole, and the pointer must land on it from edge to edge.
					let whole = rect.width > 0 && rect.left >= 0 && rect.right <= innerWidth;
					for (
						let box = part.parentElement;
						box && !box.matches(".omp-execution-group");
						box = box.parentElement
					) {
						const style = getComputedStyle(box);
						if (style.display === "contents" || (style.overflowX === "visible" && style.overflowY === "visible"))
							continue;
						const clip = box.getBoundingClientRect();
						whole &&= rect.right <= clip.right + 1 && rect.bottom <= clip.bottom + 1;
					}
					const y = rect.top + rect.height / 2;
					const hit = [rect.left + 1, rect.left + rect.width / 2, rect.right - 1].every(
						x => document.elementFromPoint(x, y)?.closest("[title]") === part,
					);
					return { figure: part.querySelector("[data-count]")?.getAttribute("data-count"), whole, hit };
				}),
			);
			expect(seen.map(part => part.figure)).toEqual(["12", "23", "3", "12", "2"]);
			for (const part of seen) expect(part).toMatchObject({ whole: true, hit: true });
			for (const part of await counts.all()) {
				// Playwright itself fails a hover that lands on something else, the head's Copy button included.
				await part.hover();
				expect(await part.evaluate(element => element.matches(":hover"))).toBe(true);
			}
			await expect(counts.first()).toHaveAttribute("title", "12 thoughts");
			// A click on a count still opens the card, as one beside them does.
			await counts.nth(2).click();
			await expect(head).toHaveAttribute("aria-expanded", "true");
			// The toggle's hit area covers the title, which Playwright would report as a covered click.
			await card.locator(".omp-work-narrative").click({ force: true });
			await expect(head).toHaveAttribute("aria-expanded", "false");
		});

		test("a long run of reads scrolls inside the card once opened", async ({ page }) => {
			await page.goto(`${origin}/harness.html?theme=light&lang=en&card=one&reads=12`);
			const card = page.locator(".omp-execution-group").last();
			await card.locator(".omp-execution-group-header").click({ timeout: 30_000 });
			await expect(card.locator(".omp-step-scroll").first()).not.toHaveAttribute("data-scroll");
			await card.locator(".omp-read-group-header").click();
			const list = card.locator(".omp-read-group-body[data-scroll]");
			await expect.poll(() => list.evaluate(element => element.clientHeight)).toBe(look.row * 9.5);
			await list.scrollIntoViewIfNeeded();
			await list.hover();
			await page.mouse.wheel(0, 2_000);
			await expect(list.locator(".omp-tool-card").last()).toBeInViewport({ ratio: 1 });
			// In a list that already scrolls, the reads are part of that one scroll.
			await page.goto(`${origin}/harness.html?theme=light&lang=en&card=pass&reads=12`);
			await card.locator(".omp-execution-group-header").click({ timeout: 30_000 });
			await card.locator(".omp-read-group-header").click();
			await expect(card.locator(".omp-step-scroll[data-scroll]").first()).toHaveCSS("overflow-y", "auto");
			await expect(list).toHaveCSS("overflow-y", "visible");
			await expect(list.locator(".omp-tool-card")).toHaveCount(12);
		});
	});
}

test("Copy stays beside the counts when they wrap below a long title", async ({ page }) => {
	await page.goto(`${origin}/harness.html?theme=light&lang=ko&card=pass&activities=all`);
	const card = page.locator(".omp-execution-group").last();
	const title = card.locator(".omp-work-narrative");
	const copy = card.locator(".omp-work-copy");
	const head = card.locator(".omp-execution-group-header");
	await expect(title).toContainText("Ship a work board", { timeout: 30_000 });
	for (const width of [480, 1440, 320, 480]) {
		await page.setViewportSize({ width, height: 900 });
		await head.hover();
		const box = await title.boundingBox();
		const button = await copy.boundingBox();
		if (!box || !button) throw new Error("Missing work title or Copy");
		expect(button.x >= box.x + box.width || button.y >= box.y + box.height).toBe(true);
		await copy.hover();
		if (width === 480) {
			// The lower edge of the title directly above Copy is still part of the disclosure.
			await page.mouse.click(button.x + button.width / 2, box.y + box.height - 2);
			await expect(head).toHaveAttribute("aria-expanded", "true");
			await head.click();
		}
	}
});

test("an unbroken todo wraps and the last task and fold control stay reachable", async ({ page }) => {
	await page.goto(`${origin}/harness.html?theme=dark&lang=ko&card=one&todos=long`);
	const card = page.locator(".omp-execution-group").last();
	const toggle = card.locator(".omp-work-todo-toggle");
	const list = card.locator(".omp-work-todo-list");
	await toggle.click({ timeout: 30_000 });
	await expect(list.locator("li")).toHaveCount(24);
	for (const width of [320, 900, 320]) {
		await page.setViewportSize({ width, height: 900 });
		for (const box of [card.locator(".omp-work-context"), list]) {
			expect(await box.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
		}
		await expect(toggle.locator("svg").last()).toBeInViewport({ ratio: 1 });
	}
	await list.hover();
	await page.mouse.wheel(0, await list.evaluate(el => el.scrollHeight));
	await expect(list.locator("li").last()).toBeInViewport({ ratio: 1 });
	await toggle.click();
	await expect(list).toHaveCount(0);
});

test("a step name stays inside its action beside the diff and duration at high zoom", async ({ page }) => {
	// The CSS viewport of a 320 px window at 150% browser zoom.
	await page.setViewportSize({ width: 213, height: 720 });
	await page.goto(`${origin}/harness.html?theme=light&lang=ko&card=pass`);
	const card = page.locator(".omp-execution-group").last();
	await card.locator(".omp-execution-group-header").click({ timeout: 30_000 });
	const edit = card.locator('[data-tool-call-id="card-edit"] .omp-tool-action');
	await expect(edit.locator(".omp-tool-name")).toBeVisible();
	expect(await edit.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
	const target = edit.locator(".omp-tool-summary");
	await expect(target).toHaveCSS("opacity", "0");
	await page.setViewportSize({ width: 900, height: 720 });
	await expect(target).toHaveCSS("opacity", "1");
});
