import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { fixtureTailscale } from "./fixture/fake-tailscale-install";
import { measurePreviewStream } from "./fixture/preview-stream-main";
import { exitApp, launchApp } from "./harness";
import { REMOTE_LOGIN } from "./remote-harness";
import { withPhone } from "./shipped-capture";

/**
 * A paired phone's preview, on real offscreen pages (design §7.1). Pair through the fake Tailscale proxy so the
 * frame pacing, trusted input and dialog round trips go through the built app's web server and native Preview.
 * The measured frame rates and sizes are attached to the test output (`preview-stream-numbers`).
 */
test("a phone's preview streams paced JPEG frames and its gestures reach the offscreen page as trusted input", async () => {
	test.setTimeout(150_000);

	const profile = await mkdtemp(path.join(os.tmpdir(), "omp-preview-stream-"));
	const project = path.join(profile, "project");
	const desktop = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	await Promise.all([mkdir(project), mkdir(desktop), mkdir(agent)]);
	await writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ firstRunComplete: true, language: "en" }));
	const tailscale = await fixtureTailscale(profile, { login: REMOTE_LOGIN });
	const app = await launchApp({ profile, project, desktop, agent, env: tailscale.env });
	try {
		const page = await app.firstWindow();
		const hostScale = await page.evaluate(() => window.devicePixelRatio);
		await withPhone(
			page,
			tailscale,
			async phone => {
				const numbers = await measurePreviewStream(phone, hostScale);
				await test.info().attach("preview-stream-numbers", {
					body: JSON.stringify(numbers, null, 2),
					contentType: "application/json",
				});
				console.log(
					`preview-stream numbers: ${JSON.stringify(numbers.busy)} idle: ${JSON.stringify(numbers.idle)}`,
				);

				// Frames: a 390×700 surface on a 3× phone is drawn at 2× (780×1400), whatever the host screen's density.
				expect(numbers.firstFrame.width).toBe(780);
				expect(numbers.firstFrame.height).toBe(1400);
				expect(numbers.firstFrame.rect).toEqual({ x: 0, y: 0, width: 390, height: 700 });
				expect(numbers.firstFrame.tab).toBe(true);
				expect(numbers.busy.sizes).toEqual(["780x1400"]);

				// Pacing: no frame without the ack, at most 12 a second on a page that changes every pixel, none for a still page.
				expect(numbers.ackHold).toMatchObject({ frameWithoutAck: false });
				expect(numbers.ackHold.heldMs).toBeGreaterThanOrEqual(1100);
				expect(numbers.ackRelease.frameAfterAck).toBe(true);
				expect(numbers.busy.maxFramesInAnySecond).toBeLessThanOrEqual(12);
				expect(numbers.busy.fps).toBeGreaterThanOrEqual(5);
				expect(numbers.busy.fps).toBeLessThanOrEqual(12.5);
				expect(numbers.idle.frames).toBe(0);
				expect(numbers.idle.bytes).toBe(0);

				// Input: trusted, with user activation (so `choose` and gesture-gated APIs work).
				expect(numbers.click).toMatchObject({ trusted: true, target: "btn", active: true });
				expect(Math.abs(numbers.click.x - 100)).toBeLessThanOrEqual(2);
				expect(Math.abs(numbers.click.y - 58)).toBeLessThanOrEqual(2);
				expect(numbers.typing.allTrusted).toBe(true);
				expect(numbers.typing.value).toBe("a한글");
				expect(numbers.typing.keys).toEqual(["a", "b", "Backspace"]);
				expect(JSON.parse(numbers.enter)).toBe("x\ny");
				expect(numbers.wheel).toEqual({ trusted: true, dy: 240 });
				expect(numbers.zoom).toEqual({ before: 1, after: 1.5 });

				// Dialogs: asked of the phone, the page blocked until it answers, then resumed with the answers.
				expect(numbers.blockedBeforeAnswer).toBe(true);
				expect(numbers.dialogs.asked).toEqual([
					{ kind: "confirm", message: "Delete everything?", initial: null },
					{ kind: "prompt", message: "Name?", initial: "dflt" },
					{ kind: "alert", message: "done", initial: null },
				]);
				expect(numbers.dialogs).toMatchObject({ confirm: true, prompt: "Ada", resumed: true });
			},
			"en",
		);
	} finally {
		await exitApp(app);
		await rm(profile, { recursive: true, force: true, maxRetries: 5 });
	}
});
