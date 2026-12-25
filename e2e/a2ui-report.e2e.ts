/**
 * The report components an agent draws with `momo_a2ui` (ImageCompare, Gallery, KeyValue, Steps, FileTree, Accordion),
 * in a chat on the dev harness: laid out by a real browser, which the component tests' linkedom does not do. The
 * comparison's divider follows a mouse, a finger, a click and the arrow keys, a vertical swipe on it scrolls the chat,
 * and nothing is wider than the reply. 1280×900 and 390×844, light and dark. The pictures are local paths the page
 * reads through `fs.readImage`, as on a computer. MOMO_A2UI_REPORT_SHOTS=<dir> writes captures.
 */
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, test } from "@playwright/test";
import sharp from "sharp";
import { createServer, type ViteDevServer } from "vite";
import { captureTo } from "./harness";

const SHOTS = process.env.MOMO_A2UI_REPORT_SHOTS;

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser | undefined;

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

interface Look {
	page: string;
	panel: string;
	ink: string;
	accent: string;
	row: number;
	width?: number;
	height?: number;
}

/** A drawn settings window, so a before and an after differ the way two screenshots do. */
async function screenshot({ page, panel, ink, accent, row, width = 1200, height = 720 }: Look): Promise<string> {
	const side = Math.round(width * 0.22);
	const rows = Array.from({ length: Math.floor((height - 130) / row) }, (_, at) => {
		const y = 110 + at * row;
		const w = (width - side - 140) * (0.45 + ((at * 7) % 5) / 10);
		return `<rect x="${side + 32}" y="${y}" width="${width - side - 64}" height="${row - 8}" rx="6" fill="${panel}"/><rect x="${side + 48}" y="${y + row / 2 - 10}" width="${w}" height="10" rx="5" fill="${ink}" opacity="0.7"/>`;
	}).join("");
	const nav = Array.from(
		{ length: 7 },
		(_, at) =>
			`<rect x="20" y="${100 + at * 38}" width="${side - 60 - (at % 3) * 24}" height="12" rx="6" fill="${ink}" opacity="${at === 2 ? 0.9 : 0.35}"/>`,
	).join("");
	const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}"><rect width="100%" height="100%" fill="${page}"/><rect width="${side}" height="100%" fill="${panel}"/>${nav}<rect x="${side + 32}" y="36" width="260" height="30" rx="8" fill="${accent}"/>${rows}</svg>`;
	const png = await sharp(Buffer.from(svg)).png().toBuffer();
	return `data:image/png;base64,${png.toString("base64")}`;
}

const LIGHT = { page: "#faf8f5", panel: "#ece7df", ink: "#4a4640", accent: "#c8713f" };
const NEW = { page: "#ffffff", panel: "#f0f1f4", ink: "#23262d", accent: "#e8794a" };
const DARK = { page: "#17181b", panel: "#25272c", ink: "#e6e7ea", accent: "#f0936a" };

const REPORT = [
	{
		id: "root",
		component: "Column",
		children: ["compare", "stats", "facts", "steps", "shots", "strip", "tree", "more"],
	},
	{
		id: "compare",
		component: "ImageCompare",
		before: "/shots/before.png",
		after: "/shots/after.png",
		caption: "설정 목록: 행 높이 68 → 40 px, 한 화면에 14행",
	},
	{ id: "stats", component: "Row", children: ["s1", "s2", "s3"] },
	{
		id: "s1",
		component: "Stat",
		label: "Tests",
		value: "1,204",
		delta: "+38",
		tone: "success",
		trend: [20, 22, 21, 27, 30, 38],
	},
	{ id: "s2", component: "Stat", label: "Build", value: "48 s", delta: "-12%", trend: [71, 66, 68, 59, 61, 52, 48] },
	{ id: "s3", component: "Stat", label: "Rows", value: "14", caption: "8 before" },
	{
		id: "facts",
		component: "KeyValue",
		items: [
			{ label: "Branch", value: "feat/dense-settings", code: true },
			{ label: "Commit", value: "3f9c2ab", code: true },
			{ label: "Checks", value: "Passed", tone: "success" },
			{ label: "Row height", value: "68 → 40 px" },
			{ label: "First screen JS", value: "+0.4 KB" },
			{ label: "검토", value: "모모" },
		],
	},
	{
		id: "steps",
		component: "Steps",
		items: [
			{ title: "Reproduce at 390 px", status: "done", time: "2 min" },
			{ title: "Tighten the rows", status: "done", detail: "Tokens only, no new sizes", time: "11 min" },
			{ title: "Run the checks", status: "active", detail: "214 of 260 tests" },
			{ title: "Capture Windows", status: "error", detail: "The runner went away" },
			{ title: "Update the docs", status: "skipped" },
			{ title: "Merge", status: "pending" },
		],
	},
	{
		id: "shots",
		component: "Gallery",
		images: [
			{ url: "/shots/before.png", caption: "Before" },
			{ url: "/shots/after.png", caption: "After, light" },
			{ url: "/shots/dark.png", caption: "After, dark" },
			{ url: "/shots/phone.png", caption: "390 px" },
		],
	},
	{
		id: "strip",
		component: "Gallery",
		layout: "carousel",
		images: [
			{ url: "/shots/after.png", caption: "Light" },
			{ url: "/shots/dark.png", caption: "Dark" },
			{ url: "/shots/phone.png", caption: "Phone" },
		],
	},
	{
		id: "tree",
		component: "FileTree",
		files: [
			{ path: "src/renderer/components/settings/SettingRow.tsx", status: "modified", note: "+12 −31" },
			{ path: "src/renderer/components/settings/SettingRow.test.tsx", status: "added", note: "+48" },
			{ path: "src/renderer/styles/settings.css", status: "deleted", note: "−96" },
			{ path: "docs/design/settings.md", status: "renamed" },
			{ path: "README.md" },
		],
	},
	{
		id: "more",
		component: "Accordion",
		items: [
			{ title: "Test output", child: "log", badge: "2 warnings", tone: "warning", open: true },
			{ title: "Why not a table", child: "why" },
		],
	},
	{ id: "log", component: "Code", language: "bash", code: "bunx vitest run src/renderer/components/settings" },
	{ id: "why", component: "Text", text: "Each row holds a control, which a table cell cannot say." },
];

async function openReport(page: Page, theme: string, web: boolean): Promise<void> {
	await page.goto(`${origin}/harness.html?theme=${theme}&lang=ko${web ? "&web=1" : "&platform=darwin"}`);
	await page.waitForFunction(() => window.__stores?.messages !== undefined, undefined, { timeout: 90_000 });
	await page.locator(".omp-transcript-editorial").first().waitFor({ timeout: 90_000 });
	const pictures = {
		"/shots/before.png": await screenshot({ ...LIGHT, row: 68 }),
		"/shots/after.png": await screenshot({ ...NEW, row: 40 }),
		"/shots/dark.png": await screenshot({ ...DARK, row: 40 }),
		"/shots/phone.png": await screenshot({ ...NEW, row: 40, width: 390, height: 844 }),
	};
	await page.evaluate(
		({ files, components }) => {
			window.__stores?.session.setState({ status: "ready", isStreaming: false });
			window.omp.fs.readImage = async file => {
				const dataUrl = (files as Record<string, string>)[file];
				return dataUrl
					? { ok: true, dataUrl, mime: "image/png", size: 1 }
					: { ok: false, dataUrl: null, mime: null, size: 0, error: "ENOENT" };
			};
			const at = Date.now() - 60_000;
			const messages = [{ version: "1.0", createSurface: { surfaceId: "report", components } }];
			const said = { provider: "anthropic", model: "claude-opus-4-5" };
			window.__stores?.messages.setState({
				messages: [
					{ role: "user", content: [{ type: "text", text: "설정 화면 바뀐 모습 보여 줘" }], timestamp: at },
					{
						role: "assistant",
						content: [{ type: "toolCall", id: "report", name: "momo_a2ui", arguments: { messages } }],
						stopReason: "toolUse",
						timestamp: at + 1_000,
						...said,
					},
					{
						role: "toolResult",
						toolCallId: "report",
						toolName: "momo_a2ui",
						content: [{ type: "text", text: "Shown to the person: report." }],
						details: { shown: ["report"] },
						isError: false,
						timestamp: at + 2_000,
					},
					{
						role: "assistant",
						content: [{ type: "text", text: "행 간격을 줄였어요." }],
						stopReason: "stop",
						timestamp: at + 3_000,
						...said,
					},
				],
			});
		},
		{ files: pictures, components: REPORT },
	);
	// The chat holds its end until the person scrolls away: a wheel does, a script's scroll is taken back. The
	// comparison reads its pictures once it is near the screen.
	await page.locator("[data-a2ui-compare]").waitFor({ state: "attached", timeout: 60_000 });
	await page.locator(".omp-transcript-scroll").hover();
	await expect(async () => {
		await page.mouse.wheel(0, -4_000);
		await expect(page.locator("[data-a2ui-compare-stage]")).toBeInViewport({ timeout: 1_000 });
	}).toPass({ timeout: 60_000 });
}

/** The page's own scale of a stage: where `share` of its width is, in the middle of its height. */
async function pointAt(page: Page, share: number): Promise<{ x: number; y: number }> {
	const box = await page.locator("[data-a2ui-compare-stage]").first().boundingBox();
	if (!box) throw new Error("no comparison");
	return { x: box.x + box.width * share, y: box.y + box.height / 2 };
}

for (const [size, theme] of [
	["desktop", "light"],
	["desktop", "dark"],
	["mobile", "light"],
	["mobile", "dark"],
] as const)
	test(`an agent's report compares pictures and lays out on ${size} in ${theme}`, async () => {
		test.setTimeout(180_000);
		if (!browser) throw new Error("no browser");
		const mobile = size === "mobile";
		const context = await browser.newContext({
			viewport: mobile ? { width: 390, height: 844 } : { width: 1280, height: 900 },
			deviceScaleFactor: 2,
			hasTouch: mobile,
			isMobile: mobile,
			reducedMotion: "reduce",
		});
		const page = await context.newPage();
		const errors: string[] = [];
		page.on("pageerror", error => errors.push(error.message));
		try {
			await openReport(page, theme, mobile);
			const surface = page.locator('[data-a2ui-surface="report"]');
			const stage = surface.locator("[data-a2ui-compare-stage]");
			const slider = surface.getByRole("slider");
			const at = async () => Number(await slider.getAttribute("aria-valuenow"));
			await expect(slider).toHaveAttribute("aria-valuenow", "50");
			await expect
				.poll(() =>
					stage
						.locator("img")
						.evaluateAll(images => images.every(image => (image as HTMLImageElement).naturalWidth > 0)),
				)
				.toBe(true);
			// The frame took the pictures' own shape.
			const box = await stage.boundingBox();
			expect((box?.width ?? 0) / (box?.height ?? 1)).toBeCloseTo(1200 / 720, 1);
			await stage.scrollIntoViewIfNeeded();

			if (mobile) {
				const touch = await context.newCDPSession(page);
				const send = (type: string, points: { x: number; y: number }[]) =>
					touch.send("Input.dispatchTouchEvent", { type: type as "touchStart", touchPoints: points });
				const from = await pointAt(page, 0.5);
				const to = await pointAt(page, 0.25);
				await send("touchStart", [from]);
				for (let step = 1; step <= 5; step++)
					await send("touchMove", [{ x: from.x + ((to.x - from.x) * step) / 5, y: from.y }]);
				await send("touchEnd", []);
				await expect.poll(at).toBeLessThanOrEqual(27);
				expect(await at()).toBeGreaterThanOrEqual(23);
				// A finger that goes up or down is reading the chat: the divider stays.
				const held = await at();
				const start = await pointAt(page, 0.7);
				await send("touchStart", [start]);
				for (let step = 1; step <= 6; step++) await send("touchMove", [{ x: start.x, y: start.y - step * 20 }]);
				await send("touchEnd", []);
				expect(await at()).toBe(held);
				await stage.scrollIntoViewIfNeeded();
				const tap = await pointAt(page, 0.6);
				await page.touchscreen.tap(tap.x, tap.y);
			} else {
				const from = await pointAt(page, 0.5);
				const to = await pointAt(page, 0.25);
				await page.mouse.move(from.x, from.y);
				await page.mouse.down();
				await page.mouse.move(to.x, to.y, { steps: 5 });
				expect(await at()).toBe(25);
				// Past the edge the divider stops at it, and lets go with the button.
				await page.mouse.move(2, to.y);
				expect(await at()).toBe(0);
				await page.mouse.up();
				await page.mouse.move(from.x, from.y);
				expect(await at()).toBe(0);
				// A click on the picture moves it there.
				const click = await pointAt(page, 0.6);
				await page.mouse.click(click.x, click.y);
			}
			await expect.poll(at).toBe(60);
			await slider.focus();
			await page.keyboard.press("ArrowLeft");
			await page.keyboard.press("ArrowLeft");
			await page.keyboard.press("Shift+ArrowLeft");
			expect(await at()).toBe(46);
			await expect(surface.locator("[data-a2ui-compare-before]")).toHaveCSS(
				"clip-path",
				/inset\(0(px)? 54(\.\d+)?% 0(px)? 0(px)?\)/,
			);
			await captureTo(SHOTS, page, `compare-${size}-${theme}`);

			// Larger, in its own layer, from the same place.
			await surface.getByRole("button", { name: "크게 비교하기" }).click();
			const sheet = page.getByRole("dialog");
			await expect(sheet.getByRole("slider")).toHaveAttribute("aria-valuenow", "46");
			await captureTo(SHOTS, page, `compare-full-${size}-${theme}`);
			await page.keyboard.press("Escape");
			await expect(sheet).toHaveCount(0);

			// The carousel steps by its buttons.
			const strip = surface.locator('[data-a2ui-gallery="carousel"]');
			await strip.scrollIntoViewIfNeeded();
			await strip.getByRole("button", { name: "다음 이미지" }).click();
			await expect(strip).toContainText("2 / 3");
			await expect
				.poll(() => strip.locator("ul").evaluate(list => Math.round(list.scrollLeft / list.clientWidth)))
				.toBe(1);

			// A folder folds its files; a section opens.
			const tree = surface.locator("[data-a2ui-filetree]");
			await expect(tree.getByRole("treeitem")).toHaveCount(9);
			await tree.getByRole("treeitem", { name: /src\/renderer/ }).click();
			await expect(tree.getByRole("treeitem")).toHaveCount(4);
			await tree.getByRole("treeitem", { name: /src\/renderer/ }).click();
			await surface.getByRole("button", { name: "Why not a table" }).click();
			await expect(surface.getByText("Each row holds a control")).toBeVisible();

			// Nothing drawn leaves the reply (a code line scrolls in its own block; a finger's hit area is not drawn).
			const outside = await surface.evaluate(element => {
				const edge = element.getBoundingClientRect().right + 0.5;
				return [...element.querySelectorAll("*")]
					.filter(
						child => child.getBoundingClientRect().right > edge && !child.closest("pre, [data-a2ui-gallery] ul"),
					)
					.map(child => child.outerHTML.slice(0, 120));
			});
			expect(outside).toEqual([]);
			expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
			for (const part of [
				"stat",
				"keyvalue",
				"steps",
				"gallery=grid",
				"gallery=carousel",
				"filetree",
				"accordion",
			]) {
				const [name, value] = part.split("=");
				await surface
					.locator(value ? `[data-a2ui-${name}="${value}"]` : `[data-a2ui-${name}]`)
					.first()
					.scrollIntoViewIfNeeded();
				await captureTo(SHOTS, page, `report-${size}-${theme}-${value ?? name}`);
			}
			if (SHOTS) {
				// The whole report in one picture: the chat scroller gives way to the surface's own height.
				await page.setViewportSize({ width: mobile ? 390 : 1280, height: 2900 });
				await expect(surface).toBeVisible();
				await surface.screenshot({
					path: path.join(SHOTS, `showcase-${size}-${theme}.png`),
					scale: "css",
					animations: "disabled",
				});
			}
			expect(errors).toEqual([]);
		} finally {
			await context.close();
		}
	});
