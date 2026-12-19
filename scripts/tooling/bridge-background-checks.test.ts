import { describe, expect, it } from "vitest";
import {
	ASYNC_BACKGROUND_CHECKS_SECTION,
	BACKGROUND_CHECKS_SECTION,
	backgroundChecksSection,
} from "../../resources/gui-bridge/modes/background-checks-core";

describe("background checks section", () => {
	it("gives an omp with no `async.enabled` (19.4.10+, the tested omp) its own text, never bash `async`", () => {
		const text = backgroundChecksSection(undefined);
		expect(text).toBe(BACKGROUND_CHECKS_SECTION);
		expect(text).not.toContain("async");
		expect(text).toContain("never `cmd &`");
		expect(text).toContain("60 s");
	});

	it("gives an older omp the `async: true` text only while `async.enabled` is on", () => {
		expect(backgroundChecksSection(true)).toBe(ASYNC_BACKGROUND_CHECKS_SECTION);
		expect(ASYNC_BACKGROUND_CHECKS_SECTION).toContain("`async: true`");
		expect(backgroundChecksSection(false)).toBeUndefined();
	});

	it("tells both omps that a run older than the last edit says nothing about it", () => {
		for (const text of [BACKGROUND_CHECKS_SECTION, ASYNC_BACKGROUND_CHECKS_SECTION])
			expect(text).toContain("started before your last edit");
	});
});
