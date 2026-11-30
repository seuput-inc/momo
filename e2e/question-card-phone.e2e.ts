import * as path from "node:path";
import { type Browser, chromium, devices, expect, type Locator, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

// A question card on a 390 × 844 phone (dev harness, touch): only its body scrolls, so each choice and the free-answer
// field take their own taps above the composer, and the card's footer (Next) stays on screen. The card frame once put
// the body in a plain block, and the composer and its model button covered the third choice and the answer field.

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser;

test.beforeAll(async () => {
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port: 0, strictPort: false, hmr: false },
		logLevel: "error",
	});
	await server.listen();
	const address = server.httpServer?.address();
	origin = `http://127.0.0.1:${typeof address === "object" && address ? address.port : 0}`;
	browser = await chromium.launch();
});

test.afterAll(async () => {
	await browser?.close();
	await server?.close();
});

/** Whether a tap at the middle of `target` lands on it (or inside it), not on whatever covers it. */
async function takesItsTap(target: Locator): Promise<boolean> {
	await target.evaluate(el => el.scrollIntoView({ block: "nearest" }));
	return target.evaluate(el => {
		const box = el.getBoundingClientRect();
		const hit = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
		return hit !== null && (el === hit || el.contains(hit));
	});
}

async function openAsk(page: Page): Promise<Locator> {
	await page.goto(`${origin}/harness.html?theme=light&lang=en`);
	await page.waitForFunction(() => window.__stores?.extensionUi !== undefined, undefined, { timeout: 90_000 });
	await page.locator(".omp-composer-box").first().waitFor({ timeout: 90_000 });
	await page.evaluate(() => {
		const store = window.__stores?.extensionUi?.getState() as { clearAll(): void; pushRequest(value: unknown): void };
		store.clearAll();
		store.pushRequest({
			type: "extension_ui_request",
			id: "phone-ask",
			method: "ask",
			questions: [
				{
					id: "q1",
					header: "Where should the fix go?",
					question:
						"The flaky row can be fixed in the test, in the component, or in both places. Which do you prefer?",
					options: [
						{ label: "In the test only", description: "Wait for the row before asserting; no product change." },
						{ label: "In the component", description: "Paint the rows synchronously on mount." },
						{ label: "Both", description: "Belt and braces, at the cost of a larger diff." },
					],
					recommended: 0,
				},
				{
					id: "q2",
					question: "Which checks should run afterwards?",
					multi: true,
					options: [{ label: "Unit tests" }],
				},
			],
		});
	});
	const card = page.locator("[data-prompt-card]");
	await expect(card).toBeVisible();
	await page.waitForTimeout(600);
	return card;
}

test("a 390 px question card scrolls its body and keeps its choices, answer field and Next above the composer", async () => {
	test.setTimeout(180_000);
	const context = await browser.newContext({
		...devices["iPhone 15"],
		viewport: { width: 390, height: 844 },
		isMobile: true,
		hasTouch: true,
		reducedMotion: "reduce",
	});
	const page = await context.newPage();
	try {
		const card = await openAsk(page);
		const composer = page.locator(".omp-composer-box").first();
		const cardBox = await card.boundingBox();
		const composerBox = await composer.boundingBox();
		expect(cardBox && composerBox && cardBox.y + cardBox.height <= composerBox.y + 1).toBe(true);
		for (const choice of ["In the test only", "In the component", "Both"])
			expect(await takesItsTap(card.locator("button", { hasText: choice }).first()), choice).toBe(true);
		const answer = card.getByRole("textbox").first();
		expect(await takesItsTap(answer), "free answer").toBe(true);
		const next = card.getByRole("button", { name: /^(Next|Submit)$/ }).first();
		await expect(next).toBeInViewport({ ratio: 1 });
		expect(await takesItsTap(next), "Next").toBe(true);
		// OMP_GUI_QUESTION_CARD_SHOT=<file.png> keeps a picture of the card as checked.
		const shot = process.env.OMP_GUI_QUESTION_CARD_SHOT;
		if (shot) await page.screenshot({ path: shot });
	} finally {
		await context.close();
	}
});
