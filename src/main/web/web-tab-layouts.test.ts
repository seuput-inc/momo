import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { stopCore } from "../core/process";
import { PrefsStore } from "../prefs-store";
import type { PersistedTabLayout } from "../tab-layout";
import { seededDevice, writeWebDevices } from "./test-web-devices";
import { WebTabLayouts } from "./web-tab-layouts";

const layout = (sessionPath: string): PersistedTabLayout => ({
	version: 1,
	activeIndex: 0,
	tabs: [{ cwd: "/work", kind: "agent", sessionPath }],
});

const root = mkdtempSync(join(tmpdir(), "web-tab-layouts-"));

afterAll(async () => {
	await stopCore();
	rmSync(root, { recursive: true, force: true });
});

function setup(initial?: unknown, damagedBook = false) {
	const userData = mkdtempSync(join(root, "profile-"));
	const prefs = new PrefsStore(join(userData, "prefs.json"));
	if (initial !== undefined) prefs.set("webTabLayouts", initial);
	writeWebDevices(userData, [seededDevice({ deviceId: "phone" }).record, ...(damagedBook ? [{ broken: true }] : [])]);
	const profile = () => ({ userData, file: prefs.path });
	const layouts = new WebTabLayouts(profile, value => value as PersistedTabLayout);
	const stored = () => {
		prefs.invalidate("webTabLayouts");
		return prefs.get("webTabLayouts");
	};
	return { stored, layouts, profile };
}

describe("WebTabLayouts", () => {
	it("files each device's tabs under its id and restores only devices in the core's paired list", () => {
		const { stored, layouts } = setup();
		layouts.save("phone", layout("/s/a.jsonl"));
		layouts.save("tablet", layout("/s/b.jsonl"));
		expect(stored()).toEqual({ phone: layout("/s/a.jsonl"), tablet: layout("/s/b.jsonl") });

		// A relaunch: the tablet was removed while the app was closed.
		expect(layouts.restorable()).toEqual([{ deviceId: "phone", layout: layout("/s/a.jsonl") }]);
		expect(stored()).toEqual({ phone: layout("/s/a.jsonl") });
	});

	it("forgets a device with no tab left and a revoked device", () => {
		const { stored, layouts } = setup({ phone: layout("/s/a.jsonl"), tablet: layout("/s/b.jsonl") });
		layouts.save("phone", null);
		layouts.drop("tablet");
		expect(stored()).toEqual({});
		expect(layouts.restorable()).toEqual([]);
	});

	it("reads a damaged pref as nothing saved", () => {
		const { layouts } = setup(["not", "a", "record"]);
		expect(layouts.restorable()).toEqual([]);
	});

	it("does not discard any layout if the paired list was incomplete or tab validation failed", () => {
		const initial = { phone: layout("/s/a.jsonl"), tablet: layout("/s/b.jsonl") };
		const damaged = setup(initial, true);
		expect(damaged.layouts.restorable()).toEqual([{ deviceId: "phone", layout: initial.phone }]);
		expect(damaged.stored()).toEqual(initial);

		const { stored, profile } = setup(initial);
		const interrupted = new WebTabLayouts(profile, () => {
			throw new Error("validation interrupted");
		});
		expect(() => interrupted.restorable()).toThrow("validation interrupted");
		expect(stored()).toEqual(initial);
	});

	it("refuses to save or prune one profile's layouts with another's device list", () => {
		const initial = { tablet: layout("/s/b.jsonl") };
		const { stored, profile } = setup(initial);
		const other = setup().profile();
		const wrong = new WebTabLayouts(() => ({ ...profile(), userData: other.userData }));
		expect(() => wrong.drop("tablet")).toThrow("must share a profile");
		expect(() => wrong.restorable()).toThrow("must share a profile");
		expect(stored()).toEqual(initial);
	});
});
