import { describe, expect, it } from "vitest";
import type { SidecarStatus } from "../shared/rpc-types";
import { EMPTY_APPLY_PLAN, extensionApply } from "./extension-reload";

/** The core's rule and merge (`pool/rules.rs` and `ext/plan.rs` have the cases), asked over the hub as LocalHostServices asks. */
describe("extensionApply", () => {
	const table: Array<[SidecarStatus, boolean, "now" | "wait" | "skip"]> = [
		["asleep", false, "skip"],
		["asleep", true, "skip"],
		["starting", true, "skip"],
		["error", false, "skip"],
		["ready", false, "now"],
		["ready", true, "wait"],
		["exited", false, "skip"],
		["restarting", true, "wait"],
	];
	for (const [status, busy, expected] of table) {
		it(`${status} ${busy ? "busy" : "idle"} -> ${expected}`, () => {
			expect(extensionApply({ status, busy, plan: EMPTY_APPLY_PLAN }).decision).toBe(expected);
		});
	}

	it("a waiting tab owes its pending plan merged with the new one: flags or'd, names once in first-seen order", () => {
		expect(
			extensionApply({
				status: "ready",
				busy: true,
				pending: { reload: true, restart: false, reconnect: ["a", "b"], mcp: { names: ["m"] } },
				plan: { reload: false, restart: true, reconnect: ["b", "c"], mcp: { names: [], all: true } },
			}),
		).toEqual({
			decision: "wait",
			pending: { reload: true, restart: true, reconnect: ["a", "b", "c"], mcp: { names: [], all: true } },
		});
		const plan = { reload: true, restart: false, reconnect: ["x"] };
		expect(extensionApply({ status: "ready", busy: true, plan })).toEqual({ decision: "wait", pending: plan });
		expect(extensionApply({ status: "ready", busy: false, pending: plan, plan })).toEqual({ decision: "now" });
	});
});
