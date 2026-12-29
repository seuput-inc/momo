/**
 * Files in a bot group's room (#1021), on the dev harness (`?quiet=bot-group`, whose files stay in the page:
 * `dev-harness/harness-files.ts`): a picture, a video, a 3D model and an ordinary file are picked, pasted or dropped,
 * shown above the field, taken out, posted, and drawn in the post as a prompt's are. 1280×860 and 390×844.
 * MOMO_GROUP_FILES_SHOTS=<dir> writes captures. Failed sends and numbering: `room-drafts.test.ts`.
 * What the core does with them: `service/work/tests/rooms/files.rs`.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, test } from "@playwright/test";
import sharp from "sharp";
import { createServer, type ViteDevServer } from "vite";
import { tetrahedron } from "./fixture/model";
import { captureTo } from "./harness";

const SHOTS = process.env.MOMO_GROUP_FILES_SHOTS;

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

/** A screen with a chart on it. */
function screen(color = "#7c6cf0"): Promise<Buffer> {
	const bars = [70, 120, 95, 160, 210, 180, 240];
	const drawn = bars.map(
		(height, at) =>
			`<rect x="${90 + at * 90}" y="${360 - height}" width="54" height="${height}" rx="8" fill="${color}"/>`,
	);
	return sharp(
		Buffer.from(
			`<svg xmlns="http://www.w3.org/2000/svg" width="800" height="450"><rect width="800" height="450" fill="#f4f2ff"/><rect x="50" y="50" width="700" height="350" rx="18" fill="#fff"/>${drawn.join("")}</svg>`,
		),
	)
		.png()
		.toBuffer();
}

/** Hands `files` to the page the way a drop or a paste does. */
function hand(page: Page, kind: "drop" | "paste", name: string, type: string, bytes: Buffer) {
	return page.evaluate(
		([event, fileName, mime, base64]) => {
			const data = new DataTransfer();
			const raw = Uint8Array.from(atob(base64), char => char.charCodeAt(0));
			data.items.add(new File([raw], fileName, { type: mime }));
			const paste = event === "paste";
			const target = document.querySelector(paste ? "[data-bot-room-box] textarea" : "[data-bot-room-messages]");
			const init = { bubbles: true, cancelable: true };
			if (!paste) target?.dispatchEvent(new DragEvent("dragenter", { ...init, dataTransfer: data }));
			target?.dispatchEvent(
				paste
					? new ClipboardEvent("paste", { ...init, clipboardData: data })
					: new DragEvent("drop", { ...init, dataTransfer: data }),
			);
		},
		[kind, name, type, bytes.toString("base64")] as const,
	);
}

const SIZES = { desktop: { width: 1280, height: 860 }, mobile: { width: 390, height: 844 } } as const;

for (const [size, theme] of [
	["desktop", "light"],
	["mobile", "dark"],
] as const)
	test(`a group's post carries pictures, videos, 3D models and files (${size})`, async () => {
		test.setTimeout(180_000);
		if (!browser) throw new Error("no browser");
		const mobile = size === "mobile";
		const context = await browser.newContext({
			viewport: SIZES[size],
			reducedMotion: "reduce",
			deviceScaleFactor: 2,
			hasTouch: mobile,
		});
		const page = await context.newPage();
		try {
			await page.goto(
				`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-group${mobile ? "&web=1" : "&platform=darwin"}`,
			);
			await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
			await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
			if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
			await page.locator("[data-bot-group-row]").click();
			const room = page.locator("[data-bot-room]");
			const box = room.locator("[data-bot-room-box]");
			const drafts = box.locator("[data-bot-room-draft-files] [data-strip-item]");
			await box.waitFor();

			// Keep the following words after the caret across all three ways of attaching a picture.
			const field = box.locator("textarea");
			await field.fill("그래프 여기에 비교해 줘");
			await field.evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(4, 7));
			await hand(page, "paste", "first.png", "image/png", await screen());
			await expect(field).toHaveValue("그래프 [Image #1] 비교해 줘");
			await box.locator('input[type="file"]').setInputFiles({
				name: "middle.png",
				mimeType: "image/png",
				buffer: await screen("#ee8336"),
			});
			await expect(field).toHaveValue("그래프 [Image #1] [Image #2] 비교해 줘");
			await hand(page, "drop", "last.png", "image/png", await screen("#118b79"));
			await expect(field).toHaveValue("그래프 [Image #1] [Image #2] [Image #3] 비교해 줘");
			await expect(drafts).toHaveText(["#1", "#2", "#3"]);
			await expect(box.locator(".omp-composer-drop")).toHaveCount(0);
			await drafts
				.locator("img")
				.evaluateAll((images: HTMLImageElement[]) => Promise.all(images.map(image => image.decode())));
			await captureTo(SHOTS, page, `group-pictures-three-${size}`);
			await box.getByRole("button", { name: "middle.png 빼기" }).click();
			await expect(field).toHaveValue("그래프 [Image #1] [Image #2] 비교해 줘");
			await expect(drafts).toHaveText(["#1", "#2"]);
			await expect(drafts.nth(1).locator("img")).toHaveAttribute("alt", "#2 last.png");
			await captureTo(SHOTS, page, `group-pictures-two-${size}`);
			await box.getByRole("button", { name: "보내기" }).click();
			const sent = room.locator("[data-bot-room-post]").last();
			await expect(sent).toContainText("그래프 [Image #1] [Image #2] 비교해 줘");
			await expect(sent.locator('[data-file-card="image"]')).toHaveCount(2);

			// Each way in.
			await box.locator('input[type="file"]').setInputFiles([
				{ name: "회의록.txt", mimeType: "text/plain", buffer: Buffer.from("notes") },
				{ name: "part.glb", mimeType: "model/gltf-binary", buffer: tetrahedron() },
				{ name: "wrong.zip", mimeType: "application/zip", buffer: Buffer.from("PK") },
			]);
			await expect(drafts).toHaveCount(3);
			await hand(page, "drop", "recording.webm", "video/webm", await fs.readFile("e2e/media/clip.webm"));
			await hand(page, "paste", "weekly.png", "image/png", await screen());
			await expect(drafts).toHaveCount(5);
			await expect(box.locator("[data-zoomable-image] img")).toBeVisible();
			await expect(box.locator(".omp-composer-drop")).toHaveCount(0);
			await box.getByRole("button", { name: "wrong.zip 빼기" }).click();
			await expect(drafts).toHaveCount(4);
			await box.locator("textarea").fill("@에이다 이 자료로 화면을 검토해 줘");
			await captureTo(SHOTS, page, `group-files-draft-${size}-${theme}`);
			await box.getByRole("button", { name: "보내기" }).click();
			await expect(drafts).toHaveCount(0);

			const post = room.locator("[data-bot-room-post]").last();
			const card = (kind: string) => post.locator(`[data-file-card="${kind}"]`);
			await expect(post.locator("[data-file-card]")).toHaveCount(4);
			await expect(card("image").locator("img")).toBeVisible();
			await expect(card("text")).toContainText("회의록.txt");
			// The room stays at its end as the cards grow.
			await expect
				.poll(() =>
					room
						.locator("[data-bot-room-messages]")
						.evaluate(element => element.scrollHeight - element.scrollTop - element.clientHeight),
				)
				.toBeLessThan(48);
			// Nothing in the post is wider than the room.
			const wide = await post.evaluate(element => element.scrollWidth - element.clientWidth);
			expect(wide).toBeLessThanOrEqual(0);
			await captureTo(SHOTS, page, `group-files-post-${size}-${theme}`);
			// The model turns at once where it is seen, with nothing to press.
			await card("model3d").scrollIntoViewIfNeeded();
			await expect(card("model3d").locator("canvas")).toBeVisible({ timeout: 30_000 });
			await captureTo(SHOTS, page, `group-files-model-${size}-${theme}`);
			await card("video").getByRole("button", { name: /재생/ }).click();
			await expect
				.poll(() =>
					card("video")
						.locator("video")
						.evaluate(video => (video as HTMLVideoElement).readyState),
				)
				.toBeGreaterThan(1);
			await card("image").scrollIntoViewIfNeeded();
			await captureTo(SHOTS, page, `group-files-media-${size}-${theme}`);
			// Momo's own copy of a file has no place in the Files panel and no path to copy.
			await card("text").getByRole("button", { name: "회의록.txt 메뉴" }).click();
			const menu = page.getByRole("menu");
			await expect(menu).toBeVisible();
			await expect(menu.getByText("경로 복사")).toHaveCount(0);
			await page.keyboard.press("Escape");
		} finally {
			await context.close();
		}
	});
