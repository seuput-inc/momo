/**
 * The usage popover's 0.128.0 regression (three Claude sign-ins, one blocked in use), opened from a desktop window's
 * status bar (the owner's decision, 25 Nov 2026; a phone or tablet keeps the sidebar footer's). Chromium measures the
 * cap, wrapping and clipping that linkedom cannot; the popover's behaviour stays in components/usage/UsagePanel.test.tsx.
 * The same made-up reports feed the fake omp's blocked-account parity sheet.
 */
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import { chromium, expect, test } from "@playwright/test";
import { createServer } from "vite";

// One test owns its server and browser, so no fixture state crosses tests or workers.
test("the status bar's usage popover shows all three sign-ins and their windows above the bar", async () => {
	const probe = createNetServer();
	const listening = Promise.withResolvers<void>();
	probe.once("error", listening.reject);
	probe.listen(0, "127.0.0.1", listening.resolve);
	await listening.promise;
	const address = probe.address();
	if (typeof address !== "object" || !address) throw new Error("expected a listening port");
	const port = address.port;
	const closed = Promise.withResolvers<void>();
	probe.close(error => (error ? closed.reject(error) : closed.resolve()));
	await closed.promise;
	const server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port, strictPort: true },
		logLevel: "error",
	});
	const browser = await chromium.launch();
	try {
		await server.listen();
		const page = await browser.newPage({ viewport: { width: 1280, height: 860 } });
		await page.addInitScript(() => localStorage.setItem("omp.sidebarWidth", "227"));
		await page.goto(`http://127.0.0.1:${port}/harness.html?theme=dark&lang=ko&usage=blocked&platform=darwin`);
		await page.locator("[data-status-usage]").click();
		const block = page.locator('[data-usage-panel="popover"]');
		const scroller = block.locator("[data-usage-rows]");
		const rows = block.locator("[data-usage-entry]");
		await expect(rows).toHaveCount(1);
		await expect(block.locator("[data-usage-in-use]")).toHaveCount(1);
		// The active sign-in supplies the provider summary.
		await expect(block.locator("[data-usage-window]")).toHaveCount(3);
		await expect(block.locator("[data-usage-reset]")).toHaveCount(1);
		for (const height of [860, 560]) {
			await page.setViewportSize({ width: 1280, height });
			const geometry = await block.evaluate(element => {
				const box = element.getBoundingClientRect();
				const scroller = element.querySelector("[data-usage-rows]")?.getBoundingClientRect();
				const bar = document.querySelector("[data-status-bar]")?.getBoundingClientRect();
				return {
					height: box.height,
					top: box.top,
					bottom: box.bottom,
					barTop: bar?.top ?? innerHeight,
					minimumFont: Math.min(
						...[...element.querySelectorAll("[data-usage-window] span, [data-usage-reset]")].map(cell =>
							Number.parseFloat(getComputedStyle(cell).fontSize),
						),
					),
					visibleProviders: [...element.querySelectorAll("[data-usage-entry]")].filter(row => {
						const rect = row.getBoundingClientRect();
						return scroller && rect.top >= scroller.top - 0.5 && rect.bottom <= scroller.bottom + 0.5;
					}).length,
				};
			});
			expect(geometry.top, "the popover stays on screen").toBeGreaterThanOrEqual(0);
			expect(geometry.bottom, "the popover opens above the status bar").toBeLessThanOrEqual(geometry.barTop);
			expect(geometry.visibleProviders, "the provider row is visible").toBe(1);
			expect(geometry.minimumFont, "values and resets retain readable type").toBeGreaterThanOrEqual(12);
			// Every window's label and percentage remain readable at this width.
			const cut = await block.locator("[data-usage-window] span, [data-usage-reset]").evaluateAll(
				elements =>
					elements.filter(element => {
						if (element.closest('[role="progressbar"]') || element.getAttribute("role") === "progressbar")
							return false;
						return element.scrollWidth > element.clientWidth + 1;
					}).length,
			);
			expect(cut, "no window label, percentage or reset is cut").toBe(0);
			await test.info().attach(`geometry-${height}`, {
				body: JSON.stringify({ viewportHeight: height, ...geometry, cut }),
				contentType: "application/json",
			});
			expect(await scroller.evaluate(element => element.scrollHeight <= element.clientHeight)).toBe(true);
			await page.screenshot({ path: test.info().outputPath(`status-usage-${height}.png`) });
		}
		await rows.locator("button").first().click();
		const detail = page.locator("[data-usage-detail-panel]");
		await expect(detail.locator("[data-usage-account]")).toHaveCount(3);
		await expect(detail.locator("[data-usage-detail-window]")).toHaveCount(8);
		await page.setViewportSize({ width: 760, height: 560 });
		await expect(block).toBeHidden();
		await detail.locator("[data-usage-detail-back]").click();
		await expect(block).toBeVisible();
		await page.goto(`http://127.0.0.1:${port}/harness.html?theme=dark&lang=ko&usage=windows&platform=darwin`);
		await page.locator("[data-status-usage]").click();
		const wideLast = rows.last();
		await wideLast.scrollIntoViewIfNeeded();
		// A sign-in with five windows keeps each window's own name beside its share, in order.
		const identities = await wideLast
			.locator("[data-usage-window]")
			.evaluateAll(cells =>
				cells.map(cell => [cell.firstElementChild?.textContent, cell.lastElementChild?.textContent]),
			);
		expect(identities).toEqual([
			["5h", "19%"],
			["주간", "100%"],
			["Fable", "100%"],
			["Opus", "25%"],
			["Sonnet", "50%"],
		]);
		await page.screenshot({ path: test.info().outputPath("status-usage-five-windows.png") });

		await page.goto(
			`http://127.0.0.1:${port}/harness.html?theme=dark&lang=ko&usage=figures&platform=darwin&rail=all`,
		);
		await page.locator('button[data-destination="insights"]').click();
		await page.getByRole("tab", { name: "사용량", exact: true }).click();
		await expect(page.locator('[data-usage-fact="usage.note.overageBalance"] dd')).toHaveText("$12.50");
		await expect(page.locator('[data-usage-fact="usage.note.overageRequests"] dd')).toHaveText("17");
		await expect(page.getByRole("tab", { name: "사용량", exact: true })).toHaveAttribute("aria-selected", "true");
		await page.evaluate(async () => {
			await Promise.all(
				document
					.getAnimations()
					.filter(animation => animation.effect?.getComputedTiming().iterations !== Infinity)
					.map(animation => animation.finished.catch(() => undefined)),
			);
			const frame = Promise.withResolvers<void>();
			requestAnimationFrame(() => frame.resolve());
			await frame.promise;
		});
		await page.screenshot({ path: test.info().outputPath("usage-note-figures.png") });
	} finally {
		await browser.close();
		await server.close();
	}
});
