import { describe, expect, it } from "vitest";
import { bellMarks } from "./terminal-bell";

describe("bellMarks", () => {
	it("marks a terminal nobody sees: the page hidden or its tab not shown", () => {
		expect(bellMarks({ shown: true, pageHidden: true })).toBe(true);
		expect(bellMarks({ shown: false, pageHidden: false })).toBe(true);
	});

	it("leaves a terminal on screen unmarked", () => {
		expect(bellMarks({ shown: true, pageHidden: false })).toBe(false);
	});
});
