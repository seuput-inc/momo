/**
 * Test support: a `web-devices.json` written by hand, for a test that needs paired devices before the core opens the
 * folder. Pairing is the web edge's (`crates/remote/src/web/server.rs`), so no TypeScript code makes a device; the
 * file's format is the contract between that and these tests.
 */
import { createHash, randomBytes } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DEFAULT_WEB_GRANTS } from "../../shared/web-protocol";
import { core } from "../core/process";
import { pushSettingsOf, type WebDevice, type WebDevices } from "./devices-store";
import type { PushSender } from "./push";
import type { WebPushCapture } from "./web-push-notifier";

export interface SeededDevice {
	record: WebDevice;
	/** The cookie `<deviceId>.<secret>` the record's hash belongs to. */
	cookie: string;
}

/** A device record as the edge would have stored it after a pairing at `createdAt`, with the cookie it was given. */
export function seededDevice(init: Partial<WebDevice> & { secret?: string } = {}): SeededDevice {
	const { secret = randomBytes(32).toString("base64url"), ...rest } = init;
	const deviceId = rest.deviceId ?? randomBytes(16).toString("hex");
	const createdAt = rest.createdAt ?? 1_700_000_000_000;
	const record: WebDevice = {
		deviceId,
		name: "iPhone",
		userAgent: "Mozilla/5.0 (iPhone)",
		tailscaleLogin: "me@example.com",
		nodeId: null,
		secretSha256: createHash("sha256").update(secret).digest("hex"),
		publicKeyJwk: null,
		grants: [...DEFAULT_WEB_GRANTS],
		uiPrefs: {},
		createdAt,
		lastSeenAt: createdAt,
		...rest,
	};
	return { record, cookie: `${deviceId}.${secret}` };
}

/** Writes `<dir>/web-devices.json` (mode 0600) with `entries` as its devices, as they are (a damaged one too). */
export function writeWebDevices(dir: string, entries: readonly unknown[]): void {
	mkdirSync(dir, { recursive: true });
	writeFileSync(join(dir, "web-devices.json"), `${JSON.stringify({ v: 1, devices: entries }, null, "\t")}\n`, {
		mode: 0o600,
	});
}

/** Host debounce and captured batch deadlines on the same timeline as the core's manual clock. */
export class PushTestClock {
	#now = 0;
	readonly #timers = new Set<{ at: number; fn: () => void }>();

	setTimer = (fn: () => void, ms: number): object => {
		const timer = { at: this.#now + ms, fn };
		this.#timers.add(timer);
		return timer;
	};

	clearTimer = (handle: unknown): void => {
		this.#timers.delete(handle as { at: number; fn: () => void });
	};

	async advance(ms: number, flush: () => Promise<void>): Promise<void> {
		await flush();
		const target = this.#now + ms;
		for (;;) {
			const next = [...this.#timers.values()].filter(timer => timer.at <= target).sort((a, b) => a.at - b.at)[0];
			if (!next) break;
			this.#timers.delete(next);
			await this.#advanceCore(next.at);
			next.fn();
			await flush();
		}
		await this.#advanceCore(target);
	}

	async #advanceCore(at: number): Promise<void> {
		await core().call("clock.advance", { ms: at - this.#now });
		this.#now = at;
	}
}

interface CaptureDeps {
	devices: () => Pick<WebDevices, "get" | "list" | "forgetPushSubscription">;
	sender: Pick<PushSender, "send">;
	visible: (id: string) => boolean;
	clock: PushTestClock;
}

/** Capture only the native batch's external effects, leaving the policy under test in the real core. */
export function captureWebPush(deps: CaptureDeps): WebPushCapture {
	const timers = new Map<string, unknown>();
	let generation = 0;
	return {
		devices: () =>
			deps
				.devices()
				.list()
				.flatMap(device => {
					const { subscription, categories, hideContent } = pushSettingsOf(device);
					return subscription
						? [{ deviceId: device.deviceId, categories, hideContent, visible: deps.visible(device.deviceId) }]
						: [];
				}),
		apply(effects, flushDevice) {
			const current = generation;
			for (const id of effects.cancel) {
				deps.clock.clearTimer(timers.get(id));
				timers.delete(id);
			}
			for (const id of effects.start) {
				timers.set(
					id,
					deps.clock.setTimer(() => {
						timers.delete(id);
						flushDevice(id);
					}, 4000),
				);
			}
			for (const { deviceId, payload, options } of effects.sends) {
				const subscription = deps.devices().get(deviceId)?.push?.subscription;
				if (subscription) {
					void deps.sender.send(subscription, payload, options).then(result => {
						if (result === "gone" && generation === current) {
							deps.devices().forgetPushSubscription(deviceId, subscription.endpoint);
						}
					});
				}
			}
		},
		dispose() {
			generation++;
			for (const timer of timers.values()) deps.clock.clearTimer(timer);
			timers.clear();
		},
	};
}
