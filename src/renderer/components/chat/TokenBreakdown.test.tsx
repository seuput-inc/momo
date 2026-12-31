import { act } from "react";
import { afterEach, expect, it } from "vitest";
import { host, mount, resetStream, unmount } from "./ChatStream.stream-fixture";
import { TokenBreakdownButton } from "./TokenBreakdownButton";

afterEach(async () => {
	await unmount();
	resetStream();
});

async function open(inputBreakdown?: { system: number; tools: number; conversation: number }) {
	const counts = { input: 20, cacheRead: 60, cacheWrite: 5, output: 20, inputBreakdown };
	await mount(<TokenBreakdownButton counts={counts} turn />);
	const button = host.querySelector("button");
	expect(button?.getAttribute("aria-expanded")).toBe("false");
	await act(async () => {
		button?.click();
		await import("./TokenBreakdown");
	});
	expect(button?.getAttribute("aria-expanded")).toBe("true");
	const panel = document.querySelector('[role="dialog"]');
	expect(panel?.querySelector("strong")?.textContent).toBe("100");
	expect(panel?.textContent).toContain("New input includes 5 tokens written to cache.");
	return Array.from(panel?.querySelectorAll("dl") ?? [], list =>
		Array.from(list.children, row => Array.from(row.children, field => field.textContent)),
	);
}

it("shows two views of the same total, including unclassified input and no double-counted writes", async () => {
	expect(await open({ system: 12, tools: 20, conversation: 38 })).toEqual([
		[
			["New input", "20", "20.0%"],
			["Cache reads", "60", "60.0%"],
			["Output", "20", "20.0%"],
		],
		[
			["System context", "12", "12.0%"],
			["Tools", "20", "20.0%"],
			["Conversation", "38", "38.0%"],
			["Unclassified input", "10", "10.0%"],
			["Output", "20", "20.0%"],
		],
	]);
});

it("keeps the measured split without guessing a category for older records", async () => {
	expect(await open()).toHaveLength(1);
	expect(document.body.textContent).toContain("This record has no input categories.");
});
