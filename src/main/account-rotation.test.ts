/**
 * The account-rotation pref fan-out: a change is stored, the core applies it
 * to the lanes its pool owns, main pushes it to the local tabs the core did not
 * reach and to the tabs this computer hosts; tabs on a paired host follow the
 * host's own pref and get nothing.
 */
import { describe, expect, it, vi } from "vitest";
import { ACCOUNT_ROTATION_PREF, type AccountRotationMode } from "../shared/account-rotation";
import { accountRotationDeps, pushAccountRotation } from "./account-rotation";

function tab(laneId?: string, device?: string) {
	return {
		laneId,
		device,
		syncs: 0,
		syncAccountRotation() {
			this.syncs++;
		},
	};
}

describe("accountRotationDeps", () => {
	it("stores a change, has the core apply it, and pushes it only where the core did not reach", async () => {
		const store = new Map<string, unknown>();
		const pooled = tab("lane-a");
		const unpooled = tab();
		const remote = tab(undefined, "host-b");
		const seen: AccountRotationMode[] = [];
		let hosted = 0;
		const applyInCore = vi.fn(async () => ({ lanes: ["lane-a"] }));
		const deps = accountRotationDeps({
			prefs: { get: key => store.get(key), set: (key, value) => store.set(key, value) },
			tabs: () => [pooled, unpooled, remote],
			hostedTabsChanged: () => {
				hosted++;
			},
			applyInCore,
			evenSupported: async () => true,
			onModeChange: mode => seen.push(mode),
		});

		expect(deps.read()).toBeUndefined();
		await deps.write("drain");
		expect(store.get(ACCOUNT_ROTATION_PREF)).toBe("drain");
		expect(deps.read()).toBe("drain");
		expect(seen).toEqual(["drain"]);
		expect(applyInCore).toHaveBeenCalledWith("drain");
		expect([pooled.syncs, unpooled.syncs, remote.syncs, hosted]).toEqual([0, 1, 0, 1]);
		await expect(deps.evenSupported()).resolves.toBe(true);

		deps.applied("quota", ["lane-a"]);
		expect(seen).toEqual(["drain", "quota"]);
		expect([pooled.syncs, unpooled.syncs, remote.syncs, hosted]).toEqual([0, 2, 0, 2]);
		expect(applyInCore).toHaveBeenCalledOnce();
		expect(store.get(ACCOUNT_ROTATION_PREF)).toBe("drain");
	});
});

describe("pushAccountRotation", () => {
	it("pushes to every local tab and the hosted tabs when the core reached no lane", async () => {
		const pooled = tab("lane-a");
		const remote = tab(undefined, "host-b");
		let hosted = 0;
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
		await pushAccountRotation(
			{
				tabs: () => [pooled, remote],
				hostedTabsChanged: () => {
					hosted++;
				},
				applyInCore: async () => {
					throw new Error("core gone");
				},
			},
			"quota",
		);
		expect([pooled.syncs, remote.syncs, hosted]).toEqual([1, 0, 1]);
		expect(warn).toHaveBeenCalledOnce();
		warn.mockRestore();
	});
});
