/**
 * The account-rotation pref fan-out: a change is stored, the core applies it
 * to the lanes its pool owns, main pushes it to the local tabs the core did not
 * reach and to the tabs this computer hosts; tabs on a paired host follow the
 * host's own pref and get nothing.
 */
import { describe, expect, it, vi } from "vitest";
import type { AccountRotationMode } from "../shared/account-rotation";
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
	it("mirrors the committed mode and pushes it only where the core did not reach", () => {
		const pooled = tab("lane-a");
		const unpooled = tab();
		const remote = tab(undefined, "host-b");
		const seen: AccountRotationMode[] = [];
		let hosted = 0;
		const deps = accountRotationDeps({
			tabs: () => [pooled, unpooled, remote],
			hostedTabsChanged: () => {
				hosted++;
			},
			onModeChange: mode => seen.push(mode),
		});

		deps.applied("drain", ["lane-a"]);
		expect(seen).toEqual(["drain"]);
		expect([pooled.syncs, unpooled.syncs, remote.syncs, hosted]).toEqual([0, 1, 0, 1]);

		deps.applied("quota", []);
		expect(seen).toEqual(["drain", "quota"]);
		expect([pooled.syncs, unpooled.syncs, remote.syncs, hosted]).toEqual([1, 2, 0, 2]);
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
