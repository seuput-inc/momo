/**
 * Large media on the phone, end to end (#1011): a 4K screenshot over 10 MB, a video over 40 MB and a 3D model, each
 * picked on the phone, sent, and shown at once in the bubble without its file coming back whole.
 *
 * - The picture: the prompt holds a copy a model takes and names the original, whose bytes are on the computer; the
 *   bubble draws a small copy and the viewer the original's own pixels.
 * - The video: it lands whole, the prompt names it with its length, the card shows a poster before any of it is read,
 *   and a tap plays it there from ranged answers (206) that stay far below the file's size.
 * - The model: it turns in its card at once, with nothing to tap first.
 *
 * What it runs against, and what macOS needs for it: e2e/fixture/phone-host.ts. MOMO_LARGE_MEDIA=<dir> writes captures.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { expect, type Locator, type Page, test } from "@playwright/test";
import sharp from "sharp";
import { tetrahedron } from "./fixture/model";
import { ENGINES, type Host, makeProfile, openPhonePage, receivedPrompt, startHost } from "./fixture/phone-host";
import { captureTo, closeBrowser, launchBrowser } from "./harness";

const CAPTURES = process.env.MOMO_LARGE_MEDIA;
const MiB = 1024 * 1024;

/** A 4K picture with the noise of a real photograph in it: a PNG of about 15 MB. */
async function screenshot(): Promise<Buffer> {
	const [width, height] = [3840, 2160];
	const pixels = Buffer.alloc(width * height * 3);
	let seed = 7;
	for (let y = 0; y < height; y++)
		for (let x = 0; x < width; x++) {
			const at = (y * width + x) * 3;
			const tile = ((x >> 7) + (y >> 7)) % 2 ? 40 : 0;
			seed = (seed * 1103515245 + 12345) & 0x7fffffff;
			pixels[at] = 60 + tile + ((x * 120) >> 12) + (seed & 7);
			pixels[at + 1] = 90 + tile + ((y * 120) >> 12) + ((seed >> 8) & 7);
			pixels[at + 2] = 150 + tile + ((seed >> 16) & 7);
		}
	return sharp(pixels, { raw: { width, height, channels: 3 } })
		.png({ compressionLevel: 6 })
		.toBuffer();
}

/** A real clip with 40 MB of padding its container allows after the last frame, so it plays as it did. */
async function longClip(kind: "mp4" | "webm"): Promise<Buffer> {
	const clip = await fs.readFile(`e2e/media/clip.${kind}`);
	const size = 40 * MiB;
	const head = Buffer.alloc(kind === "mp4" ? 8 : 9);
	if (kind === "mp4") {
		head.writeUInt32BE(size + 8, 0);
		head.write("free", 4, "latin1");
	} else {
		// A Void element: its id, then its length in eight bytes.
		head.writeUInt8(0xec, 0);
		head.writeBigUInt64BE((1n << 56n) | BigInt(size), 1);
	}
	return Buffer.concat([clip, head, Buffer.alloc(size)]);
}

/** Pick `file` as the phone's file input takes it, send `words`, and give back what omp was sent. */
async function send(phone: Page, record: string, file: string, words: string) {
	await phone.locator('input[type="file"]').first().setInputFiles(file);
	const picked = phone.locator('ul[aria-label="Attached images"] li img, [data-draft-file-cards] [data-file-path]');
	await expect(picked).toHaveCount(1, { timeout: 60_000 });
	const landed = await phone
		.locator("[data-draft-file-cards] [data-file-path]")
		.getAttribute("data-file-path", { timeout: 1000 })
		.catch(() => null);
	await phone.locator("[data-composer-input]").first().fill(words);
	await phone.getByRole("button", { name: /^(Send|보내기)$/ }).click();
	const message = landed ? `${words}\n@${/[\s@]/.test(landed) ? `"${landed}"` : landed}` : words;
	await expect.poll(() => receivedPrompt(record, message), { timeout: 60_000 }).toBeTruthy();
	await expect(phone.locator(".omp-user-bubble").last()).toContainText(words, { timeout: 30_000 });
	return { landed, prompt: await receivedPrompt(record, message) };
}

function pixels(image: Locator): Promise<number> {
	return image.evaluate(element => (element as HTMLImageElement).naturalWidth).catch(() => 0);
}

for (const engine of ENGINES)
	test(`Large media on the phone (${engine.name}) shows at once and streams: a 4K screenshot, a 40 MB video and a 3D model`, async () => {
		test.setTimeout(240_000);
		const profile = await makeProfile();
		const browser = await launchBrowser(engine.type);
		let host: Host | null = null;
		try {
			host = await startHost(engine, profile);
			const context = await browser.newContext({ ...engine.device });
			const phone = await context.newPage();
			const ranged: { status: number; bytes: number }[] = [];
			phone.on("response", response => {
				if (!new URL(response.url()).pathname.startsWith("/blob/") || response.status() !== 206) return;
				ranged.push({ status: 206, bytes: Number(response.headers()["content-length"] ?? 0) });
			});
			await openPhonePage(phone, host.proxy, profile.project);

			// The picture.
			const shot = path.join(profile.root, "shot.png");
			await fs.writeFile(shot, await screenshot());
			const whole = await fs.readFile(shot);
			expect(whole.length).toBeGreaterThan(10 * MiB);
			const picture = await send(phone, profile.record, shot, "look at the screenshot");
			expect(picture.prompt?.images).toHaveLength(1);
			expect(Buffer.from(picture.prompt?.images?.[0]?.data ?? "", "base64").length).toBeLessThan(1.5 * MiB);
			const original = /Original: "([^"]+)" \(3840×2160, /.exec(picture.prompt?.message ?? "")?.[1];
			expect(original, picture.prompt?.message).toBeTruthy();
			expect((await fs.readFile(original ?? "")).equals(whole)).toBe(true);
			const bubble = phone.locator(".omp-user-bubble").last();
			const thumbnail = bubble.locator("[data-zoomable-image] img");
			await expect.poll(() => pixels(thumbnail), { timeout: 30_000 }).toBeGreaterThan(0);
			expect(await pixels(thumbnail)).toBeLessThanOrEqual(2000);
			// Momo's own words to the model stay out of the bubble.
			await expect(bubble).not.toContainText("Attached media");
			await captureTo(CAPTURES, phone, `${engine.name}-picture-bubble`);
			await bubble.locator("[data-zoomable-image]").tap();
			const enlarged = phone.locator("[data-image-viewer] img");
			await expect.poll(() => pixels(enlarged), { timeout: 30_000 }).toBe(3840);
			await captureTo(CAPTURES, phone, `${engine.name}-picture-viewer`);
			await phone.locator("[data-image-viewer-head]").getByRole("button", { name: "Close" }).tap();
			await expect(enlarged).toHaveCount(0);

			// The video, in a format this browser plays.
			const kind = (await phone.evaluate(
				() => document.createElement("video").canPlayType('video/mp4; codecs="avc1.42E01E"') !== "",
			))
				? "mp4"
				: "webm";
			const clip = path.join(profile.root, `recording.${kind}`);
			await fs.writeFile(clip, await longClip(kind));
			const size = (await fs.stat(clip)).size;
			const video = await send(phone, profile.record, clip, "watch the recording");
			expect((await fs.stat(video.landed ?? "")).size).toBe(size);
			expect(video.prompt?.message).toContain(`- Video "${video.landed}" (0:0`);
			const card = phone.locator(".omp-user-bubble").last().locator("[data-file-card='video']");
			await expect(card).toHaveAttribute("data-state", "ready", { timeout: 30_000 });
			await expect(card.locator("[data-file-card-meta]")).toContainText("0:0");
			// Every computer that draws the video's moments for the model draws its poster too.
			if (video.prompt?.images?.length)
				await expect.poll(() => pixels(card.locator(".omp-file-card-video img"))).toBeGreaterThan(0);
			expect(ranged.reduce((sum, answer) => sum + answer.bytes, 0)).toBeLessThan(whole.length + 1);
			await captureTo(CAPTURES, phone, `${engine.name}-video-poster`);
			ranged.length = 0;
			await card.getByRole("button", { name: /^Play / }).tap();
			const player = card.locator("video");
			try {
				await expect
					.poll(() => player.evaluate(element => (element as HTMLVideoElement).currentTime), { timeout: 30_000 })
					.toBeGreaterThan(0);
			} catch (error) {
				// Which side stopped: the browser's media stack (its error and state), or an answer it was given.
				const state = await player
					.evaluate(element => {
						const media = element as HTMLVideoElement;
						const { networkState, readyState, paused, duration } = media;
						const failed = media.error && { code: media.error.code, message: media.error.message };
						return JSON.stringify({ networkState, readyState, paused, duration, error: failed });
					})
					.catch(reason => `no player: ${String(reason)}`);
				const asked = host.proxy.requestLog().split("\n");
				const blobs = asked.filter(line => line.includes("/blob/")).join("\n");
				await test.info().attach("video-player.txt", { body: `${kind} ${state}\n${blobs}` });
				throw error;
			}
			await captureTo(CAPTURES, phone, `${engine.name}-video-playing`);
			await player.evaluate(element => {
				const media = element as HTMLVideoElement;
				media.pause();
				media.currentTime = 1;
			});
			await expect
				.poll(() =>
					player.evaluate(element => {
						const media = element as HTMLVideoElement;
						return !media.seeking && media.currentTime >= 0.9;
					}),
				)
				.toBe(true);
			// WebKit's media stack asks for its ranges itself, out of Playwright's sight.
			if (engine.name === "chromium") expect(ranged.length).toBeGreaterThan(0);

			// The model.
			const model = path.join(profile.root, "part.glb");
			await fs.writeFile(model, tetrahedron());
			await send(phone, profile.record, model, "look at the part");
			const part = phone.locator(".omp-user-bubble").last().locator("[data-file-card='model3d']");
			await expect(part).toHaveAttribute("data-state", "ready", { timeout: 30_000 });
			await expect(part.locator("canvas")).toBeVisible({ timeout: 30_000 });
			// One row of buttons: a second would cover the model.
			const bar = await part.locator("[data-a2ui-model3d-controls]").boundingBox();
			expect(bar?.height).toBeLessThan(60);
			await captureTo(CAPTURES, phone, `${engine.name}-model-turning`);
		} finally {
			await closeBrowser(browser);
			await host?.proxy.close();
			if (host) await host.desktop.stop().catch(() => undefined);
			await fs.rm(profile.root, { recursive: true, force: true }).catch(() => undefined);
		}
	});
