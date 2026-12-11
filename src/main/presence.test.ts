import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { core } from "./core/process";
import { DesktopPresence } from "./presence";
import { captureWebPush, PushTestClock, seededDevice } from "./web/test-web-devices";
import { WebPushNotifier } from "./web/web-push-notifier";

describe("desktop presence at phone notification admission", () => {
	let folder: string;
	let presence: DesktopPresence;
	let notifier: WebPushNotifier;
	let sent: string[];
	let localAway: boolean | undefined;
	beforeEach(async () => {
		folder = mkdtempSync(join(tmpdir(), "desktop-presence-"));
		await core().call("clock.manual", { nowMs: 0 });
		presence = new DesktopPresence(folder);
		sent = [];
		localAway = undefined;
		const { record } = seededDevice({
			push: {
				subscription: { endpoint: "https://push.example.com/phone", keys: { p256dh: "p", auth: "a" } },
				hideContent: false,
				categories: ["completion"],
			},
		});
		const clock = new PushTestClock();
		notifier = new WebPushNotifier({
			userData: folder,
			capture: captureWebPush({
				clock,
				devices: () => ({ list: () => [record], get: () => record, forgetPushSubscription: () => false }),
				sender: {
					send: async (_subscription, push) => {
						sent.push(push.tag);
						return "sent";
					},
				},
				visible: () => false,
			}),
			tabFacts: () => null,
			language: () => "en",
			desktopAway: () => localAway,
			setTimer: clock.setTimer,
			clearTimer: clock.clearTimer,
		});
	});
	afterEach(async () => {
		notifier.dispose();
		await notifier.flush();
		await core().call("clock.real", {});
		rmSync(folder, { recursive: true, force: true });
	});

	const notice = (tabId: string) => notifier.notice(tabId, { kind: "completion", title: tabId, body: "" });

	it("silences the phone through 90 seconds after a peer's report, then uses the local reading", async () => {
		localAway = true;
		presence.report("pc-b", false);
		await core().call("clock.advance", { ms: 90_000 });
		notice("still-fresh");
		await notifier.flush();
		expect(sent).toEqual([]);
		await core().call("clock.advance", { ms: 1 });
		notice("expired");
		await notifier.flush();
		expect(sent).toEqual(["tab:expired"]);
	});

	it("forgets a disconnected peer and sends when the only remaining peer is away and local presence is unknown", async () => {
		presence.report("pc-b", false);
		presence.report("pc-c", true);
		notice("at-pc-b");
		presence.forget("pc-b");
		notice("disconnected");
		await notifier.flush();
		expect(sent).toEqual(["tab:disconnected"]);
	});
});
