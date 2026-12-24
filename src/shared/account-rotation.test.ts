import { describe, expect, it } from "vitest";
import { parseAccountRotationPref } from "./account-rotation";

describe("parseAccountRotationPref", () => {
	it("keeps a known mode, maps legacy even to drain, and reads anything else as quota", () => {
		expect(parseAccountRotationPref("drain")).toBe("drain");
		expect(parseAccountRotationPref("even")).toBe("drain");
		expect(parseAccountRotationPref("quota")).toBe("quota");
		for (const stored of [undefined, null, "", "Even", "Drain", "round-robin", 1, { mode: "drain" }]) {
			expect(parseAccountRotationPref(stored)).toBe("quota");
		}
	});
});
