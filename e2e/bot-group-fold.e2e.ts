/**
 * A long post between bots in a group's room (#1041, #1044), on the dev harness (`?quiet=bot-group&groups=talk`): folded, it is
 * two lines high with Show more at the end of the second; opened, Show less stands under its words. A short one has
 * neither, and a member that had nothing to add is not told under the post, one that failed is. Chromium and WebKit,
 * 1280×860 and 390×844. MOMO_GROUP_FOLD_SHOTS=<dir> writes captures. Also checks Jump to latest beside an
 * expanded post and tracks incoming posts across real layout changes. BotRoom.test.tsx covers gestures and send confirmation.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, expect, test, webkit } from "@playwright/test";
import sharp from "sharp";
import { createServer, type ViteDevServer } from "vite";
import { ITEMS_V2_CHANGED, ROOM_LIVE, type RoomMessage } from "../src/shared/bots";
import { closeBrowser, launchBrowser } from "./harness";

const SHOTS = process.env.MOMO_GROUP_FOLD_SHOTS;
const ENGINES = { chromium, webkit } as const;
const SIZES = { desktop: { width: 1280, height: 860 }, mobile: { width: 390, height: 844 } } as const;

let server: ViteDevServer | undefined;
let origin = "";
const browsers: Partial<Record<keyof typeof ENGINES, Browser>> = {};

test.beforeAll(async () => {
	if (SHOTS) await fs.mkdir(SHOTS, { recursive: true });
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port: 0, strictPort: false, hmr: false },
		logLevel: "error",
	});
	await server.listen();
	const address = server.httpServer?.address();
	origin = `http://127.0.0.1:${typeof address === "object" && address ? address.port : 0}`;
});

test.afterAll(async () => {
	for (const browser of Object.values(browsers)) await closeBrowser(browser);
	await server?.close();
});

for (const engine of ["chromium", "webkit"] as const)
	for (const size of ["desktop", "mobile"] as const)
		for (const [lang, theme] of [
			["ko", "light"],
			["ko", "dark"],
			["en", "light"],
		] as const)
			test(`Show more ends the second line (${engine}, ${size}, ${lang}, ${theme})`, async () => {
				test.setTimeout(180_000);
				browsers[engine] ??= await launchBrowser(ENGINES[engine]);
				const mobile = size === "mobile";
				const context = await browsers[engine].newContext({
					viewport: SIZES[size],
					reducedMotion: "reduce",
					deviceScaleFactor: 2,
					hasTouch: mobile,
				});
				const page = await context.newPage();
				const shot = async (view: string) => {
					if (!SHOTS) return;
					await page.screenshot({ path: path.join(SHOTS, `${view}-${size}-${theme}-${lang}-${engine}.png`) });
				};
				try {
					await page.goto(
						`${origin}/harness.html?theme=${theme}&lang=${lang}&quiet=bot-group&groups=talk${mobile ? "&web=1" : "&platform=darwin"}`,
					);
					await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
					await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
					if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
					await page.locator("[data-bot-group-row]").click();
					const room = page.locator("[data-bot-room]");
					const long = room.locator('[data-bot-room-post="2"] [data-bot-room-aside]');
					const toggle = long.locator("[data-bot-room-fold]");
					await expect(toggle).toHaveAttribute("aria-expanded", "false");

					/** The post's words and its button, in px from the top of the post's words. */
					const measure = () =>
						long.evaluate(aside => {
							const words = aside.querySelector(".omp-room-fold");
							const button = aside.querySelector("[data-bot-room-fold]");
							const first = words?.querySelector("p, .omp-md-p");
							if (!words || !button || !first) throw new Error("not drawn");
							const box = aside.getBoundingClientRect();
							const at = button.getBoundingClientRect();
							return {
								line: Number.parseFloat(getComputedStyle(first).lineHeight),
								height: box.height,
								words: words.getBoundingClientRect().height,
								top: at.top - box.top,
								bottom: at.bottom - box.top,
								fromEnd: box.right - at.right,
								pressed: document.elementFromPoint(at.left + 2, at.top + at.height / 2) === button,
							};
						});
					const folded = await measure();
					// The button adds no height: the post is as high as its two lines.
					expect(folded.height).toBeCloseTo(folded.words, 0);
					expect(Math.abs(folded.height - 2 * folded.line)).toBeLessThan(folded.line / 3);
					expect(folded.top).toBeGreaterThanOrEqual(folded.height - folded.line - 1);
					expect(folded.bottom).toBeLessThanOrEqual(folded.height + 1);
					expect(Math.abs(folded.fromEnd)).toBeLessThan(1);
					expect(folded.pressed).toBe(true);

					await expect(room.locator('[data-bot-room-post="3"] [data-bot-room-aside]')).toBeVisible();
					await expect(room.locator('[data-bot-room-post="3"] [data-bot-room-fold]')).toHaveCount(0);
					// Of the four asked, only the one that failed is told.
					await expect(room.locator("[data-bot-room-turn]")).toHaveCount(1);
					await expect(room.locator('[data-bot-room-turn="failed"]')).toContainText(
						lang === "ko" ? "일시정지된 봇이에요." : "This bot is paused.",
					);
					await room.locator('[data-bot-room-post="1"]').scrollIntoViewIfNeeded();
					await shot("folded");

					await toggle.focus();
					await page.keyboard.press("Enter");
					await expect(toggle).toHaveAttribute("aria-expanded", "true");
					await expect(toggle).toBeFocused();
					const whole = await measure();
					expect(whole.words).toBeGreaterThan(folded.words + folded.line);
					expect(whole.top).toBeGreaterThanOrEqual(whole.words - 1);
					await shot("whole");
					await toggle.click();
					expect((await measure()).height).toBeCloseTo(folded.height, 0);
				} finally {
					await context.close();
				}
			});

test("Jump to latest stays clear of a long expanded group reply", async () => {
	browsers.chromium ??= await launchBrowser(chromium);
	const page = await browsers.chromium.newPage({
		viewport: { width: 1452, height: 900 },
		deviceScaleFactor: 1.25,
		reducedMotion: "reduce",
	});
	try {
		const words = encodeURIComponent(`@Mina ${"Read this long reply one line at a time. ".repeat(120)}`);
		await page.goto(`${origin}/harness.html?quiet=bot-group&groups=talk&platform=darwin&lang=en&words=${words}`);
		await page.locator("[data-bot-group-row]").click();
		const post = page.locator('[data-bot-room-post="2"]');
		await post.locator("[data-bot-room-fold]").click();
		const messages = page.locator("[data-bot-room-messages]");
		await messages.hover();
		await page.mouse.wheel(0, -10000);
		const jump = page.getByRole("button", { name: "Jump to latest" });
		await expect(jump).toBeVisible();
		const arrow = await jump.boundingBox();
		const reply = await post.locator(".omp-room-aside").boundingBox();
		if (!arrow || !reply) throw new Error("Missing jump button or reply");
		expect(arrow.y).toBeGreaterThan(reply.y);
		expect(arrow.y + arrow.height).toBeLessThan(reply.y + reply.height);
		expect(arrow.x + arrow.width).toBeLessThanOrEqual(reply.x);
		await jump.press("Enter");
		await expect(jump).toHaveCount(0);
		expect(await messages.evaluate(box => box.scrollHeight - box.clientHeight - box.scrollTop)).toBeLessThan(1);
	} finally {
		await page.close();
	}
});

/** Second lines with words, a code block or a table up to their very end. A folded code block shows no bar. */
const FULL = {
	words: `@미나 ${"멤버 목록의 간격을 고치고 휴대폰 화면에서 이름이 잘리지 않는지 다시 확인했어요. ".repeat(12)}`,
	unbroken: `@미나 ${"https://example.com/a/very/long/address/that/never/breaks/".repeat(12)}`,
	code: `@미나 확인할 명령이에요.\n\n\`\`\`sh\n${"bun run check && bun run build && git diff --check; ".repeat(5)}\nbun test\nbun run dev\nbun run gate\n\`\`\``,
	table: `@미나\n\n| 화면 | 상태 | 메모 |\n| --- | --- | --- |\n${"| 휴대폰 멤버 목록 | 확인 | 이름이 잘리지 않아요 |\n".repeat(5)}`,
};

for (const engine of ["chromium", "webkit"] as const)
	for (const [size, theme] of [
		["desktop", "light"],
		["mobile", "dark"],
		// The other two only for their captures.
		...(SHOTS
			? ([
					["desktop", "dark"],
					["mobile", "light"],
				] as const)
			: []),
	] as const)
		test(`Show more never lies on the words of a full second line (${engine}, ${size}, ${theme})`, async () => {
			test.setTimeout(180_000);
			browsers[engine] ??= await launchBrowser(ENGINES[engine]);
			const mobile = size === "mobile";
			const context = await browsers[engine].newContext({
				viewport: SIZES[size],
				reducedMotion: "reduce",
				deviceScaleFactor: 2,
				hasTouch: mobile,
			});
			const page = await context.newPage();
			try {
				for (const [name, words] of Object.entries(FULL)) {
					await page.goto(
						`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-group&groups=talk&words=${encodeURIComponent(words)}${mobile ? "&web=1" : "&platform=darwin"}`,
					);
					await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
					await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
					if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
					await page.locator("[data-bot-group-row]").click();
					const long = page.locator('[data-bot-room-post="2"] [data-bot-room-aside]');
					await expect(long.locator("[data-bot-room-fold]"), name).toHaveText("더 보기");
					const box = await long.boundingBox();
					const more = await long.locator("[data-bot-room-fold]").boundingBox();
					if (!box || !more) throw new Error("not drawn");
					expect(more.y + more.height, name).toBeLessThanOrEqual(box.y + box.height + 1);
					expect(more.x + more.width, name).toBeLessThanOrEqual(box.x + box.width + 1);
					if (SHOTS)
						await page.locator("[data-bot-room-messages]").screenshot({
							path: path.join(SHOTS, `full-${name}-${size}-${theme}-${engine}.png`),
						});
					// Two lines of the same height whatever stands on them, and words on the second.
					const second = await long.locator(".omp-room-fold").evaluate(fold => {
						const { top, height } = fold.getBoundingClientRect();
						const line = Number.parseFloat(
							getComputedStyle(fold.querySelector("p, .omp-md-p") ?? fold).lineHeight,
						);
						const range = document.createRange();
						range.selectNodeContents(fold);
						const words = [...range.getClientRects()].some(rect => {
							const middle = rect.top + rect.height / 2 - top;
							return rect.width > 0 && rect.height > 8 && rect.height < 30 && middle > line && middle < 2 * line;
						});
						return { height, line, words };
					});
					expect(Math.abs(second.height - 2 * second.line), name).toBeLessThan(1.5);
					expect(second.words, name).toBe(true);
					// Without its own letters, what stands where they were is the page alone.
					await long.locator("[data-bot-room-fold]").evaluate(button => {
						button.style.color = "transparent";
					});
					const under = await page.screenshot({
						clip: { x: more.x, y: more.y, width: more.width, height: more.height },
					});
					const { channels } = await sharp(under).stats();
					for (const channel of channels) expect(channel.max - channel.min, name).toBeLessThanOrEqual(2);
				}
			} finally {
				await context.close();
			}
		});

// Play the host's two independent pushes through the real subscriptions, including a paired host's
// feed. The ended row can already have been laid out when its post arrives, before the next frame.
async function groupFeed({ changed, live, device }: { changed: string; live: string; device: string | null }) {
	const host = window.__harness!;
	const api = window.omp.bots;
	const read = api.itemsV2;
	const seed = await api.command({ action: "get" });
	if (!seed.rooms?.length) throw new Error("missing room");
	const room = { ...seed.rooms[0], id: "busy", name: "Long room" };
	const author = room.messages[1];
	const messages: RoomMessage[] = [];

	const rooms = [room, ...seed.rooms];
	if (device) {
		host.bots = async () => ({
			bots: [],
			items: [],
			remote: [{ device, name: "Test host", online: true, bots: seed.bots, items: seed.items }],
		});
		// The harness projects legacy peers, which predate shared rooms.
		api.itemsV2 = async (source, req, notice) => {
			const reply = await read(source, req, notice);
			if (source === device && "kind" in reply && reply.kind === "seed") reply.rooms = structuredClone(rooms);
			return reply;
		};
	} else host.bots = async () => ({ ...seed, rooms: structuredClone(rooms) });
	const post = (lines: number) => {
		const seq = messages.length + 1;
		const message = {
			...author,
			seq,
			id: `msg-${seq}`,
			text: `Post ${seq}\n${"Line of variable height.\n\n".repeat(lines)}`,
		};
		messages.push(message);
		return message;
	};
	const publish = (limit = 200) => {
		room.lastSeq = room.ownerSeen = messages.length;
		room.messages = messages.slice(-limit);
		host.emit(changed, { device, reseed: true });
	};
	for (let i = 1; i <= 200; i++) post(i % 12);
	if (device) host.emit(changed, { device: null, reseed: true });
	publish();
	const box = () => document.querySelector<HTMLElement>('[data-bot-room="busy"] [data-bot-room-messages]')!;
	const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
	const frames = async (n: number) => {
		for (let i = 0; i < n; i++) await frame();
	};
	const event = { room: room.id, device: device ?? undefined };
	const write = (lines: number, paragraph = "Text in progress.\n\n") =>
		host.emit(live, {
			...event,
			reset: true,
			live: [
				{
					bot: "ada",
					tabId: "room-ada",
					phase: "writing",
					at: 0,
					text: paragraph.repeat(lines),
				},
			],
		});
	const start = async () => {
		const turn = { bot: "ada", name: "Ada", state: "asked" as const, at: author.at, delivered: true };
		const last = post(1);
		last.turns = [turn];
		publish();
		await frame();
		write(42);
		await frames(3);
		return { last, turn };
	};
	const finish = async (order: "same frame" | "next frame" | "post first" | "reconnect") => {
		const { last, turn } = await start();
		const row = box().querySelector<HTMLElement>("[data-bot-room-live]")!;
		const height = row.offsetHeight;
		const end = () => host.emit(live, { ...event, ended: ["ada"] });
		if (order !== "post first") {
			// A replacement snapshot can contain more characters but take fewer lines.
			if (order === "reconnect") write(45, "Text in progress.  ");
			else end();
			await Promise.resolve();
			// Force layout between pushes without letting the scroll or resize callbacks run.
			if (row.offsetHeight >= height) throw new Error("Live answer did not collapse");
			if (order === "next frame") await frame();
		}
		last.turns = [{ ...turn, state: "replied" }];
		const answer = post(42);
		answer.author = "ada";
		answer.name = "Ada";
		publish();
		await frame();
		if (order === "post first" || order === "reconnect") {
			if (!box().querySelector(`[data-bot-room-post="${answer.seq}"]`)) throw new Error("Missing final post");
			end();
		}
		await frame();
	};
	let anchor: { post: string; y: number } | undefined;
	const samples: { top: number; gap: number; y?: number }[] = [];
	const sample = () => {
		const view = box();
		if (view?.clientHeight) {
			const row = anchor && view.querySelector(`[data-bot-room-post="${anchor.post}"]`);
			samples.push({
				top: view.scrollTop,
				gap: view.scrollHeight - view.scrollTop - view.clientHeight,
				y: row?.getBoundingClientRect().top,
			});
		}
		// Sample after the room's ResizeObserver restores late heights, before paint.
		requestAnimationFrame(() => {
			const tick = new ResizeObserver(() => {
				tick.disconnect();
				sample();
			});
			tick.observe(document.documentElement);
		});
	};

	const readMiddle = async () => {
		const view = box();
		const middle = Math.floor(view.scrollHeight / 2);
		view.dispatchEvent(new WheelEvent("wheel", { bubbles: true, deltaY: middle - view.scrollTop }));
		view.scrollTop = middle;
		await frames(16);
		const edge = view.getBoundingClientRect().top;
		const row = [...view.querySelectorAll<HTMLElement>("[data-bot-room-post]")].find(
			el => el.getBoundingClientRect().bottom > edge,
		)!;
		anchor = { post: row.dataset.botRoomPost!, y: row.getBoundingClientRect().top };
		samples.length = 0;
	};
	return { sample, readMiddle, frames, post, publish, start, write, finish, samples, anchor: () => anchor };
}

for (const [engine, platform] of [
	["chromium", "win32"],
	["webkit", "darwin"],
	["webkit", "mobile"],
] as const)
	test(`Incoming group posts keep the reader's place (${engine}, ${platform})`, async () => {
		browsers[engine] ??= await launchBrowser(ENGINES[engine]);
		const mobile = platform === "mobile";
		const page = await browsers[engine].newPage({
			viewport: mobile ? SIZES.mobile : SIZES.desktop,
			hasTouch: mobile,
			isMobile: mobile,
			reducedMotion: "reduce",
		});
		const open = async (id: string) => {
			if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
			await page.locator(`[data-bot-group-row="${id}"]`).click();
			await expect(page.locator(`[data-bot-room="${id}"]`)).toBeVisible();
		};
		try {
			await page.goto(
				`${origin}/harness.html?quiet=bot-group&groups=idle&lang=en&${mobile ? "web=1" : `platform=${platform}`}`,
			);
			await page.locator("#root > *").first().waitFor();
			const feed = await page.evaluateHandle(groupFeed, {
				changed: ITEMS_V2_CHANGED,
				live: ROOM_LIVE,
				device: platform === "win32" ? null : "pc-test",
			});
			await open("busy");
			const box = page.locator("[data-bot-room-messages]");
			await expect(box.locator('[data-bot-room-post="200"]')).toBeAttached();
			await feed.evaluate(async f => {
				await f.frames(4);
				f.sample();
			});
			for (let round = 0; round < 3; round++) {
				for (const order of ["reconnect", "same frame", "next frame", "post first"] as const) {
					const gap = await feed.evaluate(async (f, order) => {
						await f.finish(order);
						return Math.max(...f.samples.map(s => Math.abs(s.gap)));
					}, order);
					expect(gap, `${order} in round ${round + 1}`).toBeLessThanOrEqual(1);
				}
			}
			await expect(box.locator('[data-bot-room-post="224"]')).toBeAttached();
			await feed.evaluate(f => {
				const aside = f.post(45);
				aside.hops = 2;
				aside.turns = [{ bot: "ada", name: "Ada", state: "passed", at: aside.at }];
				f.publish();
			});
			const toggle = box.locator("[data-bot-room-fold]");
			await toggle.click();
			await expect(toggle).toHaveAttribute("aria-expanded", "true");
			await toggle.click();
			await expect(toggle).toHaveAttribute("aria-expanded", "false");
			const input = page.locator("[data-bot-room-box] textarea");
			const originalHeight = await box.evaluate(el => el.clientHeight);
			await input.fill("Draft\n".repeat(6));
			await expect.poll(() => box.evaluate(el => el.clientHeight)).toBeLessThan(originalHeight);
			await feed.evaluate(async f => {
				const reply = f.post(1);
				reply.text +=
					"\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n```js\nconst done = true;\n```\n\n![proof](proof.png)";
				reply.uiMessages = [
					{
						version: "1.0",
						createSurface: {
							surfaceId: "report",
							components: [{ id: "root", component: "Text", text: "Ready" }],
						},
					},
				];
				window.omp.fs.readImage = async () => {
					await f.frames(4);
					const canvas = document.createElement("canvas");
					return { ok: true, dataUrl: canvas.toDataURL(), mime: "image/png", size: 100 };
				};
				f.publish();
			});
			await expect(box.locator('[data-a2ui-surface="report"]')).toBeVisible();
			await expect(box.locator('img[alt="proof"]')).toBeVisible();
			await input.fill("");
			await feed.evaluate(async f => {
				for (const lines of [5, 1, 20]) {
					f.post(lines);
					f.publish();
					await f.frames(2);
				}
			});
			await expect(box.locator('[data-bot-room-post="229"]')).toBeAttached();
			const tail = await feed.evaluate(f => f.samples);
			expect(tail.length).toBeGreaterThan(5);
			expect.soft(tail.filter(s => Math.abs(s.gap) > 1)).toEqual([]);
			await feed.evaluate(async f => {
				await f.readMiddle();
				// A paired snapshot can hold fewer posts than the local 200, then refill the prefix.
				for (const limit of [200, 200, 166, 200]) {
					f.post(2);
					f.publish(limit);
					await f.frames(5);
				}
			});
			await open("room-release");
			await feed.evaluate(f => {
				f.post(1);
				f.publish();
			});
			await page.evaluate(() => window.dispatchEvent(new Event("focus")));
			await open("busy");
			const reader = await feed.evaluate(async f => {
				await f.frames(8);
				return { anchor: f.anchor()!, samples: f.samples };
			});
			expect(reader.samples.length).toBeGreaterThan(20);
			expect(
				reader.samples.filter(s => s.y === undefined || Math.abs(s.y - reader.anchor.y) > 1),
				JSON.stringify(reader.anchor),
			).toEqual([]);

			await page.locator("[data-bot-room] [data-jump-to-latest]").click();
			await feed.evaluate(f => f.start());
			const end = await box.evaluate(el => el.scrollHeight - el.clientHeight);
			await expect.poll(() => box.evaluate(el => el.scrollTop)).toBe(end);
			if (mobile) {
				// Playwright cannot swipe the native WebKit scroller.
				await box.evaluate(el => {
					const touch = (type: string, y: number) =>
						el.dispatchEvent(
							Object.assign(new Event(type, { bubbles: true }), { touches: [{ clientX: 10, clientY: y }] }),
						);
					touch("touchstart", 10);
					touch("touchmove", 12);
					el.scrollTop -= 2;
				});
			} else {
				await box.hover();
				await page.mouse.wheel(0, -2);
			}
			await expect.poll(() => box.evaluate(el => el.scrollTop)).toBe(end - 2);
			await feed.evaluate(async f => {
				f.write(60);
				await f.frames(5);
			});
			expect(await box.evaluate(el => el.scrollHeight - el.clientHeight)).toBeGreaterThan(end);
			expect(await box.evaluate(el => el.scrollTop)).toBe(end - 2);
		} finally {
			await page.close();
		}
	});
