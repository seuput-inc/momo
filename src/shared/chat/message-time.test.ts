import { describe, expect, it } from "vitest";
import { getMessageTimeFormatter } from "./message-time";

describe("formatCompact", () => {
	const formatter = getMessageTimeFormatter("en-US");
	const now = new Date(2026, 10, 21, 15, 0);

	it("shows only the time for today's messages", () => {
		const time = formatter.formatCompact(new Date(2026, 10, 21, 3, 53), now);
		expect(time.replace(/\s/g, " ")).toBe("3:53 AM");
	});

	it("shows only the day for older messages, with the year once it differs", () => {
		expect(formatter.formatCompact(new Date(2026, 10, 20, 12, 0), now)).toBe("Nov 20");
		expect(formatter.formatCompact(new Date(2025, 10, 20, 12, 0), now)).toBe("Nov 20, 2025");
	});
});

describe("format", () => {
	const formatter = getMessageTimeFormatter("en-US");
	const now = new Date(2026, 10, 21, 15, 0);

	it("says Yesterday in the caller's words, else the date with the time", () => {
		const yesterday = (time: string) => `Yesterday ${time}`;
		expect(formatter.format(new Date(2026, 10, 20, 9, 5), now, yesterday).replace(/\s/g, " ")).toBe(
			"Yesterday 9:05 AM",
		);
		expect(formatter.format(new Date(2026, 10, 19, 9, 5), now, yesterday).replace(/\s/g, " ")).toBe(
			"Nov 19, 9:05 AM",
		);
		expect(formatter.format(new Date(2025, 10, 19, 9, 5), now).replace(/\s/g, " ")).toBe("Nov 19, 2025, 9:05 AM");
	});
});
