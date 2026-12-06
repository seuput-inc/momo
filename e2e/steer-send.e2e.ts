/**
 * A message sent while a turn runs joins the follow-up queue, whichever way it is sent:
 * plain Enter, the Send button, the platform's send chord (⌘↵ on macOS, Ctrl+Enter on
 * Windows, the chord the expanded composer advertises) and the chord that used to queue a
 * follow-up (⌃↵ on macOS, Alt+Enter on Windows). The composer has no way to pick the
 * follow-up lane (the owner, 15 Nov 2026: "지금지시 말고는 없애버려"); only the `->` list
 * shorthand still queues for after the turn.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, type Page, test } from "@playwright/test";
import { exitApp, launchApp } from "./harness";

const WINDOWS = process.platform === "win32";
const SEND_CHORD = WINDOWS ? "Control+Enter" : "Meta+Enter";
/** The chord that queued a follow-up until 19 Nov 2026: it sends like Enter now. */
const RETIRED_FOLLOW_UP_CHORD = WINDOWS ? "Alt+Enter" : "Control+Enter";
/** The composer's toolbar while a turn runs (before it, Stop only withdraws the pending prompt). */
const RUNNING = ".omp-composer-toolbar[data-turn-running]";

async function frames(file: string): Promise<Array<{ type: string; message?: unknown }>> {
	const text = await fs.readFile(file, "utf8").catch(() => "");
	return text
		.split("\n")
		.filter(Boolean)
		.map((line): unknown => JSON.parse(line))
		.filter(
			(frame): frame is { type: string; message?: unknown } =>
				typeof frame === "object" && frame !== null && "type" in frame && typeof frame.type === "string",
		)
		.filter(frame => frame.type === "steer" || frame.type === "follow_up");
}

async function lanes(page: Page): Promise<{ steering: string[]; followUp: string[] }> {
	return page.evaluate(async () => {
		const response = await window.omp.rpc.getQueue();
		const data = response.data as { steering: { text: string }[]; followUp: { text: string }[] };
		return { steering: data.steering.map(item => item.text), followUp: data.followUp.map(item => item.text) };
	});
}

test("@smoke a message sent while a turn runs queues it from Enter, the Send button, the send chord and the retired follow-up chord", async () => {
	test.setTimeout(90_000);
	const profile = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-steer-send-")));
	const desktop = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	const project = path.join(profile, "project");
	const record = path.join(profile, "commands.jsonl");
	await Promise.all([fs.mkdir(desktop), fs.mkdir(agent), fs.mkdir(project)]);
	await fs.writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ language: "en", firstRunComplete: true }));
	const app = await launchApp({
		project,
		desktop,
		agent,
		profile,
		env: {
			MOMO_TEST_RECORD: record,
		},
	});
	const page = await app.firstWindow();
	const errors: string[] = [];
	page.on("pageerror", error => errors.push(error.message));
	try {
		await page.waitForFunction(() => window.omp?.rpc != null);
		await expect
			.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
			.toBe("ready");
		const input = page.locator("textarea").first();
		const send = page.getByRole("button", { name: "Send", exact: true });
		await input.fill("fixture running");
		await input.press("Enter");
		await expect(page.getByRole("button", { name: "Stop", exact: true })).toBeVisible();
		// The turn itself runs: before it, Stop only withdraws the pending prompt, and a message sent now is a prompt,
		// not a steer. No control offers another lane.
		await expect(page.locator(RUNNING)).toBeVisible();
		await expect(page.locator("[data-send-mode]")).toHaveCount(0);

		/**
		 * Type `message` once the composer takes it. Send stays disabled while the previous message is still being
		 * delivered (the prompt's reply, or a steer's), and Enter and the chords read the same state: a key pressed
		 * before then is dropped and the draft stays, as a person sees it. Windows' slower IPC makes that window
		 * longer than the test's next step.
		 */
		const draft = async (message: string) => {
			await input.fill(message);
			await expect(send).toBeEnabled();
		};

		/** The stock command the fake omp received for `message`. */
		const sentAs = async (message: string, type: "steer" | "follow_up") => {
			await expect(input).toHaveValue("");
			await expect
				.poll(async () => (await frames(record)).find(frame => frame.message === message)?.type)
				.toBe(type);
		};

		await draft("follow-up by enter");
		await input.press("Enter");
		await sentAs("follow-up by enter", "follow_up");

		await draft("follow-up by button");
		await send.click();
		await sentAs("follow-up by button", "follow_up");

		await draft("follow-up by chord");
		await input.press(SEND_CHORD);
		await sentAs("follow-up by chord", "follow_up");

		await draft("follow-up by old chord");
		await input.press(RETIRED_FOLLOW_UP_CHORD);
		await sentAs("follow-up by old chord", "follow_up");

		// The four sends retain their order in the follow-up lane.
		expect(await lanes(page)).toEqual({
			followUp: ["follow-up by enter", "follow-up by button", "follow-up by chord", "follow-up by old chord"],
			steering: [],
		});
		expect(errors).toEqual([]);
	} finally {
		await exitApp(app);
		await fs.rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
});

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

for (const language of ["en", "ko"] as const) {
	test(`a queued picture shows in the inline list, and a picture-only message reads in the interface language (${language})`, async () => {
		test.setTimeout(90_000);
		const profile = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-steer-image-")));
		const desktop = path.join(profile, "desktop");
		const agent = path.join(profile, "agent");
		const project = path.join(profile, "project");
		await Promise.all([fs.mkdir(desktop), fs.mkdir(agent), fs.mkdir(project)]);
		await fs.writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ language, firstRunComplete: true }));
		const app = await launchApp({ project, desktop, agent, profile });
		const page = await app.firstWindow();
		const errors: string[] = [];
		page.on("pageerror", error => errors.push(error.message));
		try {
			await page.waitForFunction(() => window.omp?.rpc != null);
			await expect
				.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
				.toBe("ready");
			const input = page.locator("textarea").first();
			await input.fill("fixture running");
			await input.press("Enter");
			await expect(page.locator(RUNNING)).toBeVisible();

			const rows = page.locator("[data-queue-row]");
			const queued = async () =>
				page.evaluate(async () => {
					const data = (await window.omp.rpc.getQueue()).data as { steering: unknown[]; followUp: unknown[] };
					return data.steering.length + data.followUp.length;
				});
			const paste = async (caption: string, rowsAfter: number) => {
				await input.focus();
				await page.evaluate(
					([png, text]) => {
						const field = document.querySelector<HTMLTextAreaElement>("textarea[data-composer-input]");
						const data = new DataTransfer();
						data.items.add(
							new File([Uint8Array.from(atob(png), c => c.charCodeAt(0))], "p.png", { type: "image/png" }),
						);
						if (text) data.setData("text/plain", text);
						field?.dispatchEvent(
							new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }),
						);
					},
					[PNG, caption] as const,
				);
				// Send stays disabled while the previous message is being delivered, and Enter reads the same state.
				await expect(page.locator('[data-slot="send"] button')).toBeEnabled();
				await input.press("Enter");
				// The next send waits for this one to reach the queue (a send in flight ignores Enter).
				await expect.poll(queued).toBe(rowsAfter);
			};

			await paste("look at this picture", 1);
			await paste("", 2);
			const counts = language === "en" ? "1 image" : "이미지 1개";
			const wordOnly = language === "en" ? "Image only" : "이미지만";
			// The stock queue lane carries text only; the list shows the attachment count for each message.
			await expect(rows.nth(0)).toContainText("look at this picture");
			await expect(rows.nth(0).locator("[data-queue-images]")).toHaveText(counts);
			await expect(rows.nth(1)).toContainText(wordOnly);
			await expect(rows.nth(1).locator("[data-queue-images]")).toHaveText(counts);
			await expect(rows.nth(1).locator("[data-queue-images] img")).toHaveCount(1);
			expect(errors).toEqual([]);
		} finally {
			await exitApp(app);
			await fs.rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
		}
	});
}

test("queued messages appear above the input with both lanes, Send now and Edit", async () => {
	test.setTimeout(150_000);
	const profile = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-composer-queue-")));
	const desktop = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	const project = path.join(profile, "project");
	await Promise.all([fs.mkdir(desktop), fs.mkdir(agent), fs.mkdir(project)]);
	await fs.writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ language: "en", firstRunComplete: true }));
	const app = await launchApp({ project, desktop, agent, profile });
	const page = await app.firstWindow();
	const errors: string[] = [];
	page.on("pageerror", error => errors.push(error.message));
	try {
		await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.setContentSize(1280, 860));
		await page.waitForFunction(() => window.omp?.rpc != null);
		await expect
			.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
			.toBe("ready");
		const input = page.locator("textarea[data-composer-input]").first();
		await input.fill("fixture running");
		await input.press("Enter");
		await expect(page.getByRole("button", { name: "Stop", exact: true })).toBeVisible();
		await expect(page.locator(RUNNING)).toBeVisible();

		const pane = page.locator('.omp-session-pane[data-active="true"]');
		/** The transcript's height and the composer's box, in px: what queuing must leave alone. */
		const geometry = () =>
			pane.evaluate(() => {
				const transcript = document.querySelector(".omp-session-pane[data-active='true'] .omp-transcript-scroll");
				const box = document.querySelector(".omp-session-pane[data-active='true'] .omp-composer-box");
				return {
					transcript: transcript?.clientHeight ?? -1,
					box: Math.round(box?.getBoundingClientRect().height ?? -1),
					top: Math.round(box?.getBoundingClientRect().top ?? -1),
				};
			});
		const queueCount = () =>
			page.evaluate(async () => {
				const data = (await window.omp.rpc.getQueue()).data as { steering: unknown[]; followUp: unknown[] };
				return data.steering.length + data.followUp.length;
			});
		/** Send `text` while the turn runs: plain text or an explicit follow-up through the `->` shorthand. */
		const queue = async (text: string, later = false) => {
			const before = await queueCount();
			await input.fill(later ? `-> ${text}` : text);
			// Send stays disabled while the previous message is being delivered, and Enter and the chords read the same state.
			await expect(page.getByRole("button", { name: "Send", exact: true })).toBeEnabled();
			await input.press("Enter");
			await expect(input).toHaveValue("");
			await expect.poll(queueCount).toBe(before + 1);
		};

		const empty = await geometry();
		await queue("steer one");
		await page.getByRole("button", { name: "Send now: steer one" }).click();
		await expect(page.locator("[data-queue-toggle]")).toContainText("1 queued");
		// The inline list leaves the input box the same size.
		expect((await geometry()).box).toBe(empty.box);
		await expect(page.locator("[data-queue-row]")).toHaveCount(1);
		await queue("later one", true);
		await queue("later two", true);
		await queue("steer two");
		await page.getByRole("button", { name: "Send now: steer two" }).click();
		await expect(page.locator("[data-queue-toggle]")).toContainText("4 queued");
		expect((await geometry()).box).toBe(empty.box);
		for (let index = 3; index <= 8; index++) await queue(`more ${index}`, true);
		await expect(page.locator("[data-queue-toggle]")).toContainText("10 queued");
		expect((await geometry()).box).toBe(empty.box);

		// Both lanes are visible without opening another surface.
		const list = page.locator("[data-queue-list]");
		await expect(list).toBeVisible();
		await expect(list.locator("[data-lane-head]")).toHaveCount(0);
		await expect(list.locator('[data-queue-row][data-lane="steering"]')).toHaveCount(2);
		await expect(list.locator('[data-queue-row][data-lane="followUp"]')).toHaveCount(8);
		await expect(list.locator("[data-queue-policy]")).toHaveCount(0);
		expect((await geometry()).box).toBe(empty.box);

		// Send now: stock promotes the follow-up into the steering lane.
		await list.getByRole("button", { name: "Send now: later one" }).click();
		await expect(list.locator('[data-queue-row][data-lane="steering"]')).toHaveCount(3);
		await expect
			.poll(() =>
				page.evaluate(async () => {
					const data = (await window.omp.rpc.getQueue()).data as { steering: { text: string }[] };
					return data.steering.map(item => item.text);
				}),
			)
			.toEqual(["steer one", "steer two", "later one"]);
		// The row reports its new position.
		await expect(page.locator("[data-queue-moved-note]")).toContainText("now last in “After next step”");

		// Edit takes the field over, Esc puts the exact draft back.
		await expect(list).toBeVisible();
		await input.fill("my half-typed draft");
		await page.getByRole("button", { name: "Edit: steer one" }).click();
		await expect(page.locator("[data-queue-edit-banner]")).toContainText("Edit queued");
		await expect(input).toHaveValue("steer one");
		await expect(page.locator("[data-queue-toggle]")).toHaveCount(0);
		await input.press("Escape");
		await expect(page.locator("[data-queue-edit-banner]")).toHaveCount(0);
		await expect(input).toHaveValue("my half-typed draft");
		// The turn went on: Esc in the edit never reached the app-wide Stop (with a draft the one action button is Send).
		await expect(page.locator(RUNNING)).toBeVisible();
		await expect(page.locator('[data-slot="send"] button')).toHaveAttribute("data-send-state", "send");
		expect((await geometry()).box).toBe(empty.box);

		// Saving re-queues the message at the end of its lane and brings the draft back.
		await page.getByRole("button", { name: "Edit: steer one" }).click();
		await input.fill("steer one, edited");
		await input.press("Enter");
		await expect(input).toHaveValue("my half-typed draft");
		await expect(page.locator("[data-queue-moved-note]")).toContainText("Edited · now last");
		await expect
			.poll(() =>
				page.evaluate(async () => {
					const data = (await window.omp.rpc.getQueue()).data as { steering: { text: string }[] };
					return data.steering.map(item => item.text);
				}),
			)
			.toEqual(["steer two", "later one", "steer one, edited"]);
		expect(errors).toEqual([]);
	} finally {
		await exitApp(app);
		await fs.rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
});
