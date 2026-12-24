import { describe, expect, it } from "vitest";
import { PREVIEW_PROFILE_NAME_MAX, previewProfileName } from "./preview-profiles";

describe("preview profiles contract", () => {
	it("takes a trimmed name of 1 to 40 characters without control characters", () => {
		expect(previewProfileName("  Work  ")).toBe("Work");
		expect(previewProfileName("업무")).toBe("업무");
		expect(previewProfileName("x".repeat(PREVIEW_PROFILE_NAME_MAX))).not.toBeNull();
		for (const bad of ["", "   ", "x".repeat(PREVIEW_PROFILE_NAME_MAX + 1), "a\nb", "a\u0000b", 3])
			expect(previewProfileName(bad)).toBeNull();
	});
});
